//! Authenticated control messages independent of KCP framing and FEC.
//! One process owns a single configured remote. A stream always takes a copy.
use super::*;
use ring::rand::{SecureRandom, SystemRandom};
use serde_json::json;

const POLL: &[u8; 8] = b"SRLY?002";
const CHANGE: &[u8; 8] = b"SRLY~003";
const REPLY: &[u8; 8] = b"SRLY!002";
const KEYS: [&str; 10] = [
    "mtu",
    "sndwnd",
    "rcvwnd",
    "interval",
    "resend",
    "min_rto",
    "fec_data",
    "fec_parity",
    "nodelay",
    "nocwnd",
];
const DEFAULT: [u16; 10] = [1420, 2048, 2048, 8, 3, 70, 0, 0, 1, 1];
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Policy {
    pub mtu: usize,
    pub snd: u16,
    pub rcv: u16,
    pub interval: u32,
    pub resend: i32,
    pub min_rto: u32,
    pub data: usize,
    pub parity: usize,
    pub nd: bool,
    pub nc: bool,
}
impl Policy {
    pub(super) fn baseline() -> Self {
        Self::checked(DEFAULT).expect("valid default KCP policy")
    }
    pub fn local(c: &Config) -> Self {
        Self {
            mtu: c.mtu,
            snd: c.snd,
            rcv: c.rcv,
            interval: c.interval,
            resend: c.resend,
            min_rto: c.min_rto,
            data: c.data,
            parity: c.parity,
            nd: c.nd,
            nc: c.nc,
        }
    }
    pub(super) fn encode(self) -> [u8; 20] {
        let mut out = [0; 20];
        for (dst, value) in out.chunks_exact_mut(2).zip([
            self.mtu as u16,
            self.snd,
            self.rcv,
            self.interval as u16,
            self.resend as u16,
            self.min_rto as u16,
            self.data as u16,
            self.parity as u16,
            self.nd as u16,
            self.nc as u16,
        ]) {
            dst.copy_from_slice(&value.to_be_bytes());
        }
        out
    }
    fn checked(v: [u16; 10]) -> Result<Self> {
        let [
            mtu,
            snd,
            rcv,
            interval,
            resend,
            min_rto,
            data,
            parity,
            nd,
            nc,
        ] = v;
        ensure!(
            (576..=1420).contains(&mtu)
                && (16..=4096).contains(&snd)
                && (16..=4096).contains(&rcv)
                && (5..=100).contains(&interval)
                && resend <= 20
                && (30..=1000).contains(&min_rto)
                && nd <= 1
                && nc <= 1,
            "invalid KCP policy"
        );
        ensure!(
            (data == 0 && parity == 0) || ((2..=64).contains(&data) && (1..=16).contains(&parity)),
            "invalid FEC policy"
        );
        Ok(Self {
            mtu: mtu.into(),
            snd,
            rcv,
            interval: interval.into(),
            resend: resend.into(),
            min_rto: min_rto.into(),
            data: data.into(),
            parity: parity.into(),
            nd: nd == 1,
            nc: nc == 1,
        })
    }
    pub(super) fn decode(b: &[u8]) -> Result<Self> {
        ensure!(b.len() == 20);
        Self::checked(std::array::from_fn(|i| {
            u16::from_be_bytes([b[2 * i], b[2 * i + 1]])
        }))
    }
    pub(super) fn version(self) -> [u8; 8] {
        ring::digest::digest(&ring::digest::SHA256, &self.encode()).as_ref()[..8]
            .try_into()
            .unwrap()
    }
    pub fn label(self) -> String {
        format!("{:016x}", u64::from_be_bytes(self.version()))
    }
    pub fn for_receiver(self) -> Self {
        // Reverse traffic consists of small requests and heartbeats.
        Self {
            snd: self.rcv.min(768),
            rcv: self.snd,
            resend: 7,
            min_rto: if self.nd { 30 } else { 100 },
            ..self
        }
    }
    pub fn status(self) -> serde_json::Value {
        json!({"revision":self.label(),"mtu":self.mtu,"sndwnd":self.snd,"rcvwnd":self.rcv,"interval_ms":self.interval.max(10),"resend":self.resend,"min_rto_ms":self.min_rto,"fec_data":self.data,"fec_parity":self.parity,"nodelay":self.nd,"nocwnd":self.nc})
    }
}
// Read only the allowlisted integer options of the committed UCI section.
// No shell evaluation, no key, endpoint or application options in the wire format.
fn committed(text: &str, fallback: Option<Policy>) -> Result<Policy> {
    let base = fallback.unwrap_or_else(Policy::baseline).encode();
    let mut values = std::array::from_fn(|i| u16::from_be_bytes([base[i * 2], base[i * 2 + 1]]));
    let mut explicit = [false; 10];
    let mut main = false;
    let mut found = false;
    for line in text.lines() {
        let mut parts = line.split_whitespace().map(|v| v.trim_matches(['\'', '"']));
        match parts.next() {
            Some("config") => {
                main = parts.next() == Some("relay") && parts.next() == Some("main");
                found |= main;
            }
            Some("option") if main => {
                let key = parts.next().context("missing option")?;
                if let Some(i) = KEYS.iter().position(|k| *k == key) {
                    values[i] = parts.next().context("missing value")?.parse()?;
                    explicit[i] = true;
                }
            }
            _ => {}
        }
    }
    ensure!(found);
    let fec_valid = |d, p| (d == 0 && p == 0) || ((2..=64).contains(&d) && (1..=16).contains(&p));
    if !fec_valid(values[6], values[7]) {
        for i in [6, 7] {
            if !explicit[i] {
                values[i] = DEFAULT[i];
            }
        }
    }
    Policy::checked(values)
}
pub(super) fn negotiation(kind: &str, detail: serde_json::Value) {
    eprintln!("negotiation {}", json!({"event":kind,"detail":detail}));
}

