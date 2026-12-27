use super::*;
const BLOCK: usize = MAX_LIVE_FRAME;
enum LiveInput {
    Data(Vec<u8>),
    End(bool),
}
struct Feed {
    rx: ch::Receiver<Vec<u8>>,
    recycle: ch::Sender<Vec<u8>>,
}
impl Feed {
    fn input(&self, s: &mut Session, mut p: Vec<u8>) {
        s.input(&p);
        p.clear();
        let _ = self.recycle.try_send(p);
    }
}
fn pump(s: &mut Session, q: &Feed, delay: D) -> Result<bool> {
    // Only block while waiting for a request, ACK progress or a free window.
    if !delay.is_zero()
        && let Ok(p) = q.rx.recv_timeout(delay)
    {
        q.input(s, p);
    }
    for _ in 0..128 {
        match q.rx.try_recv() {
            Ok(p) => q.input(s, p),
            Err(ch::TryRecvError::Empty) => break,
            Err(ch::TryRecvError::Disconnected) => return Ok(false),
        }
    }
    s.tick()?;
    Ok(true)
}
fn until(s: &mut Session, q: &Feed, end: Instant) -> Result<Vec<u8>> {
    let mut b = vec![0; 1500];
    loop {
        if let Ok(n) = s.k.recv(&mut b) {
            b.truncate(n);
            return Ok(b);
        }
        ensure!(Instant::now() < end);
        ensure!(pump(s, q, D::from_millis(5))?, "session closed");
    }
}
fn reload(c: C) {
    refresh(c, || {
        let url = c.get("source-playlist");
        source_list(&asset(url, M3U, 5)?, url, c.get("epg-url"))
    })
}
fn metadata(c: C, id: &str) -> Result<Vec<u8>> {
    if id == LIST {
        reload(c);
        return Ok(c.cat.read().unwrap().text.as_bytes().to_vec());
    }
    let url = c
        .cat
        .read()
        .unwrap()
        .assets
        .get(id)
        .context("asset")?
        .clone();
    if id == GUIDE {
        asset(&url, XML, 6)
    } else {
        asset(&url, LOGO, 4)
    }
}
fn full(s: &Session) -> bool {
    let stats = s.k.transport_stats();
    stats.waiting >= stats.window.max(1)
}
fn serve(mut s: Session, q: Feed) -> Result<()> {
    let c = s.c;
    let raw = until(&mut s, &q, Instant::now() + 3 * SEC)?;
    ensure!(raw.len() == 32);
    let id = std::str::from_utf8(&raw[..32])?;
    if id == "00000000000000000000000000000000" {
        s.send(&[2])?;
        let end = Instant::now() + D::from_millis(750);
        while s.k.wait_snd() > 0 && Instant::now() < end {
            if !pump(&mut s, &q, D::from_millis(10))? {
                break;
            }
        }
        return Ok(());
    }
    if id == LIST || id == GUIDE || logo(id) {
        let Ok(b) = metadata(c, id).and_then(|b| {
            ensure!(!b.is_empty());
            Ok(b)
        }) else {
            return s.send(&[0]);
        };
        let end = Instant::now() + 12 * SEC;
        let mut h = [3; 5];
        h[1..].copy_from_slice(&(b.len() as u32).to_be_bytes());
        s.send(&h)?;
        for part in b.chunks(16384) {
            while full(&s) {
                ensure!(Instant::now() < end);
                if !pump(&mut s, &q, D::from_millis(5))? {
                    return Ok(());
                }
            }
            s.send(part)?;
            if !pump(&mut s, &q, D::ZERO)? {
                return Ok(());
            }
        }
        let _ = until(&mut s, &q, end);
        return Ok(());
    }
    let Some(id) = live_catalog_id(id) else {
        return s.send(&[0]);
    };
    let id = id.as_str();
    let (url, channel) = {
        let catalog = c.cat.read().unwrap();
        let Some(url) = catalog.ids.get(id).cloned() else {
            return s.send(&[0]);
        };
        (url, catalog.names.get(id).cloned())
    };
    let lease = Lease::take(channel);
    let Ok(mut reader) = upstream(&url, None) else {
        return s.send(&[0]);
    };
    ensure!(lease.valid());
    s.start_live();
    s.send(&[FRAMED_LIVE])?;
    let (tx, blocks) = ch::bounded(c.cap * 1024 * 1024 / BLOCK);
    let (recycle, free) = ch::bounded::<Vec<u8>>(64);
    let meter = lease.0.clone();
    thread::spawn(move || {
        loop {
            let mut v = free
                .try_recv()
                .unwrap_or_else(|_| Vec::with_capacity(BLOCK + 2));
            // Reserve the frame length before reading to avoid copying media into a second buffer.
            v.resize(BLOCK + 2, 0);
            let mut used = 0;
            let mut finished = None;
            while used < BLOCK {
                match reader.read(&mut v[2 + used..]) {
                    Ok(0) => {
                        finished = Some(true);
                        break;
                    }
                    Ok(n) => used += n,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(_) => {
                        finished = Some(false);
                        break;
                    }
                }
            }
            if used != 0 {
                v.truncate(used + 2);
                meter.ingress.fetch_add(used as u64, Relaxed);
                meter.add(used);
                if tx.send(LiveInput::Data(v)).is_err() {
                    break;
                }
            }
            if let Some(clean) = finished {
                let _ = tx.send(LiveInput::End(clean));
                break;
            }
        }
    });
    let disabled = ch::never();
    let mut peer_progress = Instant::now();
    let mut media_progress = peer_progress;
    let mut acked = s.k.acked_bytes();
    let mut count = 0u64;
    eprintln!("start {id}");
    let reason = loop {
        if !lease.valid() {
            break "replaced";
        }
        if !pump(&mut s, &q, D::ZERO)? {
            break "session-closed";
        }
        lease.0.sample(&s);
        let total_acked = s.k.acked_bytes();
        if total_acked != acked {
            acked = total_acked;
            peer_progress = Instant::now();
            lease.0.transport_progress();
        }
        if peer_progress.elapsed() >= DEAD {
            break "ack-timeout";
        }
        if media_progress.elapsed() >= DEAD {
            break "media-timeout";
        }
        let media = if full(&s) { &disabled } else { &blocks };
        let next = ch::select! {
            recv(q.rx) -> packet => {
                let Ok(p) = packet else { break "session-closed" };
                q.input(&mut s,p);
                continue;
            }
            recv(media) -> block => block,
            default(s.wait_time()) => continue,
        };
        match next {
            Ok(LiveInput::Data(mut v)) => {
                let len = v.len() - 2;
                lease.0.sub(len);
                v[..2].copy_from_slice(&(len as u16).to_be_bytes());
                s.send(&v)?;
                VIDEO.fetch_add(len as _, Relaxed);
                count += len as u64;
                let _ = recycle.try_send(v);
                media_progress = Instant::now()
            }
            Ok(LiveInput::End(clean)) => {
                s.send(&(if clean { LIVE_EOF } else { LIVE_ERROR }).to_be_bytes())?;
                let deadline = Instant::now() + DEAD;
                while lease.valid() && s.k.wait_snd() > 0 && Instant::now() < deadline {
                    if !pump(&mut s, &q, D::from_millis(5))? {
                        break;
                    }
                }
                break if clean {
                    "upstream-ended"
                } else {
                    "upstream-read-error"
                };
            }
            Err(_) => break "upstream-reader-ended",
        }
    };
    eprintln!("end {id} bytes={count} reason={reason}");
    Ok(())
}
pub fn run(c: C) -> Result<()> {
    let addr: SocketAddr = c.get("listen").parse()?;
    let dual_stack = addr.is_ipv6() && addr.ip().is_unspecified();
    let udp = bind(c, addr)?;
    let ipv4 = if dual_stack {
        Some(bind(
            c,
            (Ipv4Addr::UNSPECIFIED, udp.local_addr()?.port()).into(),
        )?)
    } else {
        None
    };
    reload(c);
    eprintln!("ready source {addr} Rust");
    if let Some(ipv4) = ipv4 {
        thread::spawn(move || {
            if let Err(e) = receive(c, ipv4) {
                eprintln!("IPv4 listener ended: {e}");
                std::process::exit(1)
            }
        });
    }
    receive(c, udp)
}

