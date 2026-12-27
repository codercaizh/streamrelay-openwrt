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
mod datagram;
mod dns;
mod kcp;
mod monitor;
mod probe;
mod receiver;
mod reply;
mod rto;
mod source;
mod wire;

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
    probe: Mutex<probe::State>,
    cap: usize,
    wire_limit: u64,
    pace: Mutex<BatchPace>,
    dscp: u8,
    prebuffer: D,
    cat: RwLock<Catalog>,
    fetch: Mutex<Option<Instant>>,
}
type C = &'static Config;
impl Config {
    fn get(&self, k: &str) -> &str {
        self.args.get(k).map(String::as_str).unwrap_or("")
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
                "Optional source --wire Mbps caps total KCP upload including retransmissions (0 = unlimited).\n",
                "Both ends must use the same key (AES-128-GCM).\n",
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
            None => (a, it.next().context("missing value")?),
        };
        ensure!("mode listen remote origin lan source-playlist epg-url key wire mib stats dscp prebuffer-ms".split_whitespace().any(|s|s==k),"unknown flag {k}");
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
    let key = fs::read(args.get("key").context("key required")?)?;
    ensure!(matches!(key.len(), 16 | 32), "invalid key length");
    let alg = &aead::AES_128_GCM;
    let traffic_key = |from_source: bool| -> Result<_> {
        use ring::hkdf::{HKDF_SHA256, Salt};
        let prk = Salt::new(HKDF_SHA256, b"streamrelay/rust-v2/aes128gcm").extract(&key);
        let info: [&[u8]; 1] = [if from_source { b"source" } else { b"receiver" }];
        let output = prk
            .expand(&info, alg)
            .map_err(|_| anyhow::anyhow!("HKDF"))?;
        Ok(aead::LessSafeKey::new(output.into()))
    };
    let tx = num("mib", 32, 1, 512)?;
    let c: C = Box::leak(Box::new(Config {
        tx_key: traffic_key(source)?,
        rx_key: traffic_key(!source)?,
        probe: Default::default(),
        wire_limit: num("wire", 0, 0, 65535)? as u64,
        pace: Mutex::new(BatchPace::new()),
        cap: if source { tx } else { 0 },
        dscp: num("dscp", 0, 0, 63)? as u8,
        prebuffer: D::from_millis(num("prebuffer-ms", 500, 0, 5000)? as u64),
        args,
        cat: Default::default(),
        fetch: Default::default(),
    }));
    thread::spawn(move || c.monitor());
    if source {
        source::run(c)
    } else {
        thread::spawn(move || probe::run(c));
        receiver::run(c)
    }
}
