use super::*;
use kcp::TransportStats;
use serde_json::json;

static NEXT: AtomicU64 = AtomicU64::new(1);
pub struct Meter {
    channel: Option<String>,
    start: Instant,
    id: u64,
    used: AtomicU64,
    peak: AtomicU64,
    pub ingress: AtomicU64,
    startup_started: AtomicU64,
    pub startup_bytes: AtomicU64,
    pub startup_wait_ms: AtomicU64,
    delivered: AtomicU64,
    last_write: AtomicU64,
    last_transport_progress: AtomicU64,
    max_gap: AtomicU64,
    sampled: AtomicU64,
    link: Mutex<Link>,
}
#[derive(Default, Copy, Clone)]
struct Link {
    current: TransportStats,
    datagrams: DatagramStats,
    conv: Option<u32>,
    generation: u64,
    peak_span: u32,
    peak_ooo: u32,
}
impl Meter {
    pub fn new(channel: Option<String>) -> Self {
        Self {
            channel,
            start: Instant::now(),
            id: NEXT.fetch_add(1, Relaxed),
            used: Default::default(),
            peak: Default::default(),
            ingress: Default::default(),
            startup_started: Default::default(),
            startup_bytes: Default::default(),
            startup_wait_ms: Default::default(),
            delivered: Default::default(),
            last_write: Default::default(),
            last_transport_progress: Default::default(),
            max_gap: Default::default(),
            sampled: Default::default(),
            link: Default::default(),
        }
    }
    pub fn add(&self, n: usize) {
        let n = n as u64;
        self.peak
            .fetch_max(self.used.fetch_add(n, Relaxed) + n, Relaxed);
    }
    pub fn sub(&self, n: usize) {
        self.used.fetch_sub(n as u64, Relaxed);
    }
    fn ms(&self) -> u64 {
        self.start.elapsed().as_millis() as u64
    }
    pub fn start_buffering(&self) {
        self.startup_started.store(self.ms() + 1, Relaxed);
    }
    pub fn transport_progress(&self) {
        self.last_transport_progress.store(self.ms() + 1, Relaxed);
    }
    fn transport_age(&self) -> Option<u64> {
        self.last_transport_progress
            .load(Relaxed)
            .checked_sub(1)
            .map(|at| self.ms().saturating_sub(at))
    }
    pub fn sample(&self, session: &Session) {
        let now = self.ms();
        if now < self.sampled.load(Relaxed) + 100 {
            return;
        }
        self.sampled.store(now, Relaxed);
        let t = session.k.transport_stats();
        let mut l = self.link.lock().unwrap();
        let conv = Some(session.k.conv());
        if l.conv != conv {
            l.generation += 1;
        }
        l.conv = conv;
        l.current = t;
        l.datagrams = session.datagrams();
        l.peak_span = l.peak_span.max(t.span);
        l.peak_ooo = l.peak_ooo.max(t.out_of_order);
    }
    pub fn delivered(&self, b: &[u8]) {
        let now = self.ms();
        self.delivered.fetch_add(b.len() as u64, Relaxed);
        let prev = self.last_write.swap(now, Relaxed);
        if prev > 0 {
            self.max_gap.fetch_max(now - prev, Relaxed);
        }
    }
}
#[derive(Default)]
struct Rates {
    last: Option<(Instant, (u64, u64), [u64; 3])>,
}
impl Rates {
    fn update(&mut self, id: (u64, u64), values: [u64; 3]) -> [Option<f64>; 3] {
        let now = Instant::now();
        let Some((when, prev_id, prev)) = self.last.replace((now, id, values)) else {
            return [None; 3];
        };
        if id != prev_id {
            return [None; 3];
        }
        let elapsed = now.duration_since(when).as_secs_f64();
        std::array::from_fn(|i| {
            Some((values[i].saturating_sub(prev[i]) as f64 * 8e-3 / elapsed).round() / 1000.)
        })
    }
}
fn process_cpu() -> Option<(Instant, f64)> {
    let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
    if unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut usage) } != 0 {
        return None;
    }
    let seconds = |time: libc::timeval| time.tv_sec as f64 + time.tv_usec as f64 / 1e6;
    Some((
        Instant::now(),
        seconds(usage.ru_utime) + seconds(usage.ru_stime),
    ))
}

