use super::*;
use ring::rand::{SecureRandom, SystemRandom};
// Spend at most one batch of credit after idle. Charge before sending so a
// delayed wakeup cannot create an additional burst.
pub struct BatchPace {
    last: Instant,
    credit: u64,
}
impl BatchPace {
    pub fn new() -> Self {
        Self {
            last: Instant::now(),
            credit: u64::MAX,
        }
    }

    pub(super) fn wait(&mut self, bytes: usize, mbps: u64, max_bytes: usize) {
        // Credit units are bit nanoseconds per microsecond, i.e. bytes × 8000.
        let now = Instant::now();
        let cap = max_bytes as u64 * 8000;
        let accrued = now.duration_since(self.last).as_nanos().min(cap as u128) as u64;
        self.credit = (self.credit.min(cap) + accrued * mbps).min(cap);
        let cost = bytes as u64 * 8000;
        let deficit = cost.saturating_sub(self.credit);
        self.credit = self.credit.saturating_sub(cost);
        if deficit != 0 {
            let delay = D::from_nanos(deficit.div_ceil(mbps));
            let deadline = now + delay;
            while let Some(left) = deadline.checked_duration_since(Instant::now()) {
                thread::sleep(left);
            }
            self.last = deadline;
        } else {
            self.last = now;
        }
    }
}

pub fn mark_socket(c: C, udp: &UdpSocket) -> io::Result<()> {
    if c.dscp == 0 {
        return Ok(());
    }
    use std::os::fd::AsRawFd;
    let traffic_class = libc::c_int::from(c.dscp) << 2;
    let (level, option) = if udp.local_addr()?.is_ipv4() {
        (libc::IPPROTO_IP, libc::IP_TOS)
    } else {
        (libc::IPPROTO_IPV6, libc::IPV6_TCLASS)
    };
    let result = unsafe {
        libc::setsockopt(
            udp.as_raw_fd(),
            level,
            option,
            (&traffic_class as *const libc::c_int).cast(),
            std::mem::size_of_val(&traffic_class) as libc::socklen_t,
        )
    };
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[derive(Default, Clone, Copy)]
pub struct DatagramStats {
    pub sent: u64,
    pub received: u64,
    pub lost_local: u64,
    pub sent_bytes: u64,
    pub received_bytes: u64,
    pub gro_packets: u64,
}

pub fn open<'a>(c: C, b: &'a mut [u8]) -> Option<&'a mut [u8]> {
    if b.len() < 36 {
        return None;
    }
    let (nonce, body) = b.split_at_mut(12);
    c.rx_key
        .open_in_place(
            aead::Nonce::try_assume_unique_for_key(nonce).ok()?,
            aead::Aad::empty(),
            body,
        )
        .ok()
}
// Authenticated out-of-band message, shorter than any KCP segment.
const CLOSE: &[u8; 8] = b"SRLYEND1";
pub fn close_conv(p: &[u8]) -> Option<u32> {
    Some(u32::from_be_bytes(p.strip_prefix(CLOSE)?.try_into().ok()?))
}
pub const MAX_BATCH: usize = 8;
struct Tx {
    c: C,
    udp: Arc<UdpSocket>,
    dst: Option<Reply>,
    ip_overhead: usize,
    rng: SystemRandom,
    random: [[u8; 12]; 32],
    remaining: usize,
    slots: Box<[[u8; 1500]; MAX_BATCH]>,
    lens: [usize; MAX_BATCH],
    used: usize,
    stats: DatagramStats,
    #[cfg(target_os = "linux")]
    gso: bool,
}
impl Tx {
    fn packet(&mut self, body: &[u8]) -> io::Result<()> {
        if self.remaining == 0 {
            self.rng
                .fill(self.random.as_flattened_mut())
                .map_err(|_| io::Error::other("rng"))?;
            self.remaining = self.random.len();
        }
        self.remaining -= 1;
        let nonce = self.random[self.remaining];
        let b = &mut self.slots[self.used];
        b[..12].copy_from_slice(&nonce);
        let end = 12 + body.len();
        b[12..end].copy_from_slice(body);
        let tag = self
            .c
            .tx_key
            .seal_in_place_separate_tag(
                aead::Nonce::assume_unique_for_key(nonce),
                aead::Aad::empty(),
                &mut b[12..end],
            )
            .map_err(|_| io::Error::other("seal"))?;
        b[end..end + 16].copy_from_slice(tag.as_ref());
        if self.dst.is_none() {
            let cost = end + 16 + self.ip_overhead;
            let result = self.udp.send(&b[..end + 16]);
            self.record(
                u64::from(result.is_ok()),
                u64::from(result.is_err()),
                if result.is_ok() { cost } else { 0 },
            );
            result?;
            return Ok(());
        }
        self.lens[self.used] = end + 16;
        self.used += 1;
        if self.used == MAX_BATCH {
            self.flush_batch()
        }
        Ok(())
    }
    #[cfg(target_os = "linux")]
    fn send_linux(&mut self, dst: Reply, n: usize) -> usize {
        use std::os::fd::AsRawFd;
        if n < 2 {
            return 0;
        }
        let addr = socket2::SockAddr::from(dst.peer);
        let fd = self.udp.as_raw_fd();
        let mut iov: [libc::iovec; MAX_BATCH] = std::array::from_fn(|i| libc::iovec {
            iov_base: self.slots[i].as_mut_ptr().cast(),
            iov_len: self.lens[i],
        });
        // Linux UDP_SEGMENT accepts equal-sized datagrams followed by one
        // possibly shorter datagram. Each has its own nonce and GCM tag.
        let size = self.lens[0];
        if self.gso && self.lens[n - 1] <= size && self.lens[1..n - 1].iter().all(|&x| x == size) {
            let mut control = reply::Control::new(dst, Some(size as u16));
            let done = unsafe {
                let mut h: libc::msghdr = std::mem::zeroed();
                h.msg_name = addr.as_ptr().cast_mut().cast();
                h.msg_namelen = addr.len();
                h.msg_iov = iov.as_mut_ptr();
                h.msg_iovlen = n as _;
                control.attach(&mut h);
                libc::sendmsg(fd, &h, 0)
            };
            if done >= 0 {
                GSO.fetch_add(n as u64, Relaxed);
                return n;
            }
            // Some OpenWrt kernels or routes do not support segmentation.
            self.gso = false;
        }
        let mut msgs: [libc::mmsghdr; MAX_BATCH] = unsafe { std::mem::zeroed() };
        let mut control = reply::Control::new(dst, None);
        for i in 0..n {
            let h = &mut msgs[i].msg_hdr;
            control.attach(h);
            h.msg_name = addr.as_ptr().cast_mut().cast();
            h.msg_namelen = addr.len();
            h.msg_iov = &mut iov[i];
            h.msg_iovlen = 1;
        }
        // Each descriptor points into fixed arrays until the syscall completes.
        let done = unsafe { libc::sendmmsg(fd, msgs.as_mut_ptr(), n as _, 0) };
        done.max(0) as usize
    }

