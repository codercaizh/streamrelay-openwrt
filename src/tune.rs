//! Bounded startup-only measurements on separate authenticated KCP sessions.
use super::*;
use ring::rand::{SecureRandom, SystemRandom};
use serde_json::{Value, json};

const QUERY: &[u8; 8] = b"SRLY?T02";
const OFFER: &[u8; 8] = b"SRLY!T02";
const DONE: &[u8; 8] = b"SRLY.T02";
const PASSES: usize = 2;
const MAX_CANDIDATES: usize = 5;
const UPLOAD_MARGIN_PERCENT: u64 = 20;
const MB: usize = 1_000_000;
const SPEED_PILOT: usize = 10 * MB;
const SPEED_MID: usize = 50 * MB;
const SPEED_HIGH: usize = 100 * MB;
const ROUND_PAUSE: D = D::from_secs(1);
const TUNE_TIMEOUT: D = D::from_secs(220);
const OFFER_TIMEOUT: D = D::from_secs(6);
pub(super) const ROUND_BYTES: usize = 8 << 20;
pub(super) fn round_timeout(bytes: usize) -> D {
    D::from_secs(if bytes <= ROUND_BYTES {
        12
    } else if bytes <= SPEED_PILOT {
        30
    } else {
        60
    })
}

fn follow_up_bytes(mbps: f64) -> Option<usize> {
    if mbps >= 100. {
        Some(SPEED_HIGH)
    } else if mbps >= 50. {
        Some(SPEED_MID)
    } else {
        None
    }
}
pub(super) const MIN_UPLINK: u64 = 1;
pub(super) const MAX_UPLINK: u64 = u16::MAX as u64;

pub struct Sample {
    pub mbps: f64,
    pub worst_gap_ms: u64,
    pub rtt_ms: u32,
    pub retransmitted: u64,
    pub wire_bytes: u64,
}

struct Candidate {
    policy: Policy,
    samples: Vec<Sample>,
}

#[derive(Clone)]
pub struct Round {
    pub id: String,
    pub policy: Policy,
    pub bytes: usize,
}

struct Offer {
    round: Round,
    expires: Instant,
    claimed: bool,
}

#[derive(Clone, Copy, PartialEq)]
pub struct Profile {
    pub policy: Policy,
    pub wire: Option<u64>,
}

struct Run {
    peer: IpAddr,
    candidates: Vec<Candidate>,
    speed_policy: Option<Policy>,
    speed_samples: Vec<Option<Sample>>,
    index: usize,
    offer: Option<Offer>,
    deadline: Instant,
}

pub struct State {
    selected: Policy,
    latest: Option<Profile>,
    peer: Option<(IpAddr, Instant)>,
    run: Option<Run>,
    result: Option<Value>,
    retune_pending: bool,
}

pub(super) fn random<const N: usize>() -> Result<[u8; N]> {
    let mut out = [0; N];
    SystemRandom::new()
        .fill(&mut out)
        .map_err(|_| io::Error::other("random token"))?;
    Ok(out)
}

pub fn cached_profile(path: &str) -> Option<Profile> {
    let bytes = fs::read(path).ok()?;
    if !matches!(bytes.len(), 20..=22) {
        return None;
    }
    let policy = Policy::decode(&bytes[..20]).ok()?;
    let wire = match &bytes[20..] {
        [one] => Some(u64::from(*one)),
        [high, low] => Some(u64::from(u16::from_be_bytes([*high, *low]))),
        _ => None,
    }
    .filter(|value| (MIN_UPLINK..=MAX_UPLINK).contains(value));
    Some(Profile { policy, wire })
}

enum OfferReply {
    Done,
    Kcp(Round),
}

fn candidates(base: Policy) -> Vec<Candidate> {
    let default = Policy::baseline();
    let mut profiles = Vec::new();
    for policy in [
        base,
        default,
        Policy {
            snd: 1536,
            rcv: 1536,
            interval: 10,
            min_rto: 90,
            ..default
        },
        Policy {
            mtu: 1320,
            interval: 12,
            min_rto: 100,
            resend: 4,
            ..default
        },
        Policy {
            data: 12,
            parity: 2,
            min_rto: 90,
            ..default
        },
        Policy {
            nc: false,
            interval: 10,
            min_rto: 90,
            ..default
        },
    ] {
        if !profiles.iter().any(|x: &Candidate| x.policy == policy) {
            profiles.push(Candidate {
                policy,
                samples: Vec::new(),
            });
        }
        if profiles.len() == MAX_CANDIDATES {
            break;
        }
    }
    profiles
}

