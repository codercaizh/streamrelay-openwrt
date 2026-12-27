//! Single-owner binding to the pinned upstream KCP implementation.
use anyhow::{Result, ensure};
use std::{
    ffi::{c_int, c_long, c_void},
    io::{self, Write},
    ptr::NonNull,
};

pub const KCP_OVERHEAD: usize = 24;
pub const WINDOW: u32 = 2048;
pub const RECEIVER_SEND: u32 = 768;
pub const MTU: u32 = 1420;
pub const FAST_RESEND: i32 = 3;
pub fn min_rto_ms() -> u32 {
    // The pinned ikcp.c exports this immutable default for nodelay mode.
    unsafe { IKCP_RTO_NDL }
}
pub const INTERVAL: u32 = 10;
pub fn conversation(packet: &[u8]) -> Option<u32> {
    (packet.len() >= KCP_OVERHEAD).then(|| unsafe { ikcp_getconv(packet.as_ptr().cast()) })
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct Snapshot {
    pub srtt_ms: u32,
    pub rto_ms: u32,
    pub span: u32,
    pub window: u32,
    pub waiting: u32,
    pub out_of_order: u32,
    pub timeout_retrans: u32,
    pub min_rto_ms: u32,
}
#[derive(Default, Clone, Copy)]
pub struct TransportStats {
    link: Snapshot,
    pub acked_bytes: u64,
    pub rtt_p999_ms: Option<u32>,
    pub rtt_samples: usize,
}
impl std::ops::Deref for TransportStats {
    type Target = Snapshot;
    fn deref(&self) -> &Snapshot {
        &self.link
    }
}
type Handle = *mut c_void;
type Callback = unsafe extern "C" fn(*const u8, c_int, Handle, Handle) -> c_int;
unsafe extern "C" {
    fn ikcp_getconv(ptr: *const c_void) -> u32;
    fn ikcp_create(conv: u32, user: Handle) -> Handle;
    fn ikcp_release(k: Handle);
    fn ikcp_setoutput(k: Handle, output: Callback);
    fn ikcp_setmtu(k: Handle, mtu: c_int) -> c_int;
    fn ikcp_wndsize(k: Handle, snd: c_int, rcv: c_int) -> c_int;
    fn ikcp_nodelay(k: Handle, nd: c_int, interval: c_int, resend: c_int, nc: c_int) -> c_int;
    fn relay_input(k: Handle, p: *const u8, n: c_long, now: u32, sample: *mut u32) -> c_int;
    fn ikcp_send(k: Handle, p: *const u8, n: c_int) -> c_int;
    fn ikcp_recv(k: Handle, p: *mut u8, n: c_int) -> c_int;
    fn ikcp_peeksize(k: Handle) -> c_int;
    fn ikcp_waitsnd(k: Handle) -> c_int;
    fn ikcp_update(k: Handle, now: u32);
    fn ikcp_check(k: Handle, now: u32) -> u32;
    fn relay_flush(k: Handle, now: u32);
    fn relay_floor(k: Handle, floor: u32);
    static IKCP_RTO_NDL: u32;
    fn relay_stream(k: Handle);
    fn relay_stats(k: Handle, out: *mut Snapshot);
    fn relay_acked(k: Handle) -> u32;
}

struct Sink<W> {
    writer: W,
    failure: Option<io::Error>,
}
unsafe extern "C" fn output<W: Write>(p: *const u8, n: c_int, _: Handle, user: Handle) -> c_int {
    // ikcp invokes this synchronously with an internal datagram and the
    // original stable user allocation. No Rust references overlap this call.
    let sink = unsafe { &mut *user.cast::<Sink<W>>() };
    let packet = unsafe { std::slice::from_raw_parts(p, n as usize) };
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        sink.writer.write_all(packet)
    })) {
        Ok(Ok(())) => 0,
        result => {
            sink.failure = Some(match result {
                Ok(Err(e)) => e,
                _ => io::Error::other("KCP output panic"),
            });
            -1
        }
    }
}

