use super::*;
use ring::rand::{SecureRandom, SystemRandom};
struct Rx {
    session: Session,
    live: bool,
    udp: Arc<UdpSocket>,
    pending: Vec<u8>,
    offset: usize,
    batch: crate::datagram::Batch,
}
impl Drop for Rx {
    fn drop(&mut self) {
        self.close_live();
    }
}
impl Rx {
    fn close_live(&mut self) {
        if std::mem::take(&mut self.live) {
            self.session.close_live();
        }
    }

    fn connect(c: C, id: &str) -> Result<Self> {
        let remote = c.get("remote");
        if let Ok(addr) = remote.parse::<SocketAddr>() {
            return Self::dial(c, id, addr, 2500)?.context("source rejected request");
        }
        ensure!(dns::domain(remote).is_some(), "invalid target");
        let pin = dns::PIN
            .lock()
            .unwrap()
            .filter(|(time, _)| time.elapsed() < 120 * SEC)
            .map(|(_, addr)| addr);
        let normal = pin.map_or_else(|| dns::system(remote), |addr| vec![addr]);
        if let Some(&dst) = normal.first()
            && let Ok(result) = Self::dial(c, id, dst, 1500)
        {
            return result.context("source rejected request");
        }
        Self::recover(c, id, &normal, None)
    }
    fn recover(c: C, id: &str, normal: &[SocketAddr], lease: Option<&Lease>) -> Result<Self> {
        let remote = c.get("remote");
        let failed = normal.first().copied();
        let mut candidates = dns::alternatives(remote, failed).peekable();
        let retry = if candidates.peek().is_none() {
            failed.map(|a| (a, false))
        } else {
            None
        };
        for (dst, authoritative) in candidates.chain(retry) {
            ensure!(lease.is_none_or(Lease::valid), "channel switched");
            if let Ok(result) = Self::dial(c, id, dst, 2000) {
                let rx = result.context("source rejected request")?;
                dns::pin(dst, authoritative);
                return Ok(rx);
            }
        }
        bail!("KCP unavailable")
    }
    fn dial(c: C, id: &str, dst: SocketAddr, timeout: u64) -> Result<Option<Self>> {
        let live_req = live_request_id(id);
        let request_id = live_req.as_deref().unwrap_or(id);
        let bind = c.client_bind(dst);
        let end = Instant::now() + D::from_millis(timeout);
        let udp = Arc::new(UdpSocket::bind(bind)?);
        mark_socket(c, &udp).context("set DSCP")?;
        udp.connect(dst)?;
        let _ = SockRef::from(&*udp).set_recv_buffer_size(4 << 20);

        let mut conv = [0; 4];
        SystemRandom::new()
            .fill(&mut conv)
            .map_err(|_| io::Error::other("rng"))?;
        let conv = u32::from_le_bytes(conv);
        udp.set_nonblocking(true)?;
        let mut rx = Self {
            live: live_req.is_some(),
            session: Session::new(c, udp.clone(), None, conv)?,
            batch: crate::datagram::Batch::new(&udp, live_req.is_some()),
            udp,
            pending: vec![],
            offset: 0,
        };
        rx.session.send(request_id.as_bytes())?;
        let mut first = vec![];
        loop {
            ensure!(Instant::now() < end, "timeout");
            rx.pump()?;
            rx.drain(&mut first, 1);
            if let Some(&status) = first.first() {
                ensure!(
                    live_req.is_none() || status == 0 || status == FRAMED_LIVE,
                    "incompatible live stream protocol"
                );
                return Ok((status != 0).then_some(rx));
            }
        }
    }
    fn pump(&mut self) -> Result<()> {
        use std::os::fd::AsRawFd;
        let mut fd = libc::pollfd {
            fd: self.udp.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        let timeout = self.session.wait_time().as_millis() as i32;
        // The socket stays open and fd is writable for this synchronous call.
        let ready = unsafe { libc::poll(&mut fd, 1, timeout) };
        if ready <= 0 {
            if ready < 0 {
                let e = io::Error::last_os_error();
                if e.kind() != io::ErrorKind::Interrupted {
                    return Err(e.into());
                }
            }
            return self.session.tick();
        }
        let session = &mut self.session;
        self.batch.drain(&self.udp, |packet, gro| {
            if let Some(p) = open(session.c, packet) {
                if gro {
                    session.add_gro(1);
                }
                session.input(p);
            }
        })?;
        self.session.tick()
    }
    fn drain(&mut self, v: &mut Vec<u8>, limit: usize) {
        if !self.pending.is_empty() {
            let end = (self.offset + limit - v.len()).min(self.pending.len());
            v.extend_from_slice(&self.pending[self.offset..end]);
            self.offset = end;
            if end == self.pending.len() {
                self.pending.clear();
                self.offset = 0;
            }
        }
        while v.len() < limit {
            let Ok(n) = self.session.k.peeksize() else {
                break;
            };
            if n > limit - v.len() {
                self.pending.resize(n, 0);
                self.session.k.recv(&mut self.pending).unwrap();
                let take = limit - v.len();
                v.extend_from_slice(&self.pending[..take]);
                self.offset = take;
                break;
            }
            let at = v.len();
            v.resize(at + n, 0);
            self.session.k.recv(&mut v[at..]).unwrap();
        }
    }
    fn read(&mut self, v: &mut Vec<u8>, n: usize, end: Instant) -> Result<()> {
        loop {
            self.drain(v, n);
            if v.len() == n {
                return Ok(());
            }
            ensure!(Instant::now() < end, "timeout");
            self.pump()?
        }
    }
    fn pull(c: C, id: &str, max: usize) -> Result<Vec<u8>> {
        let mut rx = Self::connect(c, id)?;
        let end = Instant::now() + 12 * SEC;
        let mut head = vec![];
        rx.read(&mut head, 4, end)?;
        let n = u32::from_be_bytes(head.try_into().unwrap()) as usize;
        ensure!(n > 0 && n <= max);
        let mut b = Vec::with_capacity(n);
        rx.read(&mut b, n, end)?;
        rx.session.send(&[1])?;
        Ok(b)
    }
    fn stream(
        &mut self,
        lease: &Lease,
        id: &str,
        mut send: impl FnMut(&[u8]) -> Result<()>,
    ) -> Result<()> {
        let capacity = MAX_LIVE_FRAME;
        let mut buf = Vec::with_capacity(capacity);
        let mut header = Vec::with_capacity(2);
        let mut remaining = 0;
        let mut last = Instant::now();
        let mut pin_refreshed = last;
        let mut recovered = false;

        let domain = dns::domain(self.session.c.get("remote")).is_some();
        while lease.valid() {
            lease.0.sample(&self.session);
            let mut eof = false;
            if remaining == 0 {
                self.drain(&mut header, 2);
                if header.len() == 2 {
                    let length = u16::from_be_bytes([header[0], header[1]]);
                    header.clear();
                    ensure!(length != LIVE_ERROR, "upstream read failed");
                    ensure!(
                        usize::from(length) <= MAX_LIVE_FRAME,
                        "invalid live frame length"
                    );
                    eof = length == LIVE_EOF;
                    remaining = usize::from(length);
                }
            }
            if remaining != 0 {
                self.drain(&mut buf, capacity.min(remaining));
                remaining -= buf.len();
            }
            if !buf.is_empty() {
                last = Instant::now();
                recovered = false;

                lease.0.transport_progress();
                if domain && last.duration_since(pin_refreshed) >= 60 * SEC {
                    dns::pin(self.udp.peer_addr()?, false);
                    pin_refreshed = last;
                }
                send(&buf)?;
                buf.clear();
            }
            if eof {
                self.session.flush()?;
                return Ok(());
            }
            ensure!(last.elapsed() < DEAD);
            let stalled = domain && !recovered && last.elapsed() >= 3 * SEC;
            if !stalled {
                if !self.pending.is_empty() || self.session.k.peeksize().is_ok() {
                    continue;
                }
                match self.pump() {
                    Ok(()) => continue,
                    Err(e) if !domain || recovered => return Err(e),
                    Err(e) => eprintln!("live receive error: {e:#}"),
                }
            }
            let old = self.udp.peer_addr()?;
            self.close_live();
            *self = Self::recover(self.session.c, id, &[old], Some(lease))?;
            header.clear();
            remaining = 0;
            recovered = true;
            last = Instant::now();
        }
        Ok(())
    }
}
struct PlayerBuffer<'a, W> {
    target: D,
    first: Option<Instant>,
    bytes: Vec<u8>,
    lease: &'a Lease,
    write: W,
}

