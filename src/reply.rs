//! Preserve the destination IPv6 address on replies from wildcard listeners.
use std::io;
use std::net::{Ipv6Addr, SocketAddr, UdpSocket};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct Reply {
    pub peer: SocketAddr,
    pub source: Option<(Ipv6Addr, u32)>,
}

impl Reply {
    pub fn send(self, udp: &UdpSocket, data: &[u8]) -> io::Result<usize> {
        #[cfg(target_os = "linux")]
        if self.source.is_some() {
            use std::os::fd::AsRawFd;
            let addr = socket2::SockAddr::from(self.peer);
            let mut iov = libc::iovec {
                iov_base: data.as_ptr().cast_mut().cast(),
                iov_len: data.len(),
            };
            let mut control = Control::new(self, None);
            // The address, datagram and aligned ancillary buffer remain live during sendmsg.
            let mut msg: libc::msghdr = unsafe { std::mem::zeroed() };
            msg.msg_name = addr.as_ptr().cast_mut().cast();
            msg.msg_namelen = addr.len();
            msg.msg_iov = &mut iov;
            msg.msg_iovlen = 1;
            control.attach(&mut msg);
            let n = unsafe { libc::sendmsg(udp.as_raw_fd(), &msg, 0) };
            return if n < 0 {
                Err(io::Error::last_os_error())
            } else {
                Ok(n as usize)
            };
        }
        udp.send_to(data, self.peer)
    }
}

pub fn enable(udp: &UdpSocket, addr: SocketAddr) -> io::Result<bool> {
    #[cfg(target_os = "linux")]
    if addr.is_ipv6() && addr.ip().is_unspecified() {
        use std::os::fd::AsRawFd;
        let on: libc::c_int = 1;
        let rc = unsafe {
            libc::setsockopt(
                udp.as_raw_fd(),
                libc::IPPROTO_IPV6,
                libc::IPV6_RECVPKTINFO,
                (&on as *const libc::c_int).cast(),
                std::mem::size_of_val(&on) as _,
            )
        };
        return if rc < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(true)
        };
    }
    let _ = (udp, addr);
    Ok(false)
}

pub fn receive(udp: &UdpSocket, buf: &mut [u8], pktinfo: bool) -> io::Result<(usize, Reply)> {
    #[cfg(target_os = "linux")]
    if pktinfo {
        return linux_receive(udp, buf);
    }
    let _ = pktinfo;
    let (n, peer) = udp.recv_from(buf)?;
    Ok((n, Reply { peer, source: None }))
}

#[cfg(target_os = "linux")]
const IP6_SPACE: usize =
    unsafe { libc::CMSG_SPACE(std::mem::size_of::<libc::in6_pktinfo>() as _) as _ };
#[cfg(target_os = "linux")]
const GSO_SPACE: usize = unsafe { libc::CMSG_SPACE(2) as _ };

#[cfg(target_os = "linux")]
#[repr(align(16))]
pub struct Control {
    bytes: [u8; IP6_SPACE + GSO_SPACE],
    used: usize,
}

#[cfg(target_os = "linux")]
impl Control {
    pub fn new(reply: Reply, segment: Option<u16>) -> Self {
        let mut buf = Self {
            bytes: [0; IP6_SPACE + GSO_SPACE],
            used: 0,
        };
        if let Some((address, ifindex)) = reply.source {
            buf.push(
                libc::IPPROTO_IPV6,
                libc::IPV6_PKTINFO,
                libc::in6_pktinfo {
                    ipi6_addr: libc::in6_addr {
                        s6_addr: address.octets(),
                    },
                    ipi6_ifindex: ifindex,
                },
            );
        }
        if let Some(size) = segment {
            buf.push(libc::IPPROTO_UDP, libc::UDP_SEGMENT, size);
        }
        buf
    }

