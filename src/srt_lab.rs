//! Isolated SRT transport experiment. Only the media transport changes: bytes
//! read from the authorized HTTP origin are returned unchanged over local HTTP.
use super::*;
use monitor::ProgramClock;
use serde_json::json;
use socket2::{Domain, Protocol, SockAddr, Socket, Type};
use std::{
    ffi::{CStr, c_char, c_int},
    io::BufReader,
};

const PAYLOAD: usize = 1316;
const PROBE: &str = "health";
const PREFIX: &str = "srly-srt-v1:";
const LIVE: u8 = 1;
const END: u8 = 2;
const FAIL: u8 = 0;
const READY: u8 = 0x7e;

#[repr(C)]
#[derive(Default, Copy, Clone)]
struct Stats {
    retrans_bytes: i64,
    recv_loss_packets: i64,
    recv_drop_packets: i64,
    send_drop_packets: i64,
    wire_sent: u64,
    wire_received: u64,
    rtt_ms: f64,
    send_mbps: f64,
    recv_mbps: f64,
}
unsafe extern "C" {
    fn srt_startup() -> c_int;
    fn srt_create_socket() -> c_int;
    fn srt_close(s: c_int) -> c_int;
    fn srt_bind(s: c_int, addr: *const libc::sockaddr, len: c_int) -> c_int;
    fn srt_connect(s: c_int, addr: *const libc::sockaddr, len: c_int) -> c_int;
    fn srt_listen(s: c_int, backlog: c_int) -> c_int;
    fn srt_accept(s: c_int, addr: *mut libc::sockaddr, len: *mut c_int) -> c_int;
    fn sr_send(s: c_int, b: *const c_char, n: c_int) -> c_int;
    fn sr_recv(s: c_int, b: *mut c_char, n: c_int) -> c_int;
    fn srt_getlasterror_str() -> *const c_char;
    fn srt_getsndbuffer(s: c_int, blocks: *mut usize, bytes: *mut usize) -> c_int;
    fn sr_configure(
        s: c_int,
        key: *const c_char,
        sender: c_int,
        latency: c_int,
        max_bw: i64,
        ipv6: c_int,
    ) -> c_int;
    fn sr_set_id(s: c_int, id: *const c_char, n: c_int) -> c_int;
    fn sr_get_id(s: c_int, id: *mut c_char, n: c_int) -> c_int;
    fn sr_collect(s: c_int, out: *mut Stats) -> c_int;
}
fn checked(code: c_int, action: &str) -> Result<c_int> {
    if code >= 0 {
        return Ok(code);
    }
    let p = unsafe { srt_getlasterror_str() };
    if p.is_null() {
        bail!("{action}: SRT error");
    }
    let detail = unsafe { CStr::from_ptr(p) }.to_string_lossy();
    bail!("{action}: {detail}")
}
struct SrtSocket(c_int);
impl Drop for SrtSocket {
    fn drop(&mut self) {
        unsafe {
            srt_close(self.0);
        }
    }
}
impl SrtSocket {
    fn create(cfg: &Lab, sender: bool, addr: SocketAddr) -> Result<Self> {
        let s = Self(checked(unsafe { srt_create_socket() }, "SRT socket")?);
        let max_bw = if sender {
            cfg.wire_mbps as i64 * 125_000
        } else {
            0
        };
        checked(
            unsafe {
                sr_configure(
                    s.0,
                    cfg.passphrase.as_ptr().cast(),
                    sender.into(),
                    cfg.latency as i32,
                    max_bw,
                    addr.is_ipv6().into(),
                )
            },
            "SRT socket settings",
        )?;
        Ok(s)
    }
    fn listener(cfg: &Lab, addr: SocketAddr) -> Result<Self> {
        let s = Self::create(cfg, true, addr)?;
        let a = SockAddr::from(addr);
        checked(
            unsafe { srt_bind(s.0, a.as_ptr().cast(), a.len() as c_int) },
            "SRT bind",
        )?;
        checked(unsafe { srt_listen(s.0, 16) }, "SRT listen")?;
        Ok(s)
    }
    fn accept(&self) -> Result<Self> {
        Ok(Self(checked(
            unsafe { srt_accept(self.0, std::ptr::null_mut(), std::ptr::null_mut()) },
            "SRT accept",
        )?))
    }
    fn connect(cfg: &Lab, id: &str) -> Result<Self> {
        let mut failure = None;
        let stream_id = format!("{PREFIX}{id}");
        for addr in cfg.get("remote").to_socket_addrs()? {
            let result = (|| {
                let s = Self::create(cfg, false, addr)?;
                checked(
                    unsafe { sr_set_id(s.0, stream_id.as_ptr().cast(), stream_id.len() as c_int) },
                    "SRT stream ID",
                )?;
                let a = SockAddr::from(addr);
                checked(
                    unsafe { srt_connect(s.0, a.as_ptr().cast(), a.len() as c_int) },
                    "SRT connect",
                )?;
                // A receiver acknowledgement avoids sending before the remote
                // peer has completed its live-mode handshake.
                s.send(&[READY])?;
                Ok(s)
            })();
            match result {
                Ok(s) => return Ok(s),
                Err(e) => failure = Some(e),
            };
        }
        Err(failure.unwrap_or_else(|| anyhow::anyhow!("SRT remote resolved no address")))
    }
    fn id(&self) -> Result<String> {
        let mut b = [0u8; 256];
        let n = checked(
            unsafe { sr_get_id(self.0, b.as_mut_ptr().cast(), b.len() as c_int) },
            "SRT accepted stream ID",
        )? as usize;
        ensure!(n <= b.len(), "invalid SRT stream ID length");
        let id = std::str::from_utf8(&b[..n])?.trim_end_matches('\0');
        Ok(id
            .strip_prefix(PREFIX)
            .context("unknown SRT stream profile")?
            .to_owned())
    }
    fn send(&self, b: &[u8]) -> Result<()> {
        ensure!(!b.is_empty() && b.len() <= PAYLOAD);
        let n = checked(
            unsafe { sr_send(self.0, b.as_ptr().cast(), b.len() as c_int) },
            "SRT send",
        )?;
        ensure!(n as usize == b.len(), "partial SRT message");
        Ok(())
    }
    fn recv(&self, b: &mut [u8; PAYLOAD]) -> Result<usize> {
        let n = checked(
            unsafe { sr_recv(self.0, b.as_mut_ptr().cast(), b.len() as c_int) },
            "SRT receive",
        )?;
        ensure!(n > 0, "SRT peer closed");
        Ok(n as usize)
    }
    fn drain(&self, latency: u64) {
        let end = Instant::now() + D::from_millis(latency + 800);
        let mut n = 0;
        let mut bytes = 0;
        while Instant::now() < end {
            if unsafe { srt_getsndbuffer(self.0, &mut n, &mut bytes) } != 0 || n == 0 {
                break;
            }
            thread::sleep(D::from_millis(10));
        }
        // ACKs can precede delivery from the receiver's SRT timing buffer.
        thread::sleep(D::from_millis(latency + 450));
    }
    fn stats(&self) -> Option<Stats> {
        let mut stats = Stats::default();
        (unsafe { sr_collect(self.0, &mut stats) } == 0).then_some(stats)
    }
}
static NEXT: AtomicU64 = AtomicU64::new(1);
struct Flow {
    id: u64,
    name: Option<String>,
    meter: Meter,
    start: Instant,
    delivered: AtomicU64,
    last: Mutex<Option<Stats>>,
    sampled: Mutex<Instant>,
}
impl Flow {
    fn sample(&self, s: &SrtSocket) {
        let mut at = self.sampled.lock().unwrap();
        if at.elapsed() >= D::from_millis(200) {
            *at = Instant::now();
            *self.last.lock().unwrap() = s.stats();
        }
    }
}
struct Lab {
    args: HashMap<String, String>,
    passphrase: [u8; 64],
    latency: u64,
    prebuffer: u64,
    wire_mbps: u64,
    source: bool,
    cat: RwLock<Catalog>,
    refreshed: Mutex<Option<Instant>>,
    active: Mutex<Option<Arc<Flow>>>,
    matched: Mutex<Option<Instant>>,
    video: AtomicU64,
}
struct LeaseLab(Arc<Lab>, Arc<Flow>);
impl LeaseLab {
    fn mint(c: &Arc<Lab>, name: Option<String>) -> Self {
        let flow = Arc::new(Flow {
            id: NEXT.fetch_add(1, Relaxed),
            name,
            meter: Meter::new(None),
            delivered: Default::default(),
            start: Instant::now(),
            last: Default::default(),
            sampled: Mutex::new(Instant::now()),
        });
        *c.active.lock().unwrap() = Some(flow.clone());
        Self(c.clone(), flow)
    }
    fn valid(&self) -> bool {
        self.0
            .active
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|f| Arc::ptr_eq(f, &self.1))
    }
}
impl Drop for LeaseLab {
    fn drop(&mut self) {
        let mut a = self.0.active.lock().unwrap();
        if a.as_ref().is_some_and(|f| Arc::ptr_eq(f, &self.1)) {
            *a = None;
        }
    }
}
impl Lab {
    fn get(&self, k: &str) -> &str {
        self.args.get(k).map(String::as_str).unwrap_or("")
    }
    fn seen(&self) {
        *self.matched.lock().unwrap() = Some(Instant::now());
    }
    fn refresh(&self, f: impl FnOnce() -> Result<Catalog>) {
        let mut last = self.refreshed.lock().unwrap();
        if last.is_some_and(|t| t.elapsed() < 15 * SEC) {
            return;
        }
        match f() {
            Ok(cat) => {
                *last = Some(Instant::now());
                *self.cat.write().unwrap() = cat;
            }
            Err(_) => eprintln!("SRT playlist request failed; retaining last catalog"),
        }
    }
    fn refresh_source(&self) {
        self.refresh(|| {
            let url = self.get("source-playlist");
            source_list(&asset(url, M3U, 5)?, url, self.get("epg-url"))
        });
    }
    fn refresh_receiver(&self) {
        self.refresh(|| receiver_list(&self.pull(LIST, M3U)?, self.get("lan")));
    }
    fn pull(&self, id: &str, limit: usize) -> Result<Vec<u8>> {
        let s = SrtSocket::connect(self, id)?;
        let mut chunk = [0; PAYLOAD];
        let n = s.recv(&mut chunk)?;
        ensure!(n == 5 && chunk[0] == LIVE, "SRT metadata unavailable");
        let size = u32::from_be_bytes(chunk[1..5].try_into()?) as usize;
        ensure!(size > 0 && size <= limit, "SRT metadata size");
        let mut out = Vec::with_capacity(size);
        let deadline = Instant::now() + 15 * SEC;
        while out.len() < size && Instant::now() < deadline {
            let n = s.recv(&mut chunk)?;
            ensure!(out.len() + n <= size, "oversized SRT metadata");
            out.extend_from_slice(&chunk[..n]);
        }
        ensure!(out.len() == size, "incomplete SRT metadata");
        self.seen();
        Ok(out)
    }
    fn health(&self) -> Result<()> {
        let s = SrtSocket::connect(self, PROBE)?;
        let mut chunk = [0; PAYLOAD];
        ensure!(s.recv(&mut chunk)? == 1 && chunk[0] == LIVE);
        self.seen();
        Ok(())
    }
    fn start_status(c: Arc<Self>) {
        if c.get("stats").is_empty() {
            return;
        }
        thread::spawn(move || {
            let mut old_cpu = monitor::process_cpu();
            let mut old = (0, 0, 0u64, Instant::now());
            let p = std::path::Path::new(c.get("stats"));
            let tmp = p.with_extension("next");
            loop {
                thread::sleep(D::from_millis(700));
                let now_cpu = monitor::process_cpu();
                let cpu = old_cpu.zip(now_cpu).and_then(|((at, a), (bt, b))| {
                    let elapsed = bt.duration_since(at).as_secs_f64();
                    (elapsed > 0.).then_some(100. * (b - a) / elapsed)
                });
                old_cpu = now_cpu;
                let live = c.active.lock().unwrap().clone();
                let id = live.as_ref().map(|m| m.id).unwrap_or(0);
                let (inc, out) = live
                    .as_ref()
                    .map(|m| (m.meter.ingress.load(Relaxed), m.delivered.load(Relaxed)))
                    .unwrap_or((0, 0));
                let scale = 8e-6 / old.3.elapsed().as_secs_f64().max(0.001);
                let (inrate, outrate) = if old.0 == id {
                    (
                        Some(inc.saturating_sub(old.1) as f64 * scale),
                        Some(out.saturating_sub(old.2) as f64 * scale),
                    )
                } else {
                    (None, None)
                };
                old = (id, inc, out, Instant::now());
                let stats = live.as_ref().and_then(|f| *f.last.lock().unwrap());
                let s = live.as_ref().map(|f|{
                    let (buf,gap)=f.meter.srt_http_metrics();
                    json!({"id":f.id,"channel":f.name,"ingress_mbps":inrate,
                        "http_mbps":if c.source {None}else{outrate},
                        "acked_mbps":stats.map(|s|if c.source{s.send_mbps}else{s.recv_mbps}),
                        "srt_send_mbps":stats.map(|s|s.send_mbps),"srt_recv_mbps":stats.map(|s|s.recv_mbps),
                        "rtt_ms":stats.map(|s|s.rtt_ms),"retrans_bytes":stats.map(|s|s.retrans_bytes),
                        "recv_loss_packets":stats.map(|s|s.recv_loss_packets),
                        "recv_drop_packets":stats.map(|s|s.recv_drop_packets),
                        "send_drop_packets":stats.map(|s|s.send_drop_packets),
                        "estimated_buffer_ms":buf,"peak_http_gap_ms":gap,"seconds":f.start.elapsed().as_secs()})
                });
                let age = c
                    .matched
                    .lock()
                    .unwrap()
                    .map(|t| t.elapsed().as_millis() as u64);
                let v = json!({"version":env!("CARGO_PKG_VERSION"),"transport":"srt","srt_latency_ms":c.latency,
                    "role":if c.source{"source"}else{"receiver"},"pid":std::process::id(),"streaming":live.is_some(),
                    "ts":SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs(),
                    "cpu_pct":cpu,"prebuffer_ms":c.prebuffer,"wire_limit_mbps":c.wire_mbps,
                    "probe":{"state":if age.is_some_and(|a|a<90000){"connected"}else{"disconnected"},"age_ms":age},
                    "video_bytes":c.video.load(Relaxed),"wire_bytes":stats.map(|t|if c.source{t.wire_sent}else{t.wire_received}),
                    "session":s});
                if fs::write(&tmp, v.to_string()).is_ok() {
                    let _ = fs::rename(&tmp, p);
                }
            }
        });
    }
}
fn source_conn(c: &Arc<Lab>, s: SrtSocket) -> Result<()> {
    let id = s.id()?;
    let mut ready = [0; PAYLOAD];
    ensure!(
        s.recv(&mut ready)? == 1 && ready[0] == READY,
        "invalid SRT readiness frame"
    );
    c.seen();
    if id == PROBE {
        s.send(&[LIVE])?;
        s.drain(c.latency);
        return Ok(());
    }
    if id == LIST || id == GUIDE || logo(&id) {
        c.refresh_source();
        let data = if id == LIST {
            let text = c.cat.read().unwrap().text.clone();
            (!text.is_empty()).then(|| text.into_bytes())
        } else {
            let url = c.cat.read().unwrap().assets.get(&id).cloned();
            url.and_then(|u| asset(&u, if id == GUIDE { XML } else { LOGO }, 5).ok())
        };
        let Some(data) = data else {
            s.send(&[FAIL])?;
            s.drain(c.latency);
            return Ok(());
        };
        let mut header = [LIVE; 5];
        header[1..].copy_from_slice(&(data.len() as u32).to_be_bytes());
        s.send(&header)?;
        for part in data.chunks(PAYLOAD) {
            s.send(part)?;
        }
        s.drain(c.latency);
        return Ok(());
    }
    ensure!(numbered_live_id(&id), "invalid SRT channel");
    if !c.cat.read().unwrap().ids.contains_key(&id) {
        c.refresh_source();
    }
    let (url, name) = {
        let cat = c.cat.read().unwrap();
        (cat.ids.get(&id).cloned(), cat.names.get(&id).cloned())
    };
    let Some(url) = url else {
        s.send(&[FAIL])?;
        s.drain(c.latency);
        return Ok(());
    };
    let Ok(reader) = upstream(&url, None) else {
        s.send(&[FAIL])?;
        s.drain(c.latency);
        return Ok(());
    };
    let lease = LeaseLab::mint(c, name);
    let mut read = BufReader::with_capacity(64 * 1024, reader);
    let mut data = [0u8; PAYLOAD];
    s.send(&[LIVE])?;
    while lease.valid() {
        let mut used = 0;
        while used < PAYLOAD {
            match read.read(&mut data[used..]) {
                Ok(0) => break,
                Ok(n) => used += n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e.into()),
            }
        }
        if !lease.valid() {
            return Ok(());
        }
        if used > 0 {
            s.send(&data[..used])?;
            c.video.fetch_add(used as u64, Relaxed);
            lease.1.meter.ingress.fetch_add(used as u64, Relaxed);
            lease.1.sample(&s);
        }
        if used < PAYLOAD {
            s.send(&[END])?;
            s.drain(c.latency);
            return Ok(());
        }
    }
    Ok(())
}
fn response(s: &mut TcpStream, status: u16, content: &str, bytes: &[u8], head: bool) -> Result<()> {
    let phrase = match status {
        200 => "OK",
        404 => "Not Found",
        405 => "Method Not Allowed",
        _ => "Bad Gateway",
    };
    write!(
        s,
        "HTTP/1.1 {status} {phrase}\r\nContent-Type: {content}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        bytes.len()
    )?;
    if !head {
        s.write_all(bytes)?;
    }
    Ok(())
}
fn http_live(c: &Arc<Lab>, sock: &mut TcpStream, id: &str, head: bool) -> Result<()> {
    if head {
        return response(sock, 200, "video/mp2t", b"", true);
    }
    let mut data = [0; PAYLOAD];
    let opened = SrtSocket::connect(c, id).and_then(|s| {
        ensure!(s.recv(&mut data)? == 1 && data[0] == LIVE);
        Ok(s)
    });
    let Ok(s) = opened else {
        return response(sock, 502, "text/plain", b"SRT source unavailable\n", false);
    };
    let lease = LeaseLab::mint(c, c.cat.read().unwrap().names.get(id).cloned());
    c.seen();
    sock.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: video/mp2t\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n")?;
    let mut clock = ProgramClock::default();
    let start = Instant::now();
    let mut startup = Vec::new();
    let mut buffered = c.prebuffer != 0;
    let push = |out: &mut TcpStream, clock: &mut ProgramClock, b: &[u8]| -> Result<()> {
        out.write_all(b)?;
        lease.1.delivered.fetch_add(b.len() as u64, Relaxed);
        lease.1.meter.delivered(clock, b);
        c.video.fetch_add(b.len() as u64, Relaxed);
        Ok(())
    };
    while lease.valid() {
        let n = s.recv(&mut data)?;
        if !lease.valid() {
            break;
        }
        if n == 1 && data[0] == END {
            if !startup.is_empty() {
                push(sock, &mut clock, &startup)?;
            }
            break;
        }
        lease.1.meter.ingress.fetch_add(n as u64, Relaxed);
        lease.1.sample(&s);
        if buffered {
            startup.extend_from_slice(&data[..n]);
            if start.elapsed() >= D::from_millis(c.prebuffer) || startup.len() >= 4 * 1024 * 1024 {
                push(sock, &mut clock, &startup)?;
                startup.clear();
                buffered = false;
            }
        } else {
            push(sock, &mut clock, &data[..n])?;
        }
    }
    Ok(())
}
fn http_conn(c: &Arc<Lab>, mut sock: TcpStream) -> Result<()> {
    sock.set_read_timeout(Some(3 * SEC))?;
    sock.set_write_timeout(Some(DEAD))?;
    let mut buf = [0; 8192];
    let mut used = 0;
    let start = Instant::now();
    loop {
        let n = sock.read(&mut buf[used..])?;
        ensure!(n > 0 && start.elapsed() < 3 * SEC);
        used += n;
        if buf[..used].windows(4).any(|w| w == b"\r\n\r\n") {
            break;
        }
    }
    let mut headers = [httparse::EMPTY_HEADER; 40];
    let mut req = httparse::Request::new(&mut headers);
    ensure!(req.parse(&buf[..used])?.is_complete());
    let head = req.method == Some("HEAD");
    if !head && req.method != Some("GET") {
        return response(&mut sock, 405, "text/plain", b"method\n", false);
    }
    let path = req.path.unwrap_or("").split('?').next().unwrap_or("");
    match path {
        "/health" => {
            let ok = match c.health() {
                Ok(()) => true,
                Err(e) => {
                    eprintln!("SRT health check: {e:#}");
                    false
                }
            };
            return response(
                &mut sock,
                if ok { 200 } else { 502 },
                "text/plain",
                if ok {
                    b"SRT source reachable\n"
                } else {
                    b"SRT source unavailable\n"
                },
                head,
            );
        }
        "/playlist.m3u" => {
            c.refresh_receiver();
            let p = c.cat.read().unwrap().text.clone();
            if p.is_empty() {
                return response(
                    &mut sock,
                    502,
                    "text/plain",
                    b"SRT playlist unavailable\n",
                    head,
                );
            }
            let p = if c.get("lan").is_empty() {
                let local = sock.local_addr()?;
                let local = SocketAddr::new(local.ip().to_canonical(), local.port());
                receiver_list(p.as_bytes(), &format!("http://{local}"))?.text
            } else {
                p
            };
            return response(
                &mut sock,
                200,
                "audio/x-mpegurl; charset=utf-8",
                p.as_bytes(),
                head,
            );
        }
        "/epg.xml" => {
            if let Ok(b) = c.pull(GUIDE, XML) {
                return response(&mut sock, 200, "application/xml", &b, head);
            }
        }
        _ => {
            if let Some(id) = path
                .strip_prefix("/live/")
                .filter(|id| numbered_live_id(id))
            {
                if !c.cat.read().unwrap().ids.contains_key(id) {
                    c.refresh_receiver();
                }
                if c.cat.read().unwrap().ids.contains_key(id) {
                    return http_live(c, &mut sock, id, head);
                }
            }
            if let Some(id) = path.strip_prefix("/logo/").filter(|id| logo(id))
                && let Ok(b) = c.pull(id, LOGO)
                && let Some(ty) = receiver::image_type(&b)
            {
                return response(&mut sock, 200, ty, &b, head);
            }
        }
    }
    response(&mut sock, 404, "text/plain", b"404 page not found\n", head)
}