    fn flush_batch(&mut self) {
        let n = std::mem::take(&mut self.used);
        if n == 0 {
            return;
        }
        let dst = self.dst.unwrap();
        let overhead = self.ip_overhead;
        let cost = self.lens[..n].iter().sum::<usize>() + n * overhead;
        if self.c.wire_limit != 0 {
            self.c
                .pace
                .lock()
                .unwrap()
                .wait(cost, self.c.wire_limit, MAX_BATCH * 1548);
        }
        #[cfg(target_os = "linux")]
        let sent = self.send_linux(dst, n);
        #[cfg(not(target_os = "linux"))]
        let sent = 0;
        let mut failed = 0;
        // Unsent suffix only, also covers unsupported sendmmsg.
        let mut bytes = cost;
        for i in sent..n {
            if dst.send(&self.udp, &self.slots[i][..self.lens[i]]).is_err() {
                bytes -= self.lens[i] + overhead;
                failed += 1;
            }
        }
        self.record(n as u64 - failed, failed, bytes);
    }

    fn record(&mut self, sent: u64, failed: u64, bytes: usize) {
        self.stats.sent += sent;
        self.stats.lost_local += failed;
        self.stats.sent_bytes += bytes as u64;
        PACKETS.fetch_add(sent, Relaxed);
        DROPS.fetch_add(failed, Relaxed);
        WIRE.fetch_add(bytes as u64, Relaxed);
    }
}

pub struct Output {
    tx: Tx,
}
impl Write for Output {
    fn flush(&mut self) -> io::Result<()> {
        self.tx.flush_batch();
        Ok(())
    }
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        self.tx.packet(b)?;
        Ok(b.len())
    }
}
pub struct Session {
    pub k: kcp::Kcp<Output>,
    start: Instant,
    pub c: C,
}
impl Session {
    pub fn new(c: C, udp: Arc<UdpSocket>, dst: Option<Reply>, conv: u32) -> Result<Self> {
        let out = Output {
            tx: Tx {
                c,
                ip_overhead: if udp.local_addr()?.is_ipv4() { 28 } else { 48 },
                udp,
                dst,
                rng: SystemRandom::new(),
                random: [[0; 12]; 32],
                remaining: 0,
                slots: Box::new([[0; 1500]; MAX_BATCH]),
                lens: [0; MAX_BATCH],
                used: 0,
                stats: DatagramStats::default(),
                #[cfg(target_os = "linux")]
                gso: true,
            },
        };
        let mut k = kcp::Kcp::new(conv, out, dst.is_some())?;
        k.update(0)?;
        Ok(Self {
            k,
            start: Instant::now(),
            c,
        })
    }
    pub fn wait_time(&self) -> D {
        D::from_millis(
            self.k
                .wait_ms(self.start.elapsed().as_millis() as u32)
                .into(),
        )
    }
    pub fn tick(&mut self) -> Result<()> {
        self.k.update(self.start.elapsed().as_millis() as u32)?;
        Ok(())
    }
    pub fn start_live(&mut self) {
        let peer = self.k.output().tx.dst.expect("source peer").peer.ip();
        self.k.start_live(peer.to_canonical());
    }
    pub fn flush(&mut self) -> Result<()> {
        self.k.flush(self.start.elapsed().as_millis() as u32)
    }
    pub fn send(&mut self, b: &[u8]) -> Result<()> {
        self.k.send(b)?;
        self.flush()?;
        Ok(())
    }
    pub fn close_live(&mut self) {
        let mut msg = [0; 12];
        msg[..8].copy_from_slice(CLOSE);
        msg[8..].copy_from_slice(&self.k.conv().to_be_bytes());
        // No further ACKs after the player exits. Use independent nonces
        // and tolerate lost notifications without waiting on the HTTP thread.
        for _ in 0..3 {
            let _ = self.k.output_mut().tx.packet(&msg);
        }
    }
    pub fn add_gro(&mut self, n: u64) {
        self.k.output_mut().tx.stats.gro_packets += n;
    }
    pub fn datagrams(&self) -> DatagramStats {
        self.k.output().tx.stats
    }

    pub fn input(&mut self, p: &[u8]) {
        if self
            .k
            .input(p, self.start.elapsed().as_millis() as u32)
            .is_err()
        {
            return;
        }
        let tx = &mut self.k.output_mut().tx;
        tx.stats.received += 1;
        tx.stats.received_bytes += (p.len() + 28 + tx.ip_overhead) as u64;
    }
}