impl Candidate {
    fn throughput(&self) -> f64 {
        self.samples
            .iter()
            .map(|s| s.mbps)
            .fold(f64::INFINITY, f64::min)
    }
    fn gap(&self) -> u64 {
        self.samples
            .iter()
            .map(|s| s.worst_gap_ms)
            .max()
            .unwrap_or(u64::MAX)
    }
    fn wire(&self) -> u64 {
        self.samples.iter().map(|s| s.wire_bytes).sum()
    }
    fn metrics(&self) -> Value {
        json!({"mbps":(self.throughput()*10.).round()/10., "worst_gap_ms":self.gap(),
            "rtt_ms":self.samples.iter().map(|s| s.rtt_ms).max().unwrap_or(0),
            "retrans_bytes":self.samples.iter().map(|s| s.retransmitted).sum::<u64>(),
            "wire_bytes":self.wire()})
    }
}

impl Run {
    fn policy_rounds(&self) -> usize {
        self.candidates.len() * PASSES
    }

    fn total(&self) -> usize {
        self.policy_rounds()
            + if let Some(pilot) = self.speed_samples.first() {
                if pilot
                    .as_ref()
                    .and_then(|s| follow_up_bytes(s.mbps))
                    .is_some()
                {
                    2
                } else {
                    1
                }
            } else {
                2
            }
    }

    fn stage(&self) -> &'static str {
        if self.index < self.policy_rounds() {
            "policy"
        } else {
            "speed"
        }
    }

    fn done(&self) -> bool {
        self.index >= self.total()
            || (self.index >= self.policy_rounds() && self.speed_policy.is_none())
    }

    fn index_of(&self) -> usize {
        let count = self.candidates.len();
        let i = self.index % count;
        if self.index < count { i } else { count - 1 - i }
    }

    fn round_policy(&self) -> Policy {
        self.speed_policy
            .unwrap_or_else(|| self.candidates[self.index_of()].policy)
    }

    fn round_bytes(&self) -> usize {
        if self.index < self.policy_rounds() {
            ROUND_BYTES
        } else if let Some(Some(pilot)) = self.speed_samples.first() {
            follow_up_bytes(pilot.mbps).expect("no follow-up for low-speed pilot")
        } else {
            SPEED_PILOT
        }
    }

    fn complete(&mut self, result: Option<Sample>) {
        let result = result.filter(|s| s.mbps.is_finite() && s.mbps > 0.);
        if let Some(sample) = &result {
            eprintln!(
                "tune KCP 第 {} / {} 轮完成 · 交付 {:.1} Mbps · RTT {} ms · 最大 ACK 间隔 {} ms",
                self.index + 1,
                self.total(),
                sample.mbps,
                sample.rtt_ms,
                sample.worst_gap_ms
            );
        } else {
            eprintln!("tune KCP 第 {} / {} 轮未完成", self.index + 1, self.total());
        }
        if self.index < self.policy_rounds() {
            let i = self.index_of();
            if let Some(sample) = result {
                self.candidates[i].samples.push(sample);
            }
        } else {
            self.speed_samples.push(result);
        }
        self.offer = None;
        self.index += 1;
        if self.index == self.policy_rounds() {
            self.speed_policy = self.best().map(|b| b.policy);
            if let Some(p) = self.speed_policy {
                policy::negotiation("server-auto-speed-start", json!({"policy":p.status()}));
            }
        }
    }

    fn speed_result(&self) -> Option<(usize, f64)> {
        if self.speed_samples.is_empty() || !self.done() {
            return None;
        }
        let pilot = self.speed_samples[0].as_ref()?;
        match follow_up_bytes(pilot.mbps) {
            Some(bytes) => Some((bytes, self.speed_samples.get(1)?.as_ref()?.mbps)),
            None => Some((SPEED_PILOT, pilot.mbps)),
        }
    }

    fn best(&self) -> Option<&Candidate> {
        let base = &self.candidates[0];
        let base_ok = base.samples.len() == PASSES;
        let minimum = self
            .candidates
            .iter()
            .filter(|x| x.samples.len() == PASSES)
            .map(Candidate::throughput)
            .reduce(f64::max)?
            * 0.93;
        let best = self
            .candidates
            .iter()
            .filter(|x| x.samples.len() == PASSES && x.throughput() >= minimum)
            .min_by_key(|x| (x.gap() / 10, x.wire() / 65536, x.gap()))?;
        if base_ok
            && base.throughput() >= minimum
            && base.gap() <= best.gap().saturating_add(15)
            && base.wire() <= best.wire().saturating_mul(105) / 100
        {
            return Some(base);
        }
        Some(best)
    }
}