    fn push<T>(&mut self, level: libc::c_int, kind: libc::c_int, value: T) {
        let len = std::mem::size_of::<T>() as _;
        let space = unsafe { libc::CMSG_SPACE(len) } as usize;
        assert!(self.used + space <= self.bytes.len());
        // CMSG_SPACE keeps the next header aligned. The kernel reads only used bytes.
        unsafe {
            let c = self
                .bytes
                .as_mut_ptr()
                .add(self.used)
                .cast::<libc::cmsghdr>();
            (*c).cmsg_level = level;
            (*c).cmsg_type = kind;
            (*c).cmsg_len = libc::CMSG_LEN(len) as _;
            libc::CMSG_DATA(c).cast::<T>().write_unaligned(value);
        }
        self.used += space;
    }

    pub fn attach(&mut self, msg: &mut libc::msghdr) {
        if self.used != 0 {
            msg.msg_control = self.bytes.as_mut_ptr().cast();
            msg.msg_controllen = self.used as _;
        }
    }
}

#[cfg(target_os = "linux")]
fn linux_receive(udp: &UdpSocket, buf: &mut [u8]) -> io::Result<(usize, Reply)> {
    use socket2::SockAddr;
    use std::os::fd::AsRawFd;
    loop {
        #[repr(align(16))]
        struct Input([u8; IP6_SPACE]);
        let mut input = Input([0; IP6_SPACE]);
        let mut iov = libc::iovec {
            iov_base: buf.as_mut_ptr().cast(),
            iov_len: buf.len(),
        };
        // try_init provides initialized sockaddr storage and validates its length.
        let ((n, source), addr) = unsafe {
            SockAddr::try_init(|storage, len| {
                let mut msg: libc::msghdr = std::mem::zeroed();
                msg.msg_name = storage.cast();
                msg.msg_namelen = *len;
                msg.msg_iov = &mut iov;
                msg.msg_iovlen = 1;
                msg.msg_control = input.0.as_mut_ptr().cast();
                msg.msg_controllen = input.0.len() as _;
                let n = libc::recvmsg(udp.as_raw_fd(), &mut msg, 0);
                if n < 0 {
                    return Err(io::Error::last_os_error());
                }
                *len = msg.msg_namelen;
                let mut src = None;
                if msg.msg_flags & (libc::MSG_TRUNC | libc::MSG_CTRUNC) == 0 {
                    let c = libc::CMSG_FIRSTHDR(&msg);
                    if !c.is_null()
                        && (*c).cmsg_level == libc::IPPROTO_IPV6
                        && (*c).cmsg_type == libc::IPV6_PKTINFO
                        && (*c).cmsg_len
                            >= libc::CMSG_LEN(std::mem::size_of::<libc::in6_pktinfo>() as _) as _
                    {
                        let info = libc::CMSG_DATA(c)
                            .cast::<libc::in6_pktinfo>()
                            .read_unaligned();
                        let ip = Ipv6Addr::from(info.ipi6_addr.s6_addr);
                        if !ip.is_unspecified() && !ip.is_multicast() {
                            // Route global traffic normally; link-local addresses need an interface scope.
                            src = Some((
                                ip,
                                if ip.is_unicast_link_local() {
                                    info.ipi6_ifindex
                                } else {
                                    0
                                },
                            ));
                        }
                    }
                }
                Ok((n as usize, src))
            })?
        };
        if let (Some(peer), Some(source)) = (addr.as_socket(), source) {
            return Ok((
                n,
                Reply {
                    peer,
                    source: Some(source),
                },
            ));
        }
        // Never reply from a different address if pktinfo was missing or truncated.
    }
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn v6_wildcard_reply_uses_destination() {
    let server = UdpSocket::bind("[::]:0").unwrap();
    assert!(enable(&server, server.local_addr().unwrap()).unwrap());
    let client = UdpSocket::bind("[::1]:0").unwrap();
    client
        .set_read_timeout(Some(std::time::Duration::from_secs(1)))
        .unwrap();
    client
        .connect((Ipv6Addr::LOCALHOST, server.local_addr().unwrap().port()))
        .unwrap();
    client.send(b"ping").unwrap();
    let mut b = [0; 32];
    let (n, reply) = receive(&server, &mut b, true).unwrap();
    assert_eq!(&b[..n], b"ping");
    assert_eq!(reply.source, Some((Ipv6Addr::LOCALHOST, 0)));
    reply.send(&server, b"pong").unwrap();
    let n = client.recv(&mut b).unwrap();
    assert_eq!(&b[..n], b"pong");
}