fn bind(c: C, addr: SocketAddr) -> Result<UdpSocket> {
    let socket = socket2::Socket::new(
        socket2::Domain::for_address(addr),
        socket2::Type::DGRAM,
        None,
    )?;
    if addr.is_ipv6() {
        socket.set_only_v6(true)?;
    }
    socket.bind(&addr.into())?;
    let udp = UdpSocket::from(socket);
    mark_socket(c, &udp).context("set DSCP")?;
    let sock = SockRef::from(&udp);
    sock.set_recv_buffer_size(4 << 20).ok();
    sock.set_send_buffer_size(2 << 20).ok();
    Ok(udp)
}

fn receive(c: C, udp: UdpSocket) -> Result<()> {
    let pktinfo = reply::enable(&udp, udp.local_addr()?).context("enable IPv6 packet info")?;
    let udp = Arc::new(udp);
    let mut peers: HashMap<Reply, (u32, ch::Sender<Vec<u8>>, thread::JoinHandle<()>)> =
        HashMap::new();
    let (recycle, free) = ch::bounded::<Vec<u8>>(64);
    // Ignore delayed request retransmissions for recently closed sessions.
    let mut closed = std::collections::VecDeque::with_capacity(64);
    let mut b = [0; 1500];
    loop {
        let (n, reply) = reply::receive(&udp, &mut b, pktinfo)?;
        let Some(p) = open(c, &mut b[..n]) else {
            continue;
        };
        if probe::respond(c, &udp, reply, p) {
            continue;
        }
        if let Some(conv) = close_conv(p) {
            if peers.get(&reply).is_some_and(|peer| peer.0 == conv) {
                // Dropping the sole sender wakes select even with a full window.
                peers.remove(&reply);
                if closed.len() == 64 {
                    closed.pop_front();
                }
                closed.push_back((reply, conv, Instant::now()));
            }
            continue;
        }
        let Some(conv) = kcp::conversation(p) else {
            continue;
        };
        peers.retain(|_, v| !v.2.is_finished());
        if let Some((active, tx, _)) = peers.get(&reply) {
            if conv == *active {
                let mut packet = free.try_recv().unwrap_or_default();
                packet.extend_from_slice(p);
                if matches!(tx.try_send(packet), Err(ch::TrySendError::Full(_))) {
                    RX_QUEUE_DROPS.fetch_add(1, Relaxed);
                }
                continue;
            }
        }
        if peers.len() >= 8
            || closed
                .iter()
                .any(|&(addr, id, when)| id == conv && addr == reply && when.elapsed() < DEAD)
        {
            continue;
        }
        // Admit only an in-order 32-byte request decoded by upstream KCP.
        let mut s = Session::new(c, udp.clone(), Some(reply), conv)?;
        s.input(p);
        if s.k.peeksize() != Ok(32) {
            continue;
        }
        let (tx, rx) = ch::bounded(256);
        let q = Feed {
            rx,
            recycle: recycle.clone(),
        };
        let h = thread::spawn(move || {
            if let Err(err) = serve(s, q) {
                eprintln!("session ended with error: {err:#}");
            }
        });
        peers.insert(reply, (conv, tx, h));
    }
}