fn upload_limit(delivery: f64) -> u64 {
    ((delivery * (100 + UPLOAD_MARGIN_PERCENT) as f64 / 100.).floor() as u64)
        .clamp(MIN_UPLINK, MAX_UPLINK)
}

impl State {
    pub fn new(latest: Option<Profile>) -> Self {
        Self {
            selected: latest.map(|p| p.policy).unwrap_or_else(Policy::baseline),
            latest,
            peer: None,
            run: None,
            result: None,
            retune_pending: false,
        }
    }
    pub fn queue_retune(&mut self) {
        self.retune_pending = true;
    }
    fn start_requested_if_idle(&mut self, streaming: bool) -> bool {
        if !self.retune_pending || self.run.is_some() {
            return true;
        }
        if streaming {
            return false;
        }
        self.retune_pending = false;
        self.result = None;
        true
    }
    pub fn selected(&self) -> Policy {
        self.selected
    }
    pub fn observe(&mut self, peer: SocketAddr) {
        self.peer = Some((peer.ip(), Instant::now()));
    }
    pub fn latest(&self) -> Option<Policy> {
        self.latest.map(|p| p.policy)
    }
    pub fn wire(&self) -> Option<u64> {
        self.latest.and_then(|p| p.wire)
    }
    pub fn status(&mut self, enabled: bool) -> Value {
        self.expire();
        let mut status = if !enabled {
            json!({"state":"off"})
        } else if self.retune_pending && self.run.is_none() {
            json!({"state":"queued"})
        } else if let Some(result) = &self.result {
            result.clone()
        } else if let Some(run) = &self.run {
            json!({"state":"testing","completed":run.index,"total":run.total(),"stage":run.stage(),
                "speed_initial_mbps":run.speed_samples.first().and_then(|s| s.as_ref()).map(|s| s.mbps)})
        } else {
            json!({"state":"waiting"})
        };
        status["retune_supported"] = json!(enabled);
        status["retune_pending"] = json!(self.retune_pending);
        status["latest"] = json!(self.latest().map(Policy::status));
        if let Some(wire) = self.wire() {
            status["latest"]["wire_mbps"] = json!(wire);
        }
        status
    }
    fn expire(&mut self) {
        if self
            .run
            .as_ref()
            .is_some_and(|r| Instant::now() >= r.deadline)
        {
            let run = self.run.take().unwrap();
            eprintln!("tune 协商超时，继续使用原参数");
            policy::negotiation("server-auto-fallback", json!({"reason":"timeout"}));
            self.result =
                Some(json!({"state":"fallback","completed":run.index,"total":run.total()}));
        }
    }
    fn conclude(&mut self) -> Option<Profile> {
        if self.run.as_ref().is_none_or(|r| !r.done()) {
            return None;
        }
        let run = self.run.take().unwrap();
        let result = run.speed_result();
        let measured_wire = result.map(|(_, mbps)| upload_limit(mbps));
        let best = run.best();
        let state = if measured_wire.is_some() {
            "ready"
        } else {
            "fallback"
        };
        self.result = Some(
            json!({"state":state,"completed":run.index,"total":run.total(),
            "delivery_mbps":result.map(|(_,mbps)|(mbps*10.).round()/10.),
            "speed_bytes":result.map(|(bytes,_)|bytes),
            "speed_initial_mbps":run.speed_samples.first().and_then(|s|s.as_ref()).map(|s|(s.mbps*10.).round()/10.),
            "sample":best.map(Candidate::metrics),"wire_tested":measured_wire.is_some(),
            "policy_tested":best.is_some(),
            "speed_completed":run.speed_samples.iter().flatten().count(),
            "speed_rounds":run.total()-run.policy_rounds()}),
        );
        let (Some(selected), Some(wire), Some((bytes, delivery))) =
            (run.speed_policy, measured_wire, result)
        else {
            eprintln!("tune 协商未取得有效结果，继续使用原参数");
            policy::negotiation("server-auto-fallback", json!({"reason":"insufficient"}));
            return None;
        };
        self.selected = selected;
        self.latest = Some(Profile {
            policy: selected,
            wire: Some(wire),
        });
        eprintln!(
            "tune KCP 采用 {} MB 测速结果 {:.1} Mbps · 加 {}% · 最大上行速度 {} Mbps",
            bytes / MB,
            delivery,
            UPLOAD_MARGIN_PERCENT,
            wire
        );
        {
            let p = self.selected;
            eprintln!(
                "tune KCP 协商完成 · MTU {} · 窗口 {}/{} · RTO {} ms · FEC {}+{}",
                p.mtu, p.snd, p.rcv, p.min_rto, p.data, p.parity
            );
        }
        policy::negotiation(
            "server-auto-complete",
            json!({
                "policy":self.selected.status(),"wire_mbps":self.wire(),
                "policy_selected_by_test":best.is_some(),"wire_measured":measured_wire.is_some(),
                "delivery_mbps":(delivery*10.).round()/10.,
                "speed_bytes":bytes,"upload_margin_pct":UPLOAD_MARGIN_PERCENT
            }),
        );
        self.latest
    }
    fn offer(&mut self, peer: SocketAddr) -> Result<(OfferReply, Option<Profile>)> {
        self.expire();
        if self.run.is_none()
            && !self
                .peer
                .is_some_and(|(addr, at)| addr == peer.ip() && at.elapsed() < 90 * SEC)
        {
            return Ok((OfferReply::Done, None));
        }
        let manual = self.retune_pending && self.run.is_none();
        let streaming = ACTIVE.lock().unwrap().is_some();
        if streaming || !self.start_requested_if_idle(streaming) || self.result.is_some() {
            return Ok((OfferReply::Done, None));
        }
        if self.run.is_none() {
            policy::negotiation("server-auto-start", json!({"manual":manual}));
        }
        let run = self.run.get_or_insert_with(|| Run {
            peer: peer.ip(),
            candidates: candidates(self.selected),
            speed_policy: None,
            speed_samples: Vec::new(),
            index: 0,
            offer: None,
            deadline: Instant::now() + TUNE_TIMEOUT,
        });
        if run.peer != peer.ip() {
            return Ok((OfferReply::Done, None));
        }
        if run
            .offer
            .as_ref()
            .is_some_and(|x| Instant::now() >= x.expires)
        {
            run.complete(None);
        }
        if run.done() {
            return Ok((OfferReply::Done, self.conclude()));
        }
        if let Some(offer) = &run.offer {
            return Ok((OfferReply::Kcp(offer.round.clone()), None));
        }
        let id = random::<16>()?.iter().map(|i| format!("{i:02x}")).collect();
        let round = Round {
            id,
            policy: run.round_policy(),
            bytes: run.round_bytes(),
        };
        let p = round.policy;
        if run.stage() == "speed" {
            eprintln!("tune KCP 开始 {} MB 上行测速", round.bytes / MB);
        }
        eprintln!(
            "tune KCP 第 {} / {} 轮开始 · MTU {} · 窗口 {}/{} · RTO {} ms · FEC {}+{}",
            run.index + 1,
            run.total(),
            p.mtu,
            p.snd,
            p.rcv,
            p.min_rto,
            p.data,
            p.parity
        );
        run.offer = Some(Offer {
            round: round.clone(),
            expires: Instant::now() + OFFER_TIMEOUT,
            claimed: false,
        });
        Ok((OfferReply::Kcp(round), None))
    }
    pub fn admit(&mut self, peer: IpAddr, body: &[u8]) -> Option<Round> {
        let run = self.run.as_mut()?;
        let offer = run.offer.as_mut()?;
        let round = &offer.round;
        if offer.claimed
            || Instant::now() >= offer.expires
            || peer != run.peer
            || body.len() != 80
            || body.get(24..56)? != round.id.as_bytes()
            || body.get(72..80)? != round.policy.version()
        {
            return None;
        }
        offer.claimed = true;
        offer.expires = Instant::now() + round_timeout(round.bytes) + 2 * SEC;
        Some(round.clone())
    }
}