impl Config {
    pub fn monitor(&self) {
        let p = self.get("stats");
        if p.is_empty() {
            return;
        }
        let crypto = if cfg!(target_arch = "aarch64")
            && fs::read_to_string("/proc/cpuinfo")
                .is_ok_and(|v| v.contains(" aes ") && v.contains(" pmull "))
        {
            "armv8_aes_pmull"
        } else {
            "software_or_unverified"
        };
        let source = self.get("mode") == "source";
        let mut previous_cpu = None;
        let mut rates = Rates::default();
        loop {
            let q = ACTIVE.lock().unwrap().clone();
            let cpu = process_cpu().and_then(|sample| {
                let (at, used) = previous_cpu.replace(sample)?;
                Some(
                    (1000. * (sample.1 - used) / sample.0.duration_since(at).as_secs_f64()).round()
                        / 10.,
                )
            });
            let mut status = json!({
                "cpu_pct":cpu,"version":env!("CARGO_PKG_VERSION"),"dns_queries":dns::QUERIES.load(Relaxed),"dns_recoveries":dns::RECOVERIES.load(Relaxed),"ts":SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs(),
                "pid":std::process::id(),"role":self.get("mode"),"crypto":crypto,"aes_bits":128,
                "gso":true,"gso_packets":GSO.load(Relaxed),"wire_packets":PACKETS.load(Relaxed),
                "wire_limit_mbps":self.wire_limit,"tx_batch":MAX_BATCH,"rcvwnd":kcp::WINDOW,"sndwnd":if source { kcp::WINDOW } else { kcp::RECEIVER_SEND },
                "interval_ms":kcp::INTERVAL,"min_rto_ms":kcp::min_rto_ms(),"resend":kcp::FAST_RESEND,
                "dscp":self.dscp,"rx_queue_drops":RX_QUEUE_DROPS.load(Relaxed),
                "prebuffer_ms":self.prebuffer.as_millis() as u64,"ack_liveness":true,"sample_ms":100,"capacity_mib":self.cap,
                "video_bytes":VIDEO.load(Relaxed),"wire_bytes":WIRE.load(Relaxed),"wire_drops":DROPS.load(Relaxed),
                "streaming":q.is_some(),"queue_bytes":q.as_ref().map_or(0,|m|m.used.load(Relaxed)),
                "peak_bytes":q.as_ref().map_or(0,|m|m.peak.load(Relaxed)),
            });
            {
                let active = q.as_ref();
                let activity = active.map(|m| {
                    let age = m.transport_age();
                    let rtt = m.link.lock().unwrap().current.srtt_ms;
                    (age, rtt)
                });
                status["probe"] = self.probe.lock().unwrap().status(source, activity);
            }
            if let Some(m) = q.as_ref() {
                let l = *m.link.lock().unwrap();
                let t = l.current;
                if t.min_rto_ms != 0 {
                    status["min_rto_ms"] = json!(t.min_rto_ms);
                }
                let age = m.ms();
                let read = m.ingress.load(Relaxed);
                let written = m.delivered.load(Relaxed);
                let [input, output, acked] =
                    rates.update((m.id, l.generation), [read, written, t.acked_bytes]);
                let last = m.last_write.load(Relaxed);
                let gap = if last == 0 {
                    0
                } else {
                    age.saturating_sub(last)
                };
                let startup_wait = m.startup_wait_ms.load(Relaxed);
                let startup_remaining =
                    (!self.prebuffer.is_zero() && startup_wait == 0 && written == 0)
                        .then(|| m.startup_started.load(Relaxed).checked_sub(1))
                        .flatten()
                        .map(|started| {
                            (self.prebuffer.as_millis() as u64)
                                .saturating_sub(age.saturating_sub(started))
                        });
                status["session"] = json!({
                    "id":m.id,"conversation":l.conv,"transport_generation":l.generation,"elapsed_ms":age,
                    "udp_sent":l.datagrams.sent,"udp_received":l.datagrams.received,
                    "udp_sent_bytes":l.datagrams.sent_bytes,"udp_received_bytes":l.datagrams.received_bytes,
                    "udp_send_errors":l.datagrams.lost_local,
                    "acked_bytes":t.acked_bytes,"acked_mbps":acked,
                    "startup_buffer_bytes":m.startup_bytes.load(Relaxed),
                    "startup_wait_ms":startup_wait,"startup_remaining_ms":startup_remaining,
                    "gro_packets":l.datagrams.gro_packets,
                    "transport_age_ms":m.transport_age(),"srtt_ms":t.srtt_ms,"rto_ms":t.rto_ms,
                    "timeout_retrans":t.timeout_retrans,"rtt_p999_ms":t.rtt_p999_ms,"rtt_samples":t.rtt_samples,
                    "window_span":t.span,"window_limit":t.window,
                    "window_pct":if t.window==0 {None} else {Some((t.span as f64*1000./t.window as f64).round()/10.)},
                    "peak_span":l.peak_span,"pending":t.waiting,
                    "out_of_order":t.out_of_order,"peak_out_of_order":l.peak_ooo,
                    "ingress_bytes":read,"ingress_mbps":input,"http_bytes":written,"http_mbps":output,
                    "http_gap_ms":gap,"peak_http_gap_ms":gap.max(m.max_gap.load(Relaxed)),

                });
                status["session"]["channel"] = json!(m.channel);
            }
            let line = status.to_string();
            let tmp = format!("{p}.new");
            if fs::write(&tmp, &line).is_ok() {
                let _ = fs::rename(tmp, p);
            }
            drop(q);
            thread::sleep(SEC)
        }
    }
}
