use anyhow::{Context, Result, bail, ensure};
use crossbeam_channel as ch;
use ring::aead;
use socket2::SockRef;
use std::{
    collections::HashMap,
    fs,
    io::{self, Read, Write},
    net::*,
    process::Command,
    sync::{
        Arc, Mutex, RwLock,
        atomic::{AtomicU64, Ordering::Relaxed},
    },
    thread,
    time::{Duration as D, Instant, SystemTime, UNIX_EPOCH},
};
mod catalog;
mod dns;
mod monitor;
mod policy;
mod probe;
use policy::Policy;
mod receiver;
mod reply;
mod source;
mod tune;
mod wire;
#[cfg(feature = "srt-experimental")]
mod srt_lab;

const FRAMED_LIVE: u8 = 4;
const LIVE_EOF: u16 = 0;
const LIVE_ERROR: u16 = u16::MAX;
const MAX_LIVE_FRAME: usize = 10760;
const LIVE_ID_DIGITS: &[u8; 16] = b"0123456789abcdef";
fn numbered_live_id(id: &str) -> bool {
    id.len() == 32
        && id.bytes().all(|b| b.is_ascii_hexdigit())
        && id != "00000000000000000000000000000000"
}
fn live_request_id(id: &str) -> Option<String> {
    if !numbered_live_id(id) {
        return None;
    }
    let mut raw = id.to_ascii_lowercase().into_bytes();
    let index = LIVE_ID_DIGITS.iter().position(|&b| b == raw[0])?;
    // Preserve the 32-byte request envelope, but do not let an old peer
    // mistake a framed request for an unframed live stream.
    raw[0] = b'G' + index as u8;
    String::from_utf8(raw).ok()
}
fn live_catalog_id(id: &str) -> Option<String> {
    if id.len() != 32 {
        return None;
    }
    let mut raw = id.as_bytes().to_vec();
    let index = raw[0].checked_sub(b'G')? as usize;
    raw[0] = *LIVE_ID_DIGITS.get(index)?;
    let id = String::from_utf8(raw).ok()?;
    numbered_live_id(&id).then_some(id)
}
#[test]
fn framed_request_cannot_be_confused_with_legacy_channel() {
    for digit in LIVE_ID_DIGITS {
        let id = format!("{}{}", char::from(*digit), "1".repeat(31));
        let request = live_request_id(&id).unwrap();
        assert_eq!(request.len(), 32);
        assert!(!numbered_live_id(&request));
        assert_eq!(live_catalog_id(&request).as_deref(), Some(id.as_str()));
        assert!(live_catalog_id(&id).is_none());
    }
    assert!(live_request_id("00000000000000000000000000000000").is_none());
}