fn persist(c: C, chosen: Profile) {
    let path = c.get("tune-cache");
    if path.is_empty() || cached_profile(path) == Some(chosen) {
        return;
    }
    let next = format!("{path}.new");
    let mut bytes = chosen.policy.encode().to_vec();
    if let Some(wire) = chosen.wire {
        bytes.extend_from_slice(&(wire as u16).to_be_bytes());
    }
    if fs::write(&next, bytes).is_ok() {
        let _ = fs::rename(next, path);
    }
}

pub fn finish(c: C, id: &str, sample: Option<Sample>) {
    let chosen = {
        let mut state = c.tune.lock().unwrap();
        let Some(run) = state.run.as_mut() else {
            return;
        };
        if !run
            .offer
            .as_ref()
            .is_some_and(|o| o.round.id == id && o.claimed)
        {
            return;
        }
        run.complete(sample);
        state.conclude()
    };
    if let Some(policy) = chosen {
        persist(c, policy);
    }
}

pub fn respond(c: C, udp: &UdpSocket, path: Reply, p: &[u8]) -> bool {
    if p.len() != 24 || !p.starts_with(QUERY) {
        return false;
    }
    let (round, chosen) = if c.auto_tune {
        match c.tune.lock().unwrap().offer(path.peer) {
            Ok(value) => value,
            Err(_) => return true,
        }
    } else {
        (OfferReply::Done, None)
    };
    if let Some(profile) = chosen {
        persist(c, profile);
    }
    let mut reply = Vec::new();
    let kind = match &round {
        OfferReply::Done => DONE,
        OfferReply::Kcp(_) => OFFER,
    };
    reply.extend_from_slice(kind);
    reply.extend_from_slice(&p[8..]);
    match round {
        OfferReply::Kcp(round) => {
            reply.extend_from_slice(round.id.as_bytes());
            reply.extend_from_slice(&round.policy.encode());
            reply.extend_from_slice(&(round.bytes as u32).to_be_bytes());
        }
        OfferReply::Done => (),
    }
    if let Ok(packet) = policy::seal(c, reply) {
        let _ = path.send(udp, &packet);
    }
    true
}