pub(super) fn run() -> Result<()> {
    checked(unsafe { srt_startup() }, "SRT startup")?;
    let mut args = HashMap::new();
    let mut it = std::env::args().skip(2);
    while let Some(key) = it.next() {
        let key = key.trim_start_matches('-');
        ensure!(
            [
                "mode",
                "listen",
                "remote",
                "lan",
                "source-playlist",
                "epg-url",
                "key",
                "stats",
                "srt-latency-ms",
                "wire",
                "prebuffer-ms"
            ]
            .contains(&key),
            "unknown experimental SRT option"
        );
        ensure!(
            args.insert(
                key.to_owned(),
                it.next().context("missing SRT option value")?
            )
            .is_none(),
            "duplicate SRT option"
        );
    }
    let val = |key: &str| args.get(key).map(String::as_str).unwrap_or("");
    let num = |key, default, min, max| -> Result<u64> {
        let n = if val(key).is_empty() {
            default
        } else {
            val(key).parse()?
        };
        ensure!((min..=max).contains(&n), "invalid {key}");
        Ok(n)
    };
    let source = match val("mode") {
        "source" => true,
        "receiver" => false,
        _ => bail!("SRT role must be source or receiver"),
    };
    let read = fs::read(val("key")).context("cannot read shared key")?;
    ensure!(read.len() == 32, "SRT key must contain exactly 32 bytes");
    let mut key = [0; 64];
    let hex = b"0123456789abcdef";
    for (i, b) in read.into_iter().enumerate() {
        key[2 * i] = hex[(b >> 4) as usize];
        key[2 * i + 1] = hex[(b & 15) as usize];
    }
    let listen: SocketAddr = val("listen")
        .parse()
        .context("SRT lab listen must be an IP:port")?;
    let c = Arc::new(Lab {
        latency: num("srt-latency-ms", 300, 20, 8000)?,
        prebuffer: num("prebuffer-ms", 0, 0, 5000)?,
        wire_mbps: num("wire", 0, 0, 65535)?,
        source,
        passphrase: key,
        args,
        cat: Default::default(),
        refreshed: Default::default(),
        active: Default::default(),
        matched: Default::default(),
        video: Default::default(),
    });
    let (gate, slots) = ch::bounded(24);
    if source {
        ensure!(
            !c.get("source-playlist").is_empty(),
            "source playlist is required"
        );
        let server = SrtSocket::listener(&c, listen)?;
        let loader = c.clone();
        thread::spawn(move || loader.refresh_source());
        Lab::start_status(c.clone());
        eprintln!("SRT source listening");
        loop {
            let s = server.accept()?;
            if gate.try_send(()).is_ok() {
                let c = c.clone();
                let slot = slots.clone();
                thread::spawn(move || {
                    if let Err(e) = source_conn(&c, s) {
                        eprintln!("SRT source session ended: {e}");
                    }
                    let _ = slot.recv();
                });
            }
        }
    } else {
        ensure!(
            !c.get("remote").is_empty(),
            "SRT source address is required"
        );
        let layer = Socket::new(
            Domain::for_address(listen),
            Type::STREAM,
            Some(Protocol::TCP),
        )?;
        layer.set_reuse_address(true)?;
        if listen.is_ipv6() {
            layer.set_only_v6(false)?;
        }
        layer.bind(&SockAddr::from(listen))?;
        layer.listen(32)?;
        let listener: TcpListener = layer.into();
        let heartbeat = c.clone();
        thread::spawn(move || {
            loop {
                if heartbeat.active.lock().unwrap().is_none() {
                    let _ = heartbeat.health();
                }
                thread::sleep(30 * SEC);
            }
        });
        Lab::start_status(c.clone());
        eprintln!("SRT receiver HTTP listening");
        for item in listener.incoming() {
            let sock = item?;
            if gate.try_send(()).is_ok() {
                let c = c.clone();
                let slot = slots.clone();
                thread::spawn(move || {
                    let _ = http_conn(&c, sock);
                    let _ = slot.recv();
                });
            }
        }
    }
    Ok(())
}