#[derive(Default)]
pub struct Cache {
    pub value: Option<Policy>,
    updated: Option<Instant>,
    pub invalid: bool,
    pub full: u64,
    pub matched: u64,
}
impl Config {
    pub fn policy(&self) -> Policy {
        if self.auto_tune {
            return self.tune.lock().unwrap().selected();
        }
        let path = self.get("policy-file");
        let latest = self.tune.lock().unwrap().latest();
        let mut state = self.policy.lock().unwrap();
        if !path.is_empty() && self.get("mode") == "source" {
            match fs::read_to_string(path)
                .map_err(anyhow::Error::from)
                .and_then(|v| committed(&v, latest))
            {
                Ok(p) => {
                    if state.value != Some(p) {
                        negotiation(
                            if state.value.is_some() {
                                "server-policy-changed"
                            } else {
                                "server-policy-loaded"
                            },
                            p.status(),
                        );
                    }
                    state.value = Some(p);
                    state.invalid = false;
                }
                Err(_) => {
                    if !state.invalid {
                        negotiation("server-policy-invalid", json!(null));
                    }
                    state.invalid = true;
                }
            }
        }
        state.value.unwrap_or_else(|| Policy::local(self))
    }
}
pub fn respond(c: C, udp: &UdpSocket, reply: Reply, p: &[u8]) -> bool {
    if p.len() != 36 || !p.starts_with(POLL) {
        return false;
    }
    if !c.probe.lock().unwrap().record(p[8..24].try_into().unwrap()) {
        return true;
    }
    if c.auto_tune {
        c.tune.lock().unwrap().observe(reply.peer);
    }
    let policy = c.policy();
    let mut answer = p.to_vec();
    answer[..8].copy_from_slice(REPLY);
    let rev = policy.version();
    answer[28..36].copy_from_slice(&rev);
    if p[28..36] != rev {
        answer.extend_from_slice(&policy.encode());
    }
    if let Ok(buf) = seal(c, answer)
        && reply.send(udp, &buf).is_ok()
    {
        c.probe.lock().unwrap().sent += 1;
    }
    true
}

