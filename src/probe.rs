//! Authenticated reachability on the relay's existing UDP port, independent of media.
use super::*;
use ring::rand::{SecureRandom, SystemRandom};
const PING: &[u8; 8] = b"SRLY?001";
const ACK: &[u8; 8] = b"SRLY!001";
const PERIOD: D = D::from_secs(60);
const STALE: D = D::from_secs(135);

#[derive(Default)]
pub struct State {
    last: Option<Instant>,
    rtt: Option<u64>,
    failure: Option<&'static str>,
    pub sent: u64,
    received: u64,
    misses: u64,
    changes: u64,
    recent: std::collections::VecDeque<[u8; 16]>,
}
impl State {
    pub fn record(&mut self, token: [u8; 16]) -> bool {
        if self.recent.contains(&token) {
            return false;
        }
        if self.recent.len() >= 64 {
            self.recent.pop_front();
        }
        self.recent.push_back(token);
        self.received(None);
        true
    }
    pub fn received(&mut self, rtt: Option<D>) {
        self.received += 1;
        self.last = Some(Instant::now());
        self.rtt = rtt.map(|t| t.as_millis() as u64);
        self.failure = None;
    }
    pub fn status(&self, source: bool, live: Option<(Option<u64>, u32)>) -> serde_json::Value {
        let (activity, age, rtt, up) = if let Some((age, rtt)) = live {
            let deadline = if source { DEAD } else { 3 * SEC };
            (
                "stream",
                age,
                (rtt != 0).then_some(rtt.into()),
                age.is_some_and(|ms| D::from_millis(ms) < deadline),
            )
        } else {
            let age = self.last.map(|at| at.elapsed());
            (
                "probe",
                age.map(|d| d.as_millis() as u64),
                self.rtt,
                self.failure.is_none() && age.is_some_and(|d| d < STALE),
            )
        };
        let state = if up {
            "connected"
        } else if source {
            "disconnected"
        } else if self.failure.is_some() {
            "failed"
        } else {
            "connecting"
        };
        serde_json::json!({"state":state,"failure":if state == "failed" {self.failure} else {None},"activity":activity,"interval_s":PERIOD.as_secs(),"stale_s":STALE.as_secs(),
            "age_ms":age,"heartbeat_age_ms":self.last.map(|at| at.elapsed().as_millis() as u64),"rtt_ms":rtt.filter(|_|up),"sent":self.sent,"received":self.received,
            "misses":self.misses,"address_changes":self.changes})
    }
}
fn packet(c: C, kind: &[u8; 8], token: &[u8; 16]) -> Result<[u8; 52]> {
    let mut out = [0; 52];
    let mut nonce = [0; 12];
    SystemRandom::new()
        .fill(&mut nonce)
        .map_err(|_| io::Error::other("rng"))?;
    out[..12].copy_from_slice(&nonce);
    out[12..20].copy_from_slice(kind);
    out[20..36].copy_from_slice(token);
    let tag = c
        .tx_key
        .seal_in_place_separate_tag(
            aead::Nonce::assume_unique_for_key(nonce),
            aead::Aad::empty(),
            &mut out[12..36],
        )
        .map_err(|_| io::Error::other("seal"))?;
    out[36..].copy_from_slice(tag.as_ref());
    Ok(out)
}
// Called only after AEAD authentication. Byte 4 cannot be a KCP or FEC command.
pub fn respond(c: C, udp: &UdpSocket, reply: Reply, p: &[u8]) -> bool {
    if p.len() != 24 || !p.starts_with(PING) {
        return false;
    }
    let token = p[8..].try_into().unwrap();
    if !c.probe.lock().unwrap().record(token) {
        return true;
    }
    if let Ok(b) = packet(c, ACK, &token)
        && reply.send(udp, &b).is_ok()
    {
        c.probe.lock().unwrap().sent += 1;
    }
    true
}
fn ping(c: C, udp: &UdpSocket) -> Result<D> {
    if c.auto {
        let start = Instant::now();
        policy::request(c, udp)?;
        return Ok(start.elapsed());
    }
    let mut token = [0; 16];
    SystemRandom::new()
        .fill(&mut token)
        .map_err(|_| io::Error::other("rng"))?;
    let data = packet(c, PING, &token)?;
    let start = Instant::now();
    udp.send(&data)?;
    c.probe.lock().unwrap().sent += 1;
    let mut b = [0; 128];
    loop {
        let remaining = D::from_millis(1500).saturating_sub(start.elapsed());
        ensure!(!remaining.is_zero());
        udp.set_read_timeout(Some(remaining))?;
        let n = udp.recv(&mut b)?;
        if let Some(p) = open(c, &mut b[..n])
            && p.starts_with(ACK)
            && p[8..] == token
        {
            return Ok(start.elapsed());
        }
    }
}
fn attempt(c: C, dst: SocketAddr) -> Result<(UdpSocket, D)> {
    let udp = UdpSocket::bind(c.client_bind(dst))?;
    udp.connect(dst)?;
    let rtt = ping(c, &udp)?;
    Ok((udp, rtt))
}
pub fn run(c: C) {
    let remote = c.get("remote");
    let domain = dns::domain(remote).is_some();
    let mut current: Option<(UdpSocket, SocketAddr)> = None;
    let mut previous = None;
    loop {
        if c.ack_liveness && ACTIVE.lock().unwrap().is_some() {
            thread::sleep(SEC);
            continue;
        }
        let start = Instant::now();
        let mut candidates = Vec::new();
        let mut success = None;
        if let Some((udp, dst)) = current.take() {
            if let Ok(rtt) = ping(c, &udp) {
                success = Some((udp, dst, rtt));
            } else {
                candidates = dns::system(remote);
                candidates.retain(|candidate| *candidate != dst);
                candidates.insert(0, dst);
            }
        } else {
            candidates = dns::system(remote);
            if let Some(&dst) = candidates.first()
                && let Ok((udp, rtt)) = attempt(c, dst)
            {
                success = Some((udp, dst, rtt))
            }
        }
        let mut resolved = !candidates.is_empty();
        if success.is_none() {
            if domain {
                {
                    let mut pin = receiver::PIN.lock().unwrap();
                    if pin
                        .as_ref()
                        .is_some_and(|(_, addr)| Some(addr) == candidates.first())
                    {
                        *pin = None
                    }
                }
                let fresh = dns::fresh(remote);
                resolved |= !fresh.is_empty();
                for &dst in candidates.iter().skip(1).chain(&fresh).take(4) {
                    if candidates.first() == Some(&dst) {
                        continue;
                    }
                    if let Ok((udp, rtt)) = attempt(c, dst) {
                        success = Some((udp, dst, rtt));
                        if fresh.contains(&dst) {
                            dns::RECOVERIES.fetch_add(1, Relaxed);
                        }
                        break;
                    }
                }
            }
        }
        if let Some((udp, dst, rtt)) = success {
            if domain {
                *receiver::PIN.lock().unwrap() = Some((Instant::now(), dst));
            }
            let mut state = c.probe.lock().unwrap();
            if state.failure.is_some() {
                eprintln!("probe restored {remote}");
            }
            state.received(Some(rtt));
            if previous.is_some_and(|old| old != dst) {
                state.changes += 1;
            }
            previous = Some(dst);
            drop(state);
            if c.auto {
                tune::connected(c, dst);
            }
            current = Some((udp, dst));
        } else {
            let reason = if domain && !resolved {
                "dns"
            } else {
                "no-reply"
            };
            let mut state = c.probe.lock().unwrap();
            if state.failure != Some(reason) {
                eprintln!("probe failed {remote} reason={reason}");
            }
            state.failure = Some(reason);
            state.misses += 1;
        }
        thread::sleep(
            PERIOD
                .saturating_sub(start.elapsed())
                .max(D::from_millis(500)),
        );
    }
}
#[test]
fn states() {
    let mut s = State::default();
    assert_eq!(s.status(true, None)["state"], "disconnected");
    assert_eq!(s.status(false, None)["state"], "connecting");
    s.received(Some(D::from_millis(32)));
    assert_eq!(s.status(false, None)["rtt_ms"], 32);
    assert_eq!(s.status(true, None)["state"], "connected");
    s.failure = Some("no-reply");
    assert_eq!(s.status(false, None)["state"], "failed");
    assert_eq!(s.status(false, None)["failure"], "no-reply");
    assert_eq!(s.status(false, Some((Some(12), 39)))["state"], "connected");
    s.received(None);
    assert!(s.status(false, None)["failure"].is_null());
    s.last = Some(Instant::now() - 2 * PERIOD);
    assert_eq!(s.status(true, None)["state"], "connected");
    s.last = Some(Instant::now() - STALE);
    assert_eq!(s.status(true, None)["state"], "disconnected");
    let live = Some((Some(12), 39));
    assert_eq!(s.status(false, live)["state"], "connected");
    assert_eq!(s.status(true, live)["rtt_ms"], 39);
    assert_eq!(s.status(true, live)["activity"], "stream");
    assert_eq!(
        s.status(false, Some((Some(3000), 39)))["state"],
        "connecting"
    );
}