impl<'a, W: FnMut(&[u8]) -> Result<()>> PlayerBuffer<'a, W> {
    fn new(target: D, lease: &'a Lease, write: W) -> Self {
        Self {
            target,
            first: None,
            bytes: Vec::new(),
            lease,
            write,
        }
    }

    fn push(&mut self, b: &[u8]) -> Result<()> {
        if self.target.is_zero() {
            return (self.write)(b);
        }
        let first = self.first.get_or_insert_with(|| {
            self.lease.0.start_buffering();
            Instant::now()
        });
        // Cap storage even if the upstream starts with an unusually large burst.
        if first.elapsed() >= self.target || self.bytes.len() + b.len() > 32 << 20 {
            self.release()?;
            return (self.write)(b);
        }
        self.bytes.extend_from_slice(b);
        self.lease
            .0
            .startup_bytes
            .store(self.bytes.len() as u64, Relaxed);
        Ok(())
    }

    fn release(&mut self) -> Result<()> {
        self.target = D::ZERO;
        if self.bytes.is_empty() || !self.lease.valid() {
            return Ok(());
        }
        self.lease
            .0
            .startup_wait_ms
            .store(self.first.unwrap().elapsed().as_millis() as u64, Relaxed);
        let bytes = std::mem::take(&mut self.bytes);
        for b in bytes.chunks(64 << 10) {
            if !self.lease.valid() {
                break;
            }
            (self.write)(b)?;
            self.lease
                .0
                .startup_bytes
                .fetch_sub(b.len() as u64, Relaxed);
        }
        Ok(())
    }
}