// The first PUSH is always a single segment, even at minimum MTU.
// Check before constructing KCP or FEC state. Retransmits carry the same token.
pub fn admit(c: C, udp: &UdpSocket, reply: Reply, body: &[u8]) -> Option<Policy> {
    if body.len() != 80 || body[20..24] != 56u32.to_le_bytes() {
        return None;
    }
    let p = c.policy();
    if body[72..] == p.version() {
        if c.auto_tune {
            c.tune.lock().unwrap().observe(reply.peer);
        }
        return Some(p);
    }
    let mut answer = CHANGE.to_vec();
    answer.extend_from_slice(&body[56..72]);
    answer.extend_from_slice(&p.version());
    answer.extend_from_slice(&p.encode());
    if let Ok(buf) = seal(c, answer) {
        let _ = reply.send(udp, &buf);
    }
    None
}
pub struct Attempt {
    token: [u8; 16],
    started: Instant,
    pub policy: Policy,
}
impl Attempt {
    pub fn new(c: C) -> Result<Self> {
        let policy = c
            .policy
            .lock()
            .unwrap()
            .value
            .unwrap_or_else(Policy::baseline);
        Self::with_policy(policy)
    }
    pub fn with_policy(policy: Policy) -> Result<Self> {
        let mut token = [0; 16];
        SystemRandom::new()
            .fill(&mut token)
            .map_err(|_| io::Error::other("rng"))?;
        let started = Instant::now();
        Ok(Self {
            token,
            started,
            policy,
        })
    }
    pub fn message(&self, id: &str) -> Vec<u8> {
        [id.as_bytes(), &self.token, &self.policy.version()].concat()
    }
    pub fn changed(&self, c: C, msg: &[u8]) -> bool {
        if msg.len() != 52 || !msg.starts_with(CHANGE) || msg[8..24] != self.token {
            return false;
        }
        let Ok(p) = accept(&msg[24..], None) else {
            return false;
        };
        if p == self.policy {
            return false;
        }
        update(c, self.started, Ok(p), true).is_ok()
    }
    pub fn confirmed(&self, c: C) {
        let _ = update(c, self.started, Ok(self.policy), false);
    }
}
pub(super) fn seal(c: C, mut msg: Vec<u8>) -> Result<Vec<u8>> {
    let mut nonce = [0; 12];
    SystemRandom::new()
        .fill(&mut nonce)
        .map_err(|_| io::Error::other("rng"))?;
    c.tx_key
        .seal_in_place_append_tag(
            aead::Nonce::assume_unique_for_key(nonce),
            aead::Aad::empty(),
            &mut msg,
        )
        .map_err(|_| io::Error::other("seal"))?;
    Ok([&nonce[..], &msg].concat())
}
fn accept(b: &[u8], known: Option<Policy>) -> Result<Policy> {
    ensure!(b.len() == 8 || b.len() == 28, "invalid policy size");
    let p = if b.len() == 8 {
        known.context("missing policy")?
    } else {
        Policy::decode(&b[8..])?
    };
    ensure!(b[..8] == p.version(), "policy version mismatch");
    Ok(p)
}
fn update(c: C, started: Instant, result: Result<Policy>, full: bool) -> Result<Policy> {
    let mut cache = c.policy.lock().unwrap();
    if cache.updated.is_none_or(|t| t <= started) {
        cache.updated = Some(started);
        if let Ok(p) = &result {
            match cache.value {
                None => negotiation("client-policy-initial", p.for_receiver().status()),
                Some(old) if old != *p => {
                    negotiation("client-policy-changed", p.for_receiver().status())
                }
                _ => {}
            }
            cache.value = Some(*p);
        } else if !cache.invalid {
            negotiation("client-policy-invalid", json!(null));
        }
        cache.invalid = result.is_err();
    }
    if result.is_ok() {
        if !full {
            cache.matched += 1
        } else {
            cache.full += 1
        }
    }
    result
}
pub fn request(c: C, udp: &UdpSocket) -> Result<Policy> {
    let known = c.policy.lock().unwrap().value;
    let started = Instant::now();
    let mut buf = [0; 256];
    let mut msg = POLL.to_vec();
    msg.resize(24, 0);
    SystemRandom::new()
        .fill(&mut msg[8..])
        .map_err(|_| io::Error::other("rng"))?;
    msg.extend_from_slice(&0u32.to_be_bytes());
    msg.extend_from_slice(&known.map(Policy::version).unwrap_or_default());
    udp.send(&seal(c, msg.clone())?)?;
    {
        c.probe.lock().unwrap().sent += 1
    }
    let end = Instant::now() + D::from_millis(1500);
    loop {
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break;
        }
        udp.set_read_timeout(Some(left))?;
        let n = match udp.recv(&mut buf) {
            Ok(n) => n,
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                ) =>
            {
                break;
            }
            Err(e) => return Err(e.into()),
        };
        let Some(reply) = open(c, &mut buf[..n]) else {
            continue;
        };
        if !reply.starts_with(REPLY) || reply.get(8..28) != msg.get(8..28) {
            continue;
        }
        let result = accept(&reply[28..], known);
        return update(c, started, result, reply.len() != 36);
    }
    bail!("no policy acknowledgement")
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounds_and_revisions() {
        let p = Policy::checked(DEFAULT).unwrap();
        assert_eq!(p, Policy::decode(&p.encode()).unwrap());
        assert_eq!(p, accept(&p.version(), Some(p)).unwrap());
        assert!(accept(&p.version(), None).is_err());
        assert!(accept(&[1; 8], Some(p)).is_err());
        assert!(Policy::decode(&[0; 19]).is_err());
        for (i, v) in [
            (0, 1500),
            (1, 4097),
            (2, 0),
            (3, 4),
            (4, 21),
            (5, 29),
            (6, 1),
            (7, 1),
            (8, 2),
            (9, 2),
        ] {
            let mut bad = DEFAULT;
            bad[i] = v;
            assert!(Policy::checked(bad).is_err());
        }
        let q=committed("config relay 'main'\n option sndwnd '2048'\n option fec_data '10'\n option fec_parity '1'\nconfig relay 'other'\n option sndwnd '100'", None).unwrap();
        assert_eq!(q.for_receiver().rcv, 2048);
        assert_ne!(q.version(), p.version());
        assert!(committed("config relay 'main'\n option fec_data '10'", None).is_err());
    }
}

#[test]
fn manual_overrides_latest_only_where_explicit() {
    let latest = Policy {
        mtu: 1320,
        min_rto: 100,
        data: 12,
        parity: 2,
        ..Policy::baseline()
    };
    let p = committed(
        "config relay 'main'\n option min_rto '175'\n option fec_parity '0'",
        Some(latest),
    )
    .unwrap();
    assert_eq!(p.mtu, 1320);
    assert_eq!(p.min_rto, 175);
    assert_eq!((p.data, p.parity), (0, 0));
    let p = committed("config relay 'main'", Some(latest)).unwrap();
    assert_eq!(p, latest);
}