pub struct Kcp<W> {
    raw: NonNull<c_void>,
    sink: NonNull<Sink<W>>,
    conv: u32,
    acked: u64,
    tail: Option<crate::rto::Tail>,
}
// Both allocations move together. KCP owns no threads and the handle is
// never shared. Calls that can trigger a callback require exclusive access.
unsafe impl<W: Send> Send for Kcp<W> {}
impl<W> Drop for Kcp<W> {
    fn drop(&mut self) {
        unsafe {
            ikcp_release(self.raw.as_ptr());
            drop(Box::from_raw(self.sink.as_ptr()));
        }
    }
}
impl<W: Write> Kcp<W> {
    pub fn new(conv: u32, writer: W, source: bool) -> Result<Self> {
        let sink = Box::new(Sink {
            writer,
            failure: None,
        });
        let sink = NonNull::from(Box::leak(sink));
        let ptr = sink.as_ptr().cast();
        let Some(raw) = NonNull::new(unsafe { ikcp_create(conv, ptr) }) else {
            unsafe { drop(Box::from_raw(sink.as_ptr())) };
            anyhow::bail!("ikcp_create")
        };
        let k = Self {
            raw,
            sink,
            conv,
            acked: 0,
            tail: None,
        };
        let h = raw.as_ptr();
        let snd = if source { WINDOW } else { RECEIVER_SEND };
        unsafe {
            ikcp_setoutput(h, output::<W>);
            ensure!(ikcp_setmtu(h, (MTU - 28) as i32) == 0);
            ensure!(ikcp_wndsize(h, snd as i32, WINDOW as i32) == 0);
            ensure!(ikcp_nodelay(h, 1, INTERVAL as i32, FAST_RESEND, 1) == 0);
            relay_stream(h);
        }
        Ok(k)
    }
    pub fn start_live(&mut self, peer: std::net::IpAddr) {
        let tail = crate::rto::Tail::new(peer);
        unsafe { relay_floor(self.raw.as_ptr(), tail.floor()) };
        self.tail = Some(tail);
    }
    pub fn conv(&self) -> u32 {
        self.conv
    }
    pub fn output(&self) -> &W {
        unsafe { &self.sink.as_ref().writer }
    }
    pub fn output_mut(&mut self) -> &mut W {
        unsafe { &mut self.sink.as_mut().writer }
    }
    fn finish(&mut self) -> Result<()> {
        let sink = unsafe { self.sink.as_mut() };
        sink.writer.flush()?;
        if let Some(e) = sink.failure.take() {
            return Err(e.into());
        }
        Ok(())
    }
    pub fn wait_ms(&self, now: u32) -> u32 {
        let next = unsafe { ikcp_check(self.raw.as_ptr(), now) };
        // A resend can be due before the next KCP flush. Avoid a busy loop.
        next.wrapping_sub(now).clamp(1, INTERVAL)
    }
    pub fn update(&mut self, now: u32) -> Result<()> {
        unsafe { ikcp_update(self.raw.as_ptr(), now) };
        self.finish()
    }
    pub fn flush(&mut self, now: u32) -> Result<()> {
        unsafe { relay_flush(self.raw.as_ptr(), now) };
        self.finish()
    }
    pub fn send(&mut self, b: &[u8]) -> Result<()> {
        let n = b.len().try_into()?;
        ensure!(
            unsafe { ikcp_send(self.raw.as_ptr(), b.as_ptr(), n) } == n,
            "KCP short send"
        );
        Ok(())
    }
    pub fn input(&mut self, b: &[u8], now: u32) -> Result<()> {
        let mut delay = 0u32;
        let sample = if self.tail.is_some() {
            &mut delay as *mut u32
        } else {
            std::ptr::null_mut()
        };
        let h = self.raw.as_ptr();
        ensure!(
            unsafe { relay_input(h, b.as_ptr(), b.len().try_into()?, now, sample) } == 0,
            "invalid KCP input"
        );
        if delay > 0
            && delay < crate::DEAD.as_millis() as u32
            && let Some(tail) = self.tail.as_mut()
            && let Some(floor) = tail.observe(now, delay)
        {
            unsafe { relay_floor(h, floor) };
        }
        self.acked += unsafe { relay_acked(h) } as u64;
        Ok(())
    }
    pub fn recv(&mut self, b: &mut [u8]) -> Result<usize, ()> {
        let n = b.len().try_into().map_err(|_| ())?;
        unsafe { ikcp_recv(self.raw.as_ptr(), b.as_mut_ptr(), n) }
            .try_into()
            .map_err(|_| ())
    }
    pub fn peeksize(&self) -> Result<usize, ()> {
        unsafe { ikcp_peeksize(self.raw.as_ptr()) }
            .try_into()
            .map_err(|_| ())
    }
    pub fn wait_snd(&self) -> usize {
        (unsafe { ikcp_waitsnd(self.raw.as_ptr()) }) as usize
    }
    pub fn acked_bytes(&self) -> u64 {
        self.acked
    }
    pub fn transport_stats(&self) -> TransportStats {
        let mut link = Snapshot::default();
        unsafe { relay_stats(self.raw.as_ptr(), &mut link) };
        TransportStats {
            link,
            acked_bytes: self.acked,
            rtt_p999_ms: self.tail.as_ref().and_then(|t| t.p999),
            rtt_samples: self.tail.as_ref().map_or(0, |t| t.count()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[derive(Default)]
    struct Packets(Vec<Vec<u8>>);
    impl Write for Packets {
        fn write(&mut self, b: &[u8]) -> io::Result<usize> {
            self.0.push(b.to_vec());
            Ok(b.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    #[test]
    fn only_new_unambiguous_acks_use_current_clock() -> Result<()> {
        let mut tx = Kcp::new(4, Packets::default(), true)?;
        let mut rx = Kcp::new(4, Packets::default(), false)?;
        tx.start_live("192.0.2.11".parse()?);
        tx.update(0)?;
        rx.update(0)?;
        tx.send(b"first")?;
        tx.flush(8)?;
        rx.input(&tx.output_mut().0.pop().unwrap(), 18)?;
        rx.flush(20)?;
        let ack = rx.output_mut().0.pop().unwrap();
        tx.input(&ack, 33)?;
        assert_eq!(tx.transport_stats().srtt_ms, 25);
        tx.input(&ack, 51)?;
        assert_eq!(tx.transport_stats().rtt_samples, 1);
        tx.send(b"next")?;
        tx.flush(60)?;
        tx.output_mut().0.clear();
        tx.update(400)?;
        rx.input(&tx.output_mut().0.pop().unwrap(), 410)?;
        rx.flush(415)?;
        tx.input(&rx.output_mut().0.pop().unwrap(), 426)?;
        assert_eq!(tx.transport_stats().rtt_samples, 1);
        assert_eq!(tx.wait_snd(), 0);
        Ok(())
    }
    #[test]
    fn lost_push_is_retransmitted_and_acked_once() -> Result<()> {
        let mut tx = Kcp::new(17, Packets::default(), true)?;
        let mut rx = Kcp::new(17, Packets::default(), false)?;
        tx.update(0)?;
        rx.update(0)?;
        let data: Vec<u8> = (0..10762).map(|i| (i % 251) as u8).collect();
        tx.send(&data)?;
        tx.flush(0)?;
        let packets = &mut tx.output_mut().0;
        assert_eq!(packets.len(), 8);
        assert_eq!(conversation(&packets.remove(1)), Some(17));
        assert!(packets.iter().all(|p| p.len() + 28 <= MTU as usize));
        for p in packets.drain(..).rev() {
            rx.input(&p, 0)?;
        }
        assert!(rx.transport_stats().out_of_order > 0);
        let mut received = Vec::new();
        for ms in (10..=1000).step_by(10) {
            rx.update(ms)?;
            for p in rx.output_mut().0.drain(..) {
                tx.input(&p, ms)?;
                tx.input(&p, ms)?;
            }
            tx.update(ms)?;
            for p in tx.output_mut().0.drain(..) {
                rx.input(&p, ms)?;
            }
            while let Ok(n) = rx.peeksize() {
                let mut b = vec![0; n];
                assert_eq!(rx.recv(&mut b), Ok(n));
                received.extend_from_slice(&b);
            }
            if tx.wait_snd() == 0 {
                break;
            }
        }
        assert_eq!(received, data);
        assert_eq!(tx.wait_snd(), 0);
        assert_eq!(tx.transport_stats().acked_bytes, data.len() as u64);
        assert!(tx.transport_stats().timeout_retrans > 0);
        Ok(())
    }
    #[test]
    fn output_failure_reaches_rust() -> Result<()> {
        let mut tx = Kcp::new(5, io::Cursor::new(&mut [][..]), true)?;
        tx.update(0)?;
        tx.send(b"sample")?;
        assert!(tx.flush(0).is_err());
        Ok(())
    }
}