fn live(c: C, s: &mut TcpStream, id: &str, head: bool) -> Result<()> {
    if head {
        s.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: video/mp2t\r\nConnection: close\r\n\r\n")?;
        return Ok(());
    }
    let lease = Lease::take(c.cat.read().unwrap().names.get(id).cloned());
    let Ok(mut rx) = Rx::connect(c, id) else {
        return reply(
            s,
            502,
            "text/plain",
            b"StreamRelay source unavailable\n",
            false,
        );
    };
    s.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: video/mp2t\r\nCache-Control: no-store\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n")?;

    let write_chunk = |b: &[u8]| -> Result<()> {
        // Send chunk length, payload and CRLF together without copying the TS.
        let mut header = [0u8; 16];
        let mut cursor = io::Cursor::new(&mut header[..]);
        write!(cursor, "{:x}\r\n", b.len())?;
        let n = cursor.position() as usize;
        let slices = &mut [
            io::IoSlice::new(&header[..n]),
            io::IoSlice::new(b),
            io::IoSlice::new(b"\r\n"),
        ][..];
        let mut remaining = slices;
        while !remaining.is_empty() {
            let written = s.write_vectored(remaining)?;
            ensure!(written > 0, "closed");
            io::IoSlice::advance_slices(&mut remaining, written);
        }
        VIDEO.fetch_add(b.len() as _, Relaxed);
        lease.0.delivered(b);
        Ok(())
    };
    let mut player = PlayerBuffer::new(c.prebuffer, &lease, write_chunk);
    let result = rx.stream(&lease, id, |v| player.push(v));
    rx.close_live();
    player.release()?;
    result?;
    drop(player);
    s.write_all(b"0\r\n\r\n")?;
    Ok(())
}
fn reply(s: &mut TcpStream, status: u16, ct: &str, b: &[u8], head: bool) -> Result<()> {
    let reason = match status {
        200 => "OK",
        405 => "Method Not Allowed",
        502 => "Bad Gateway",
        _ => "Not Found",
    };
    let extra = if ct.starts_with("image/") {
        "X-Content-Type-Options: nosniff\r\n"
    } else if ct.starts_with("audio/") {
        "Cache-Control: no-cache\r\n"
    } else {
        ""
    };
    write!(
        s,
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {ct}\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n",
        b.len()
    )?;
    if !head {
        s.write_all(b)?
    }
    Ok(())
}
fn image_type(b: &[u8]) -> Option<&'static str> {
    for (sig, ct) in [
        (b"\x89PNG\r\n\x1a\n".as_slice(), "png"),
        (b"\xff\xd8\xff", "jpeg"),
        (b"GIF87a", "gif"),
        (b"GIF89a", "gif"),
        (b"BM", "bmp"),
        (b"\0\0\x01\0", "x-icon"),
        (b"\0\0\x02\0", "x-icon"),
    ] {
        if b.starts_with(sig) {
            return Some(match ct {
                "png" => "image/png",
                "jpeg" => "image/jpeg",
                "gif" => "image/gif",
                "bmp" => "image/bmp",
                _ => "image/x-icon",
            });
        }
    }
    (b.starts_with(b"RIFF") && b.get(8..15) == Some(b"WEBPVP8")).then_some("image/webp")
}
fn handle(c: C, mut sock: TcpStream) -> Result<()> {
    let s = &mut sock;
    s.set_read_timeout(Some(3 * SEC))?;
    s.set_write_timeout(Some(DEAD))?;
    let mut buf = [0; 8192];
    let mut n = 0;
    let mut headers = [httparse::EMPTY_HEADER; 64];
    let mut req = httparse::Request::new(&mut headers);
    let start = Instant::now();
    loop {
        let got = s.read(&mut buf[n..])?;
        ensure!(got > 0 && start.elapsed() < 3 * SEC);
        n += got;
        if buf[..n].windows(4).any(|w| w == b"\r\n\r\n") {
            break;
        }
    }
    ensure!(req.parse(&buf[..n])?.is_complete());
    let head = req.method == Some("HEAD");
    if !head && req.method != Some("GET") {
        return reply(s, 405, "text/plain", b"method\n", false);
    }
    let path = req.path.unwrap_or("").split('?').next().unwrap();
    match path {
        "/health" => {
            if Rx::connect(c, "00000000000000000000000000000000").is_ok() {
                return reply(
                    s,
                    200,
                    "text/plain; charset=utf-8",
                    b"KCP source reachable\n",
                    head,
                );
            }
            return reply(s, 502, "text/plain", b"KCP source unavailable\n", head);
        }
        "/playlist.m3u" => {
            refresh(c, || receiver_list(&Rx::pull(c, LIST, M3U)?, c.get("lan")));
            let p = {
                let cat = c.cat.read().unwrap();
                if c.get("lan").is_empty() {
                    let addr = s.local_addr()?;
                    cat.local_list(SocketAddr::new(addr.ip().to_canonical(), addr.port()))
                } else {
                    cat.text.clone()
                }
            };
            if p.is_empty() {
                return reply(
                    s,
                    502,
                    "text/plain",
                    b"StreamRelay playlist unavailable\n",
                    head,
                );
            }
            return reply(s, 200, "audio/x-mpegurl; charset=utf-8", p.as_bytes(), head);
        }
        "/epg.xml" => {
            if let Ok(b) = Rx::pull(c, GUIDE, XML) {
                return reply(s, 200, "application/xml; charset=utf-8", &b, head);
            }
        }
        _ => {
            if let Some(id) = path.strip_prefix("/logo/").filter(|v| logo(v))
                && let Ok(b) = Rx::pull(c, id, LOGO)
                && let Some(ct) = image_type(&b)
            {
                return reply(s, 200, ct, &b, head);
            }
            if let Some(id) = path
                .strip_prefix("/live/")
                .filter(|id| id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()))
            {
                // TVs may reopen a cached channel before requesting the current playlist.
                if !c.cat.read().unwrap().ids.contains_key(id) {
                    refresh(c, || receiver_list(&Rx::pull(c, LIST, M3U)?, c.get("lan")));
                }
                if c.cat.read().unwrap().ids.contains_key(id) {
                    return live(c, s, id, head);
                }
            }
        }
    }
    reply(
        s,
        404,
        "text/plain; charset=utf-8",
        b"404 page not found\n",
        head,
    )
}
fn serve(c: C, l: TcpListener) -> Result<()> {
    let (gate, slots) = ch::bounded(48);
    for conn in l.incoming() {
        let s = conn?;
        if gate.try_send(()).is_err() {
            continue;
        }
        let release = slots.clone();
        thread::Builder::new().spawn(move || {
            let _ = handle(c, s);
            let _ = release.recv();
        })?;
    }
    Ok(())
}
fn http_listener(addr: &str) -> Result<TcpListener> {
    let socket_addr: SocketAddr = addr.parse()?;
    if socket_addr.is_ipv6() && socket_addr.ip().is_unspecified() {
        let socket = socket2::Socket::new(socket2::Domain::IPV6, socket2::Type::STREAM, None)?;
        socket.set_only_v6(false)?;
        socket.set_reuse_address(true)?;
        socket.bind(&socket_addr.into())?;
        socket.listen(128)?;
        return Ok(socket.into());
    }
    Ok(TcpListener::bind(socket_addr)?)
}

#[test]
fn wildcard_http_listener_is_dual_stack() {
    let listen = http_listener("[::]:0").unwrap();
    let port = listen.local_addr().unwrap().port();
    for address in [
        SocketAddr::from(([127, 0, 0, 1], port)),
        SocketAddr::new(Ipv6Addr::LOCALHOST.into(), port),
    ] {
        let _client = TcpStream::connect_timeout(&address, SEC).unwrap();
        let (_, remote) = listen.accept().unwrap();
        assert_eq!(remote.ip().to_canonical().is_ipv4(), address.is_ipv4());
    }
}

pub fn run(c: C) -> Result<()> {
    let l = http_listener(c.get("listen"))?;
    eprintln!("ready receiver {} Rust", c.get("listen"));
    serve(c, l)
}