enum ClientOffer {
    Done,
    Kcp(String, Policy, usize),
}

fn ask(c: C, udp: &UdpSocket) -> Result<ClientOffer> {
    let nonce = random::<16>()?;
    let mut query = QUERY.to_vec();
    query.extend_from_slice(&nonce);
    let packet = policy::seal(c, query)?;
    let deadline = Instant::now() + D::from_millis(800);
    udp.send(&packet)?;
    let mut buf = [0; 1500];
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        ensure!(!left.is_zero());
        udp.set_read_timeout(Some(left))?;
        let length = udp.recv(&mut buf)?;
        let Some(p) = open(c, &mut buf[..length]) else {
            continue;
        };
        if p.get(8..24) != Some(&nonce) {
            continue;
        }
        if p.len() == 24 && p.starts_with(DONE) {
            return Ok(ClientOffer::Done);
        }
        if p.len() == 80 && p.starts_with(OFFER) {
            let id = std::str::from_utf8(&p[24..56])?;
            ensure!(id.bytes().all(|x| x.is_ascii_hexdigit()));
            let policy = Policy::decode(&p[56..76])?;
            let bytes = u32::from_be_bytes(p[76..80].try_into().unwrap()) as usize;
            ensure!(matches!(
                bytes,
                ROUND_BYTES | SPEED_PILOT | SPEED_MID | SPEED_HIGH
            ));
            return Ok(ClientOffer::Kcp(id.to_owned(), policy, bytes));
        }
    }
}

#[derive(Default)]
pub struct ClientState {
    running: bool,
    last: Option<Instant>,
}

pub fn connected(c: C, remote: SocketAddr) {
    {
        let mut state = c.tune_client.lock().unwrap();
        if state.running || state.last.is_some_and(|at| at.elapsed() < SEC) {
            return;
        }
        state.last = Some(Instant::now());
        state.running = true;
    }
    thread::spawn(move || {
        if let Ok(udp) = UdpSocket::bind(c.client_bind(remote))
            && udp.connect(remote).is_ok()
            && client(c, &udp, remote)
        {
            let _ = policy::request(c, &udp);
        }
        c.tune_client.lock().unwrap().running = false;
    });
}

