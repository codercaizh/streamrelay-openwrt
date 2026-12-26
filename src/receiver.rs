use super::*;
use ring::rand::{SecureRandom, SystemRandom};
struct Rx {
    session: Session,
    udp: Arc<UdpSocket>,
    pending: Vec<u8>,
    batch: Box<[[u8; 1500]; 32]>,
}
// One configured remote per process. Only an authenticated reply can pin an address.
pub(super) static PIN: Mutex<Option<(Instant, SocketAddr)>> = Mutex::new(None);
impl Rx {
    fn connect(c: C, id: &str) -> Result<Self> {
        let remote = c.get("remote");
        if let Ok(addr) = remote.parse::<SocketAddr>() {
            return Self::dial(c, id, addr, 2500)?.context("source rejected request");
        }
        ensure!(dns::domain(remote).is_some(), "invalid target");
        let pin = PIN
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
        let fresh = dns::fresh(remote);
        let mut candidates: Vec<_> = normal.iter().skip(1).copied().collect();
        for dst in dns::system(remote).into_iter().chain(fresh.iter().copied()) {
            if Some(&dst) == normal.first() {
                continue;
            }
            if !candidates.contains(&dst) {
                candidates.push(dst)
            }
        }
        if candidates.is_empty()
            && let Some(&dst) = normal.first()
        {
            candidates.push(dst)
        }
        for dst in candidates.into_iter().take(4) {
            ensure!(lease.is_none_or(Lease::valid), "channel switched");
            if let Ok(result) = Self::dial(c, id, dst, 2000) {
                let rx = result.context("source rejected request")?;
                if fresh.contains(&dst) {
                    *PIN.lock().unwrap() = Some((Instant::now(), dst));
                    dns::RECOVERIES.fetch_add(1, Relaxed);
                    eprintln!("authoritative DNS reconnect succeeded");
                }
                return Ok(rx);
            }
        }
        bail!("KCP unavailable")
    }
    fn dial(c: C, id: &str, dst: SocketAddr, timeout: u64) -> Result<Option<Self>> {
        Self::dial_with_policy(c, id, dst, timeout, None)
    }
    fn dial_with_policy(
        c: C,
        id: &str,
        dst: SocketAddr,
        timeout: u64,
        trial: Option<Policy>,
    ) -> Result<Option<Self>> {
        let live_req = if trial.is_none() {
            live_request_id(id)
        } else {
            None
        };
        let request_id = live_req.as_deref().unwrap_or(id);
        let bind = c.client_bind(dst);
        let end = Instant::now() + D::from_millis(timeout);
        'retry: for _ in 0..3 {
            let udp = Arc::new(UdpSocket::bind(bind)?);
            mark_socket(c, &udp).context("set DSCP")?;
            udp.connect(dst)?;
            let _ = SockRef::from(&*udp).set_recv_buffer_size(4 << 20);

            let mut conv = [0; 4];
            SystemRandom::new()
                .fill(&mut conv)
                .map_err(|_| io::Error::other("rng"))?;
            let conv = u32::from_le_bytes(conv);
            let attempt = if let Some(p) = trial {
                Some(policy::Attempt::with_policy(p)?)
            } else {
                c.auto.then(|| policy::Attempt::new(c)).transpose()?
            };
            let policy = attempt.as_ref().map_or_else(|| c.policy(), |a| a.policy);
            udp.set_nonblocking(true)?;
            let mut rx = Self {
                session: Session::new(c, udp.clone(), None, conv, policy)?,
                udp,
                pending: vec![],
                batch: Box::new([[0; 1500]; 32]),
            };
            if let Some(a) = &attempt {
                rx.session.send(&a.message(request_id))?;
            } else {
                rx.session.send(request_id.as_bytes())?;
            }
            let mut first = vec![];
            loop {
                ensure!(Instant::now() < end, "timeout");
                if rx.receive_batch(attempt.as_ref().filter(|_| trial.is_none()))? {
                    continue 'retry;
                }
                rx.drain(&mut first, 1);
                if let Some(&status) = first.first() {
                    if let Some(a) = &attempt
                        && trial.is_none()
                    {
                        a.confirmed(c);
                        tune::connected(c, dst);
                    }
                    ensure!(
                        live_req.is_none() || status == 0 || status == FRAMED_LIVE,
                        "incompatible live stream protocol"
                    );
                    if status == FRAMED_LIVE && live_req.is_some() {
                        let active_policy = if c.auto {
                            rx.session.policy.for_receiver()
                        } else {
                            rx.session.policy
                        };
                        policy::negotiation("client-live-policy", active_policy.status());
                    }
                    return Ok((status != 0).then_some(rx));
                }
            }
        }
        // The authenticated source is reachable, so don't start DNS recovery.
        Ok(None)
    }
    fn pump(&mut self) -> Result<()> {
        self.receive_batch(None).map(|_| ())
    }
    // Only inspect control replies until the first application response.
    fn receive_batch(&mut self, attempt: Option<&policy::Attempt>) -> Result<bool> {
        thread::sleep(D::from_millis(self.session.c.collect_ms));
        for _ in 0..8 {
            let mut lens = [0; 32];
            let n = receive(&self.udp, &mut self.batch, &mut lens)?;
            for (b, &len) in self.batch.iter_mut().zip(&lens[..n]) {
                if let Some(p) = open(self.session.c, &mut b[..len]) {
                    if attempt.is_some_and(|a| a.changed(self.session.c, p)) {
                        return Ok(true);
                    }
                    self.session.input(p)
                }
            }
            if n < 32 {
                break;
            }
        }
        self.session.tick()?;
        Ok(false)
    }
    fn drain(&mut self, v: &mut Vec<u8>, limit: usize) {
        if !self.pending.is_empty() {
            let n = (limit - v.len()).min(self.pending.len());
            v.extend_from_slice(&self.pending[..n]);
            self.pending.drain(..n);
        }
        self.session.k.drain_stream(v, limit);
        while v.len() < limit {
            let Ok(n) = self.session.k.peeksize() else {
                break;
            };
            if n > limit - v.len() {
                self.pending.resize(n, 0);
                self.session.k.recv(&mut self.pending).unwrap();
                let take = limit - v.len();
                v.extend(self.pending.drain(..take));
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
        mut send: impl FnMut(&mut Vec<u8>) -> Result<()>,
    ) -> Result<()> {
        let capacity = self.session.c.chunk_size;
        let mut buf = Vec::with_capacity(capacity);
        let mut header = Vec::with_capacity(2);
        let mut remaining = 0;
        let mut beat = Instant::now();
        let mut last = beat;
        let mut pin_refreshed = beat;
        let mut recovered = false;
        let ack_liveness = self.session.c.ack_liveness;
        *lease.0.policy.lock().unwrap() = Some(self.session.policy);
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
                if ack_liveness {
                    lease.0.transport_progress();
                    if domain && last.duration_since(pin_refreshed) >= 60 * SEC {
                        *PIN.lock().unwrap() = Some((last, self.udp.peer_addr()?));
                        pin_refreshed = last;
                    }
                }
                send(&mut buf)?;
                buf.clear();
            }
            if eof {
                self.session.k.flush()?;
                return Ok(());
            }
            if domain && !recovered && last.elapsed() >= 3 * SEC {
                let old = self.udp.peer_addr()?;
                eprintln!(
                    "live recovery: no media for {} ms",
                    last.elapsed().as_millis()
                );
                *self = Self::recover(self.session.c, id, &[old], Some(lease))?;
                header.clear();
                remaining = 0;
                *lease.0.policy.lock().unwrap() = Some(self.session.policy);
                recovered = true;
                last = Instant::now();
                beat = last;
                continue;
            }
            ensure!(last.elapsed() < DEAD);
            if !ack_liveness && beat.elapsed() >= SEC {
                self.session.send(&[1])?;
                beat = Instant::now()
            }
            if self.session.k.peeksize().is_err() {
                if let Err(e) = self.pump() {
                    if !domain || recovered {
                        return Err(e);
                    }
                    eprintln!("live recovery: receive error: {e:#}");
                    let old = self.udp.peer_addr()?;
                    *self = Self::recover(self.session.c, id, &[old], Some(lease))?;
                    header.clear();
                    remaining = 0;
                    *lease.0.policy.lock().unwrap() = Some(self.session.policy);
                    recovered = true;
                    last = Instant::now();
                    beat = last;
                }
            }
        }
        Ok(())
    }
}
#[cfg(target_os = "linux")]
fn receive(udp: &UdpSocket, b: &mut [[u8; 1500]; 32], lens: &mut [usize; 32]) -> io::Result<usize> {
    use std::os::fd::AsRawFd;
    // All pointers below refer to fixed-size arrays alive for the synchronous call.
    let mut iov: [libc::iovec; 32] = std::array::from_fn(|i| libc::iovec {
        iov_base: b[i].as_mut_ptr().cast(),
        iov_len: 1500,
    });
    let mut msgs: [libc::mmsghdr; 32] = unsafe { std::mem::zeroed() };
    for (msg, v) in msgs.iter_mut().zip(&mut iov) {
        msg.msg_hdr.msg_iov = v;
        msg.msg_hdr.msg_iovlen = 1;
    }
    let n = unsafe {
        libc::recvmmsg(
            udp.as_raw_fd(),
            msgs.as_mut_ptr(),
            32,
            libc::MSG_DONTWAIT as _,
            std::ptr::null_mut(),
        )
    };
    if n < 0 {
        let e = io::Error::last_os_error();
        return if e.kind() == io::ErrorKind::WouldBlock {
            Ok(0)
        } else {
            Err(e)
        };
    }
    for i in 0..n as usize {
        lens[i] = msgs[i].msg_len as usize
    }
    Ok(n as usize)
}
#[cfg(not(target_os = "linux"))]
fn receive(udp: &UdpSocket, b: &mut [[u8; 1500]; 32], lens: &mut [usize; 32]) -> io::Result<usize> {
    for i in 0..32 {
        match udp.recv(&mut b[i]) {
            Ok(n) => lens[i] = n,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(i),
            Err(e) => return Err(e),
        }
    }
    Ok(32)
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

pub(super) fn tune_round(
    c: C,
    dst: SocketAddr,
    id: &str,
    policy: Policy,
    bytes: usize,
) -> Result<()> {
    let mut rx = Rx::dial_with_policy(c, id, dst, 1400, Some(policy))?.context("test declined")?;
    let mut block = Vec::with_capacity(64 << 10);
    let end = Instant::now() + tune::round_timeout(bytes);
    let mut left = bytes;
    while left != 0 {
        block.clear();
        let count = left.min(64 << 10);
        rx.read(&mut block, count, end)?;
        left -= count;
    }
    rx.session.send(&[1])?;
    let end = Instant::now() + D::from_millis(350);
    while rx.session.k.wait_snd() != 0 && Instant::now() < end {
        rx.pump()?;
    }
    Ok(())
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
    let mut clock = monitor::ProgramClock::default();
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
        lease.0.delivered(&mut clock, b);
        Ok(())
    };
    let mut player = PlayerBuffer::new(c.prebuffer, &lease, write_chunk);
    let result = if c.cap == 0 {
        rx.stream(&lease, id, |v| player.push(v))
    } else {
        let (tx, q) = ch::bounded::<Vec<u8>>((c.cap << 20) / c.chunk_size);
        let (recycle, free) = ch::bounded(32);
        thread::scope(|scope| {
            let handle = scope.spawn(|| {
                for b in q {
                    lease.0.sub(b.len());
                    if !lease.valid() {
                        break;
                    }
                    player.push(&b)?;
                    let _ = recycle.try_send(b);
                }
                Ok::<_, anyhow::Error>(())
            });
            let res = rx.stream(&lease, id, |b| {
                lease.0.add(b.len());
                let v = std::mem::replace(b, free.try_recv().unwrap_or_default());
                if let Err(e) = tx.send_timeout(v, DEAD) {
                    lease.0.sub(e.into_inner().len());
                    bail!("HTTP closed");
                }
                Ok(())
            });
            drop(tx);
            handle.join().unwrap()?;
            res
        })
    };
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
pub(super) fn image_type(b: &[u8]) -> Option<&'static str> {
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
            if let Ok(rx) = Rx::connect(c, "00000000000000000000000000000000") {
                return reply(
                    s,
                    200,
                    "text/plain; charset=utf-8",
                    format!(
                        "KCP source reachable; FEC {}+{}\n",
                        rx.session.policy.data, rx.session.policy.parity
                    )
                    .as_bytes(),
                    head,
                );
            }
            return reply(s, 502, "text/plain", b"KCP source unavailable\n", head);
        }
        "/playlist.m3u" => {
            refresh(c, || receiver_list(&Rx::pull(c, LIST, M3U)?, c.get("lan")));
            let p = c.cat.read().unwrap().text.clone();
            if p.is_empty() {
                return reply(
                    s,
                    502,
                    "text/plain",
                    b"StreamRelay playlist unavailable\n",
                    head,
                );
            }
            let p = if c.get("lan").is_empty() {
                let local = s.local_addr()?;
                let local = SocketAddr::new(local.ip().to_canonical(), local.port());
                receiver_list(p.as_bytes(), &format!("http://{local}"))?.text
            } else {
                p
            };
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
    if let Ok(b) = fs::read(c.get("playlist"))
        && let Ok(t) = source_list(&b, c.get("source-playlist"), "")
        && let Ok(cat) = receiver_list(t.text.as_bytes(), c.get("lan"))
    {
        *c.cat.write().unwrap() = cat
    }
    let l = http_listener(c.get("listen"))?;
    let legacy = c.get("legacy-http");
    if !legacy.is_empty() && legacy != c.get("listen") {
        match http_listener(legacy) {
            Ok(a) => {
                thread::spawn(move || serve(c, a));
            }
            Err(e) => eprintln!("legacy HTTP: {e}"),
        }
    }
    eprintln!("ready receiver {} Rust", c.get("listen"));
    serve(c, l)
}
