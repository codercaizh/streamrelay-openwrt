use super::*;
const BLOCK: usize = MAX_LIVE_FRAME;
enum LiveInput {
    Data(Vec<u8>),
    End(bool),
}
type Feed = ch::Receiver<Vec<u8>>;
fn pump(s: &mut Session, q: &Feed, delay: D) -> Result<()> {
    if let Ok(p) = q.recv_timeout(delay) {
        s.input(&p)
    }
    for p in q.try_iter().take(128) {
        s.input(&p)
    }
    s.tick()
}
fn until(s: &mut Session, q: &Feed, end: Instant) -> Result<Vec<u8>> {
    let mut b = vec![0; 1500];
    loop {
        if let Ok(n) = s.k.recv(&mut b) {
            b.truncate(n);
            return Ok(b);
        }
        ensure!(Instant::now() < end);
        pump(s, q, D::from_millis(5))?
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
    s.k.wait_snd() >= usize::from(s.policy.snd.min(s.k.rmt_wnd().max(1)))
}
#[derive(Clone, Copy)]
struct Feedback {
    at: Instant,
    acked: u64,
    retransmitted: u64,
    ingress: u64,
    backlog: u64,
}

struct Adaptive {
    previous: Feedback,
    baseline_rtt: u32,
    congested: u8,
}

impl Adaptive {
    fn new() -> Self {
        Self {
            previous: Feedback {
                at: Instant::now(),
                acked: 0,
                retransmitted: 0,
                ingress: 0,
                backlog: 0,
            },
            baseline_rtt: u32::MAX,
            congested: 0,
        }
    }

    fn update(&mut self, session: &mut Session, meter: &Meter) {
        let now = Instant::now();
        let elapsed = now.duration_since(self.previous.at);
        if elapsed < SEC {
            return;
        }
        let link = session.k.transport_stats();
        if link.srtt_ms != 0 {
            self.baseline_rtt = self.baseline_rtt.min(link.srtt_ms);
        }
        let current = Feedback {
            at: now,
            acked: link.acked_bytes,
            retransmitted: link.retx_bytes,
            ingress: meter.ingress.load(Relaxed),
            backlog: meter.queued(),
        };
        let prev = std::mem::replace(&mut self.previous, current);
        let acked = current.acked.saturating_sub(prev.acked);
        let retry = current.retransmitted.saturating_sub(prev.retransmitted);
        let ingress = current.ingress.saturating_sub(prev.ingress);
        let cap = session.wire_ceiling();
        let rate = session.rate();
        let demand = (ingress as f64 * 8.8 / elapsed.as_secs_f64() / 1e6).ceil() as u64;
        let floor = cap.min(demand.max(cap * 4 / 5).max(crate::tune::MIN_UPLINK));

        // Require both retransmissions and RTT inflation before backing off.
        // Loss with stable RTT can require more headroom for retransmissions.
        let inflated = link.srtt_ms > self.baseline_rtt.saturating_add(20);
        let degraded = acked * 100 < ingress * 98 || current.backlog > prev.backlog + 256 * 1024;
        self.congested = if inflated && degraded && retry * 5 > acked {
            self.congested.saturating_add(1)
        } else {
            0
        };
        let next = if self.congested >= 2 {
            rate.saturating_sub(2).max(floor)
        } else if !inflated {
            (rate + 1).max(floor)
        } else {
            rate.max(floor)
        };
        if next.min(cap) != rate {
            session.limit(next.min(cap));
        }
    }
}

pub(super) fn tune_round(mut s: Session, q: Feed, id: &str, bytes: usize) -> Result<tune::Sample> {
    let raw = until(&mut s, &q, Instant::now() + SEC)?;
    ensure!(
        raw.get(..32) == Some(id.as_bytes()),
        "test request mismatch"
    );
    s.disable_pacing_for_probe();
    s.send(&[1])?;
    let start = Instant::now();
    let end = start + tune::round_timeout(bytes);
    let mut next_idle_check = start;
    let mut sent = 0;
    let mut last_progress = start;
    let mut acked = 0;
    let mut worst_gap = D::ZERO;
    let mut done = [0];
    loop {
        let now = Instant::now();
        ensure!(now < end, "test round timed out");
        if now >= next_idle_check {
            ensure!(ACTIVE.lock().unwrap().is_none(), "playback started");
            next_idle_check = now + D::from_millis(100);
        }
        let blocked = sent == bytes || full(&s);
        pump(
            &mut s,
            &q,
            if blocked { D::from_millis(2) } else { D::ZERO },
        )?;
        let stats = s.k.transport_stats();
        if stats.acked_bytes > acked {
            acked = stats.acked_bytes;
            worst_gap = worst_gap.max(last_progress.elapsed());
            last_progress = Instant::now();
        }
        if s.k.recv(&mut done).is_ok() {
            ensure!(done == [1] && sent == bytes);
            let elapsed = start.elapsed().as_secs_f64();
            return Ok(tune::Sample {
                mbps: bytes as f64 * 8e-6 / elapsed,
                worst_gap_ms: worst_gap.max(last_progress.elapsed()).as_millis() as u64,
                rtt_ms: stats.srtt_ms,
                retransmitted: stats.retx_bytes,
                wire_bytes: s.datagrams().sent_bytes,
            });
        }
        if !blocked {
            let count = (bytes - sent).min(4096);
            s.send(&[0; 4096][..count])?;
            sent += count;
        }
    }
}

fn serve(mut s: Session, q: Feed) -> Result<()> {
    let c = s.c;
    let raw = until(&mut s, &q, Instant::now() + 3 * SEC)?;
    ensure!(raw.len() == if c.auto { 56 } else { 32 });
    let id = std::str::from_utf8(&raw[..32])?;
    if id == "00000000000000000000000000000000" {
        s.send(&[2])?;
        let end = Instant::now() + D::from_millis(750);
        while s.k.wait_snd() > 0 && Instant::now() < end {
            pump(&mut s, &q, D::from_millis(10))?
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
                pump(&mut s, &q, D::from_millis(5))?
            }
            s.send(part)?;
            pump(&mut s, &q, D::ZERO)?;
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
    *lease.0.policy.lock().unwrap() = Some(s.policy);
    let Ok(mut reader) = upstream(&url, None) else {
        return s.send(&[0]);
    };
    ensure!(lease.valid());
    s.send(&[FRAMED_LIVE])?;
    let (tx, blocks) = ch::bounded(c.cap * 1024 * 1024 / BLOCK);
    let (recycle, free) = ch::bounded::<Vec<u8>>(64);
    let meter = lease.0.clone();
    thread::spawn(move || {
        loop {
            let mut v = free.try_recv().unwrap_or_else(|_| vec![0; BLOCK]);
            v.resize(BLOCK, 0);
            let mut used = 0;
            let mut finished = None;
            while used < BLOCK {
                match reader.read(&mut v[used..]) {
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
                v.truncate(used);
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
    s.set_wire_ceiling(c.effective_wire());
    let mut rate = (!c.auto_media).then(|| Pace::new(c.media, BLOCK as u64));
    let mut adaptive = c.adaptive.then(Adaptive::new);
    let mut peer_progress = Instant::now();
    let mut media_progress = peer_progress;
    let mut acked = s.k.transport_stats().acked_bytes;
    let mut count = 0u64;
    let mut frame = [0; BLOCK + 2];
    eprintln!("start {id}");
    let reason = loop {
        if !lease.valid() {
            break "replaced";
        }
        let blocked = full(&s);
        pump(
            &mut s,
            &q,
            if blocked { D::from_millis(4) } else { D::ZERO },
        )?;
        if let Some(control) = &mut adaptive {
            control.update(&mut s, &lease.0);
        }
        lease.0.sample(&s);
        let total_acked = s.k.transport_stats().acked_bytes;
        if total_acked != acked {
            acked = total_acked;
            if c.ack_liveness {
                peer_progress = Instant::now();
                lease.0.transport_progress();
            }
        }
        // Drain heartbeats from older receivers to preserve mixed-version
        // compatibility at the source. They are optional in ACK mode.
        let mut hb = [0; 64];
        while let Ok(n) = s.k.recv(&mut hb) {
            ensure!(hb[..n].iter().all(|&b| b == 1));
            if !c.ack_liveness {
                peer_progress = Instant::now();
            }
        }
        if peer_progress.elapsed() >= DEAD {
            break if c.ack_liveness {
                "ack-timeout"
            } else {
                "heartbeat-timeout"
            };
        }
        if media_progress.elapsed() >= DEAD {
            break "media-timeout";
        }
        if full(&s) {
            continue;
        }
        match blocks.recv_timeout(D::from_millis(4)) {
            Ok(LiveInput::Data(v)) => {
                lease.0.sub(v.len());
                for part in v.chunks(if c.batch == 8 { BLOCK } else { BLOCK / 2 }) {
                    if let Some(rate) = &mut rate {
                        rate.wait(part.len());
                    }
                    frame[..2].copy_from_slice(&(part.len() as u16).to_be_bytes());
                    frame[2..2 + part.len()].copy_from_slice(part);
                    s.send(&frame[..2 + part.len()])?;
                    VIDEO.fetch_add(part.len() as _, Relaxed);
                    count += part.len() as u64;
                }
                let _ = recycle.try_send(v);
                media_progress = Instant::now()
            }
            Err(ch::RecvTimeoutError::Timeout) => continue,
            Ok(LiveInput::End(clean)) => {
                s.send(&(if clean { LIVE_EOF } else { LIVE_ERROR }).to_be_bytes())?;
                let deadline = Instant::now() + DEAD;
                while lease.valid() && s.k.wait_snd() > 0 && Instant::now() < deadline {
                    pump(&mut s, &q, D::from_millis(5))?;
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
    let mut b = [0; 1500];
    loop {
        let (n, reply) = reply::receive(&udp, &mut b, pktinfo)?;
        let peer = reply.peer;
        let Some(p) = open(c, &mut b[..n]) else {
            continue;
        };
        if c.auto && tune::respond(c, &udp, reply, p) {
            continue;
        }
        if c.auto && policy::respond(c, &udp, reply, p) {
            continue;
        }
        if c.probing && probe::respond(c, &udp, reply, p) {
            continue;
        }
        let body = payload(p);
        peers.retain(|_, v| !v.2.is_finished());
        if let Some((conv, tx, _)) = peers.get(&reply) {
            if body.is_none_or(|v| kcp::get_conv(v) == *conv) {
                if matches!(tx.try_send(p.to_vec()), Err(ch::TrySendError::Full(_))) {
                    RX_QUEUE_DROPS.fetch_add(1, Relaxed);
                }
                continue;
            }
        }
        let Some(body) = body else { continue };
        if body[4] != 81 || kcp::get_sn(body) != 0 || peers.len() >= 8 {
            continue;
        }
        let conv = kcp::get_conv(body);
        let trial = if c.auto_tune {
            c.tune.lock().unwrap().admit(peer.ip(), body)
        } else {
            None
        };
        let policy = if let Some(p) = &trial {
            p.policy
        } else if c.auto {
            let Some(policy) = policy::admit(c, &udp, reply, body) else {
                continue;
            };
            policy
        } else {
            c.policy()
        };
        let s = Session::new(c, udp.clone(), Some(reply), conv, policy)?;
        let (tx, q) = ch::bounded(256);
        tx.try_send(p.to_vec()).unwrap();
        let h = thread::spawn(move || {
            if let Some(round) = trial {
                let result = tune_round(s, q, &round.id, round.bytes).ok();
                tune::finish(c, &round.id, result);
                return;
            }
            if let Err(err) = serve(s, q) {
                eprintln!("session ended with error: {err:#}");
            }
        });
        peers.insert(reply, (conv, tx, h));
    }
}