fn client(c: C, udp: &UdpSocket, remote: SocketAddr) -> bool {
    let deadline = Instant::now() + TUNE_TIMEOUT;
    let mut last = None;
    let mut misses = 0;
    while Instant::now() < deadline {
        match ask(c, udp) {
            Ok(ClientOffer::Kcp(id, policy, bytes)) if last.as_deref() != Some(id.as_str()) => {
                if last.is_none() {
                    policy::negotiation("client-auto-start", json!(null));
                }
                let ok = receiver::tune_round(c, remote, &id, policy, bytes).is_ok();
                policy::negotiation(
                    "client-auto-kcp",
                    json!({"policy":policy.for_receiver().status(),"bytes":bytes,"ok":ok}),
                );
                last = Some(id);
                misses = 0;
                thread::sleep(ROUND_PAUSE);
            }
            Ok(ClientOffer::Kcp(..)) => thread::sleep(D::from_millis(240)),
            Ok(ClientOffer::Done) => {
                let started = last.is_some();
                if started {
                    policy::negotiation("client-auto-finish", json!(null));
                }
                return started;
            }
            Err(_) => {
                misses += 1;
                if misses >= 2 {
                    break;
                }
            }
        }
    }
    if last.is_some() {
        policy::negotiation("client-auto-interrupted", json!(null));
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn candidate(policy: Policy, rate: f64, gap: u64, wire: u64, rounds: usize) -> Candidate {
        Candidate {
            policy,
            samples: (0..rounds)
                .map(|_| Sample {
                    mbps: rate,
                    worst_gap_ms: gap,
                    rtt_ms: 20,
                    retransmitted: 0,
                    wire_bytes: wire,
                })
                .collect(),
        }
    }

    #[test]
    fn retune_waits_for_idle_and_keeps_the_working_profile() {
        let policy = Policy {
            mtu: 1320,
            ..Policy::baseline()
        };
        let mut state = State::new(Some(Profile {
            policy,
            wire: Some(48),
        }));
        state.result = Some(json!({"state":"ready"}));
        state.queue_retune();
        assert_eq!(state.status(true)["state"], "queued");
        assert!(!state.start_requested_if_idle(true));
        assert!(state.result.is_some());
        assert!(state.start_requested_if_idle(false));
        assert!(state.result.is_none());
        assert_eq!(state.status(true)["state"], "waiting");
        assert_eq!(state.selected(), policy);
        assert_eq!(state.wire(), Some(48));
    }

    #[test]
    fn selection_requires_two_good_passes_and_preserves_a_close_baseline() {
        let base = Policy::baseline();
        let alternative = Policy { mtu: 1320, ..base };
        let mut run = Run {
            peer: Ipv4Addr::LOCALHOST.into(),
            candidates: vec![
                candidate(base, 48., 30, 6_000_000, PASSES),
                candidate(alternative, 49., 20, 5_900_000, PASSES),
            ],
            speed_policy: None,
            speed_samples: Vec::new(),
            index: 0,
            offer: None,
            deadline: Instant::now() + SEC,
        };
        assert_eq!(run.best().unwrap().policy, base);
        run.candidates[0].samples[0].worst_gap_ms = 120;
        assert_eq!(run.best().unwrap().policy, alternative);
        run.candidates[1].samples.pop();
        assert_eq!(run.best().unwrap().policy, base);
        assert_eq!(run.speed_result(), None);
        run.candidates[0].samples.pop();
        assert!(run.best().is_none());
    }

    #[test]
    fn upload_budget_uses_the_required_sample_not_the_highest_sample() {
        let base = Policy::baseline();
        for (pilot, retry_size, retry_rate, expected) in [
            (49.99, None, None, Some(59)),
            (50., Some(SPEED_MID), Some(42.9), Some(51)),
            (99.99, Some(SPEED_MID), Some(52.9), Some(63)),
            (100., Some(SPEED_HIGH), Some(88.9), Some(106)),
            (210., Some(SPEED_HIGH), None, None),
        ] {
            let sample = |rate| candidate(base, rate, 20, 100, 1).samples.pop();
            let mut state = State::new(Some(Profile {
                policy: base,
                wire: Some(48),
            }));
            let mut run = Run {
                peer: Ipv4Addr::LOCALHOST.into(),
                candidates: vec![candidate(base, 300., 20, 100, PASSES - 1)],
                speed_policy: None,
                speed_samples: vec![],
                index: PASSES - 1,
                offer: None,
                deadline: Instant::now() + SEC,
            };
            run.complete(sample(270.));
            assert_eq!(run.round_bytes(), SPEED_PILOT);
            assert_eq!(run.speed_result(), None);
            run.complete(sample(pilot));
            if let Some(bytes) = retry_size {
                assert!(!run.done());
                assert_eq!(run.round_bytes(), bytes);
                assert!(run.round_policy() == base);
                run.complete(retry_rate.and_then(sample));
            }
            assert!(run.done());
            state.run = Some(run);
            assert_eq!(state.conclude().is_some(), expected.is_some());
            assert_eq!(state.wire(), Some(expected.unwrap_or(48)));
        }
    }
}
