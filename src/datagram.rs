//! Each UDP segment carries its own nonce and authentication tag.
#[cfg(target_os = "linux")]
use std::os::fd::AsRawFd;
use std::{io, net::UdpSocket};
const MAX_PACKET: usize = 1500;
#[cfg(target_os = "linux")]
const BURST: usize = 8;
const MAX_BATCH: usize = 256;

pub struct Batch {
    data: Vec<u8>,
    #[cfg(target_os = "linux")]
    gro: bool,
}
impl Batch {
    pub fn new(udp: &UdpSocket, live: bool) -> Self {
        #[cfg(target_os = "linux")]
        {
            let gro = set_gro(udp, true).is_ok();
            let size = if gro { 65536 } else { MAX_PACKET };
            Self {
                data: vec![0; size * if gro && !live { 1 } else { BURST }],
                gro,
            }
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = (udp, live);
            Self {
                data: vec![0; MAX_PACKET],
            }
        }
    }
    pub fn drain(
        &mut self,
        udp: &UdpSocket,
        mut input: impl FnMut(&mut [u8], bool),
    ) -> io::Result<()> {
        #[cfg(target_os = "linux")]
        {
            let size = if self.gro { 65536 } else { MAX_PACKET };
            let burst = self.data.len() / size;
            let mut processed = 0;
            // Budget in original datagrams, not coalesced messages. Always
            // finish a successful syscall before returning to KCP timers.
            while processed < MAX_BATCH {
                let mut iov: [libc::iovec; BURST] = unsafe { std::mem::zeroed() };
                let mut msgs: [libc::mmsghdr; BURST] = unsafe { std::mem::zeroed() };
                let mut control = [[0usize; 4]; BURST];
                for (i, b) in self.data.chunks_exact_mut(size).enumerate() {
                    iov[i].iov_base = b.as_mut_ptr().cast();
                    iov[i].iov_len = b.len();
                    let h = &mut msgs[i].msg_hdr;
                    h.msg_iov = &mut iov[i];
                    h.msg_iovlen = 1;
                    if self.gro {
                        h.msg_control = control[i].as_mut_ptr().cast();
                        h.msg_controllen = std::mem::size_of_val(&control[i]) as _;
                    }
                }
                // All pointers reference distinct buffers alive across recvmmsg.
                let n = unsafe {
                    libc::recvmmsg(
                        udp.as_raw_fd(),
                        msgs.as_mut_ptr(),
                        burst as _,
                        libc::MSG_DONTWAIT as _,
                        std::ptr::null_mut(),
                    )
                };
                if n < 0 {
                    let e = io::Error::last_os_error();
                    return match e.kind() {
                        io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted => Ok(()),
                        _ => Err(e),
                    };
                }
                for (msg, b) in msgs[..n as usize]
                    .iter()
                    .zip(self.data.chunks_exact_mut(size))
                {
                    let len = msg.msg_len as usize;
                    let Some(step) = segment_size(&msg.msg_hdr, len) else {
                        processed += 1;
                        continue;
                    };
                    for d in b[..len].chunks_mut(step) {
                        input(d, step < len);
                        processed += 1;
                    }
                }
                if n < burst as i32 {
                    break;
                }
            }
        }
        #[cfg(not(target_os = "linux"))]
        for _ in 0..MAX_BATCH {
            match udp.recv(&mut self.data) {
                Ok(n) => input(&mut self.data[..n], false),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }
}

#[cfg(target_os = "linux")]
fn set_gro(udp: &UdpSocket, enable: bool) -> io::Result<()> {
    let v = libc::c_int::from(enable);
    let rc = unsafe {
        libc::setsockopt(
            udp.as_raw_fd(),
            libc::IPPROTO_UDP,
            libc::UDP_GRO,
            (&v as *const libc::c_int).cast(),
            std::mem::size_of_val(&v) as _,
        )
    };
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(target_os = "linux")]
fn segment_size(h: &libc::msghdr, len: usize) -> Option<usize> {
    if len == 0 || h.msg_flags & (libc::MSG_TRUNC | libc::MSG_CTRUNC) != 0 {
        return None;
    }
    // Only called on kernel-filled msghdrs while aligned control storage is live.
    unsafe {
        let mut c = libc::CMSG_FIRSTHDR(h);
        while !c.is_null() {
            if (*c).cmsg_level == libc::IPPROTO_UDP && (*c).cmsg_type == libc::UDP_GRO {
                if (*c).cmsg_len < libc::CMSG_LEN(4) as _ {
                    return None;
                }
                let step = libc::CMSG_DATA(c).cast::<libc::c_int>().read_unaligned() as usize;
                return (1..=len.min(MAX_PACKET)).contains(&step).then_some(step);
            }
            c = libc::CMSG_NXTHDR(h, c);
        }
    }
    // A GRO-enabled socket can also deliver ordinary datagrams.
    (len <= MAX_PACKET).then_some(len)
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn gro_and_fallback() -> io::Result<()> {
        let rx = UdpSocket::bind("127.0.0.1:0")?;
        rx.set_nonblocking(true)?;
        let tx = UdpSocket::bind("127.0.0.1:0")?;
        tx.connect(rx.local_addr()?)?;
        let mut batch = Batch::new(&rx, true);
        let mut got = Vec::new();
        tx.send(b"plain")?;
        batch.drain(&rx, |b, merged| got.push((b.to_vec(), merged)))?;
        assert_eq!(got, [(b"plain".to_vec(), false)]);
        let segment = 1420i32;
        let enabled = unsafe {
            libc::setsockopt(
                tx.as_raw_fd(),
                libc::IPPROTO_UDP,
                libc::UDP_SEGMENT,
                (&segment as *const i32).cast(),
                4,
            )
        };
        if enabled == 0 {
            let data: Vec<u8> = (0..(7 * 1420 + 789)).map(|i| (i % 251) as u8).collect();
            for gro in [batch.gro, false] {
                if !gro {
                    if batch.gro {
                        set_gro(&rx, false)?
                    }
                    batch.gro = false;
                    batch.data.resize(BURST * MAX_PACKET, 0);
                }
                got.clear();
                tx.send(&data)?;
                batch.drain(&rx, |b, merged| got.push((b.to_vec(), merged)))?;
                assert_eq!(got.len(), 8);
                assert!(got.iter().map(|x| x.0.as_slice()).eq(data.chunks(1420)));
                if !gro {
                    assert!(got.iter().all(|x| !x.1));
                }
                println!(
                    "gro={gro} coalesced segments={}",
                    got.iter().filter(|x| x.1).count()
                );
            }
        }
        Ok(())
    }
    #[test]
    fn reject_truncation_and_missing_metadata() {
        let mut h: libc::msghdr = unsafe { std::mem::zeroed() };
        assert_eq!(segment_size(&h, 3000), None);
        assert_eq!(segment_size(&h, 0), None);
        for flag in [libc::MSG_TRUNC, libc::MSG_CTRUNC] {
            h.msg_flags = flag;
            assert_eq!(segment_size(&h, 1420), None);
        }
    }
}