use catalog::*;
use monitor::Meter;
use reply::Reply;
use wire::*;
const SEC: D = D::from_secs(1);
const DEAD: D = D::from_secs(7);
static VIDEO: AtomicU64 = AtomicU64::new(0);
static GSO: AtomicU64 = AtomicU64::new(0);
static PACKETS: AtomicU64 = AtomicU64::new(0);
static RX_QUEUE_DROPS: AtomicU64 = AtomicU64::new(0);
static WIRE: AtomicU64 = AtomicU64::new(0);
static DROPS: AtomicU64 = AtomicU64::new(0);
static ACTIVE: Mutex<Option<Arc<Meter>>> = Mutex::new(None);
struct Lease(Arc<Meter>);
impl Lease {
    fn take(channel: Option<String>) -> Self {
        let m = Arc::new(Meter::new(channel));
        *ACTIVE.lock().unwrap() = Some(m.clone());
        Self(m)
    }
    fn valid(&self) -> bool {
        ACTIVE
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|m| Arc::ptr_eq(m, &self.0))
    }
}
impl Drop for Lease {
    fn drop(&mut self) {
        let mut a = ACTIVE.lock().unwrap();
        if a.as_ref().is_some_and(|m| Arc::ptr_eq(m, &self.0)) {
            *a = None
        }
    }
}
struct Config {
    args: HashMap<String, String>,
    tx_key: aead::LessSafeKey,
    rx_key: aead::LessSafeKey,
    bits: usize,
    batch: usize,
    gso: bool,
    collect_ms: u64,
    chunk_size: usize,
    mtu: usize,
    snd: u16,
    rcv: u16,
    interval: u32,
    resend: i32,
    min_rto: u32,
    auto: bool,
    policy: Mutex<policy::Cache>,
    auto_tune: bool,
    tune: Mutex<tune::State>,
    tune_client: Mutex<tune::ClientState>,
    probing: bool,
    ack_liveness: bool,
    probe: Mutex<probe::State>,
    nd: bool,
    nc: bool,
    data: usize,
    parity: usize,
    cap: usize,
    media: u64,
    auto_media: bool,
    wire_limit: u64,
    wire_configured: u64,
    smooth: bool,
    adaptive: bool,
    dscp: u8,
    prebuffer: D,
    wire: Mutex<Pace>,
    smooth_wire: Mutex<BatchPace>,
    cat: RwLock<Catalog>,
    fetch: Mutex<Option<Instant>>,
}
type C = &'static Config;
impl Config {
    fn get(&self, k: &str) -> &str {
        self.args.get(k).map(String::as_str).unwrap_or("")
    }
    fn effective_wire(&self) -> u64 {
        if self.auto_tune {
            return self
                .tune
                .lock()
                .unwrap()
                .wire()
                .unwrap_or(self.wire_configured)
                .min(self.wire_limit);
        }
        self.wire_limit
    }
    fn client_bind(&self, destination: SocketAddr) -> SocketAddr {
        let ip: IpAddr = if destination.is_ipv4() {
            Ipv4Addr::UNSPECIFIED.into()
        } else {
            Ipv6Addr::UNSPECIFIED.into()
        };
        (ip, 0).into()
    }
}
fn main() -> Result<()> {
    if std::env::args().nth(1).as_deref() == Some("--srt-lab") {
        #[cfg(feature = "srt-experimental")]
        return srt_lab::run();
        #[cfg(not(feature = "srt-experimental"))]
        bail!("this binary was built without the experimental SRT feature");
    }
    match std::env::args().nth(1).as_deref() {
        Some("--version" | "-V") => {
            println!("StreamRelay {}", env!("CARGO_PKG_VERSION"));
            return Ok(());
        }
        Some("--help" | "-h") => {
            println!(concat!(
                "StreamRelay — relay an authorized HTTP MPEG-TS source over KCP/UDP\n\n",
                "Source:   streamrelay --mode source --listen 127.0.0.1:2100 --key PATH --source-playlist URL\n",
                "Receiver: streamrelay --mode receiver --listen 127.0.0.1:5142 --lan http://127.0.0.1:5142 --remote 127.0.0.1:2100 --key PATH\n\n",
                "Both ends must use the same key, AES and FEC settings.\n",
                "See the README for configuration, access limits and examples."
            ));
            return Ok(());
        }
        _ => {}
    }
    if std::env::args().nth(1).as_deref() == Some("--authority-aaaa") {
        return dns::worker(&std::env::args().nth(2).context("domain required")?);
    }
    let mut args = HashMap::new();
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        let a = a
            .strip_prefix('-')
            .context("expected flag")?
            .trim_start_matches('-');
        let (k, v) = match a.split_once('=') {
            Some((k, v)) => (k, v.to_string()),
            None if matches!(a, "nodelay" | "nocwnd") => (a, "1".into()),
            None => (a, it.next().context("missing value")?),
        };
        ensure!("mode auto-tune auto-media tune-cache listen remote origin lan playlist source-playlist epg-url legacy-http key client wire mib mtu sndwnd rcvwnd interval resend min-rto probe auto-policy policy-file history nodelay nocwnd fec-data fec-parity recv-mib stats aes-bits media-mbps tx-batch gso collect-ms chunk-size smooth-pacing adaptive-wire dscp prebuffer-ms ack-liveness".split_whitespace().any(|s|s==k),"unknown flag {k}");
        args.insert(k.to_string(), v);
    }
    let source = match args.get("mode").map(String::as_str) {
        Some("source") => true,
        Some("receiver") => false,
        _ => bail!("invalid mode"),
    };
    let origin = args
        .entry("origin".into())
        .or_insert("http://127.0.0.1:5140".into())
        .clone();
    if args.get("source-playlist").is_none_or(String::is_empty) {
        args.insert("source-playlist".into(), format!("{origin}/playlist.m3u"));
    }
    let num = |k: &str, d: usize, min, max| -> Result<usize> {
        let n = args.get(k).map(|v| v.parse()).transpose()?.unwrap_or(d);
        ensure!((min..=max).contains(&n), "invalid {k}");
        Ok(n)
    };
    let flag = |k: &str| match args.get(k).map(String::as_str) {
        None | Some("true" | "1") => Ok(true),
        Some("false" | "0") => Ok(false),
        _ => bail!("invalid {k}"),
    };
    let data = num("fec-data", 10, 0, 64)?;
    let parity = num("fec-parity", 1, 0, 16)?;
    ensure!(
        data == 0 && parity == 0 || data >= 2 && parity >= 1,
        "invalid FEC"
    );
    let key = fs::read(args.get("key").context("key required")?)?;
    let bits = num("aes-bits", key.len() * 8, 128, 256)?;
    let alg = match bits {
        128 => &aead::AES_128_GCM,
        256 => &aead::AES_256_GCM,
        _ => bail!("invalid AES size"),
    };
    ensure!(
        matches!(key.len(), 16 | 32) && key.len() >= bits / 8,
        "invalid key length"
    );
    // Leave the 256-bit kcp-go profile unchanged. Derive independent
    // traffic keys for the two directions of the Rust 128-bit profile.
    let traffic_key = |from_source: bool| -> Result<_> {
        if bits == 256 {
            return Ok(aead::LessSafeKey::new(
                aead::UnboundKey::new(alg, &key).map_err(|_| anyhow::anyhow!("invalid key"))?,
            ));
        }
        use ring::hkdf::{HKDF_SHA256, Salt};
        let prk = Salt::new(HKDF_SHA256, b"streamrelay/rust-v2/aes128gcm").extract(&key);
        let info: [&[u8]; 1] = [if from_source { b"source" } else { b"receiver" }];
        let output = prk
            .expand(&info, alg)
            .map_err(|_| anyhow::anyhow!("HKDF"))?;
        Ok(aead::LessSafeKey::new(output.into()))
    };
    let tx = num("mib", 32, 1, 512)?;
    let rx = num("recv-mib", 0, 0, 64)?;
    let manual_wire = args.contains_key("wire");
    let wire_configured = num(
        "wire",
        62,
        tune::MIN_UPLINK as usize,
        tune::MAX_UPLINK as usize,
    )? as u64;
    let smooth = num("smooth-pacing", 0, 0, 1)? == 1;
    let adaptive = num("adaptive-wire", 0, 0, 1)? == 1;
    ensure!(!adaptive || smooth, "adaptive-wire requires smooth-pacing");
    let auto = num("auto-policy", 0, 0, 1)? == 1;
    let auto_tune = num("auto-tune", 0, 0, 1)? == 1;
    let probing = num("probe", 0, 0, 1)? == 1;
    ensure!(
        !auto_tune || (source && auto && probing),
        "auto-tune requires source with auto-policy and probe"
    );
    let latest = tune::cached_profile(args.get("tune-cache").map(String::as_str).unwrap_or(""));
    let wire_limit = if auto_tune {
        tune::MAX_UPLINK
    } else if source && !manual_wire {
        latest.and_then(|p| p.wire).unwrap_or(wire_configured)
    } else {
        wire_configured
    };
    let c: C = Box::leak(Box::new(Config {
        tx_key: traffic_key(source)?,
        rx_key: traffic_key(!source)?,
        bits,
        gso: num("gso", 1, 0, 1)? == 1,
        batch: num("tx-batch", 4, 1, 8)?,
        collect_ms: num("collect-ms", 4, 1, 10)? as _,
        chunk_size: num("chunk-size", 32768, 1024, 65536)?,
        mtu: num("mtu", 1420, 576, 1420)?,
        snd: num("sndwnd", 768, 16, 4096)? as _,
        rcv: num("rcvwnd", 1536, 16, 4096)? as _,
        interval: num("interval", 8, 5, 100)? as _,
        resend: num("resend", 7, 0, 20)? as _,
        auto,
        auto_tune,
        policy: Default::default(),
        tune: Mutex::new(tune::State::new(latest)),
        tune_client: Default::default(),
        probing,
        ack_liveness: num("ack-liveness", 0, 0, 1)? == 1,
        probe: Default::default(),
        min_rto: num("min-rto", if flag("nodelay")? { 30 } else { 100 }, 30, 1000)? as u32,
        nd: flag("nodelay")?,
        nc: flag("nocwnd")?,
        data,
        parity,
        cap: if source { tx } else { rx },
        media: num("media-mbps", 49, 10, 100)? as _,
        auto_media: num("auto-media", 0, 0, 1)? == 1,
        wire_limit,
        wire_configured,
        smooth,
        adaptive,
        dscp: num("dscp", 0, 0, 63)? as u8,
        prebuffer: D::from_millis(num("prebuffer-ms", 500, 0, 5000)? as u64),
        wire: Mutex::new(Pace::new(wire_limit, 4096)),
        smooth_wire: Mutex::new(BatchPace::new()),
        args,
        cat: Default::default(),
        fetch: Default::default(),
    }));
    thread::spawn(move || c.monitor());
    if source {
        if auto_tune {
            eprintln!(
                "tune 等待客户端连接，当前最大上行速度 {} Mbps",
                c.effective_wire()
            );
        } else {
            eprintln!(
                "tune 自动协商已关闭，当前最大上行速度 {} Mbps",
                c.effective_wire()
            );
        }
        source::run(c)
    } else {
        if c.probing {
            thread::spawn(move || probe::run(c));
        }
        receiver::run(c)
    }
}
