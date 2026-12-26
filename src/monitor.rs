use super::*;
use kcp::TransportStats;
use serde_json::json;

static NEXT: AtomicU64 = AtomicU64::new(1);
pub struct Meter {
    channel: Option<String>,
    pub policy: Mutex<Option<Policy>>,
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
    buffer_low: AtomicU64,
    sampled: AtomicU64,
    link: Mutex<Link>,
    clock: Mutex<Option<ClockReading>>,
}
#[derive(Default, Copy, Clone)]
struct Link {
    current: TransportStats,
    datagrams: DatagramStats,
    conv: Option<u32>,
    generation: u64,
    rate: u64,
    peak_age: u32,
    peak_span: u32,
    peak_ooo: usize,
}
impl Meter {
    pub fn new(channel: Option<String>) -> Self {
        Self {
            channel,
            policy: Default::default(),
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
            buffer_low: AtomicU64::new(u64::MAX),
            sampled: Default::default(),
            link: Default::default(),
            clock: Default::default(),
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
    pub fn queued(&self) -> u64 {
        self.used.load(Relaxed)
    }
    pub fn sample(&self, session: &Session) {
        let now = self.ms();
        if now < self.sampled.load(Relaxed) + 20 {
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
        l.rate = session.rate();
        l.peak_age = l.peak_age.max(t.oldest_ms);
        l.peak_span = l.peak_span.max(t.span);
        l.peak_ooo = l.peak_ooo.max(t.out_of_order);
    }
    #[cfg(feature = "srt-experimental")]
    pub(super) fn srt_http_metrics(&self) -> (Option<u64>, u64) {
        let now = self.ms();
        let remaining = self.clock.lock().unwrap().map(|c| c.remaining_at(now));
        (remaining, self.max_gap.load(Relaxed))
    }
    pub fn delivered(&self, clock: &mut ProgramClock, b: &[u8]) {
        let now = self.ms();
        self.delivered.fetch_add(b.len() as u64, Relaxed);
        let prev = self.last_write.swap(now, Relaxed);
        if prev > 0 {
            self.max_gap.fetch_max(now - prev, Relaxed);
        }
        // Record the trough before fresh bytes replenish the estimate.
        if self.startup_bytes.load(Relaxed) == 0
            && let Some(p) = clock.reading()
        {
            self.buffer_low.fetch_min(p.remaining_at(now), Relaxed);
        }
        if clock.feed(b, now) {
            *self.clock.lock().unwrap() = clock.reading();
        }
    }
}

// PCR base is a 33-bit 90 kHz clock. Only inspect TS headers after HTTP writes.
// Never copy an entire HTTP chunk or change the stream to insert timestamps.
#[derive(Default)]
pub struct ProgramClock {
    tail: Vec<u8>,
    search: Vec<u8>,
    synced: bool,
    reference: Option<Reference>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ClockReading {
    at_ms: u64,
    lag_ms: u64,
    lead_ms: u64,
    pid: u16,
}
impl ClockReading {
    fn remaining_at(self, now: u64) -> u64 {
        self.lead_ms.saturating_sub(now.saturating_sub(self.at_ms))
    }
}

struct Reference {
    pid: u16,
    first_ms: u64,
    last_ms: u64,
    last_pcr: u64,
    ticks: u64,
    lead_ticks: u64,
}
impl ProgramClock {
    fn reading(&self) -> Option<ClockReading> {
        let r = self.reference.as_ref()?;
        if r.ticks == 0 {
            return None;
        }
        Some(ClockReading {
            at_ms: r.last_ms,
            lag_ms: (r.last_ms - r.first_ms).saturating_sub(r.ticks / 90),
            lead_ms: r.lead_ticks / 90,
            pid: r.pid,
        })
    }
    fn packet(reference: &mut Option<Reference>, b: &[u8], now: u64) -> bool {
        if b[1] & 0x80 != 0 || b[3] & 0x20 == 0 || !(1..=183).contains(&b[4]) {
            return false;
        }
        let pid = u16::from_be_bytes([b[1] & 31, b[2]]);
        if pid == 8191 {
            return false;
        }
        let mut reset = false;
        if let Some(r) = reference.as_ref() {
            if r.pid != pid && now - r.last_ms < 2000 {
                return false;
            }
            if b[5] & 0x80 != 0 && pid == r.pid {
                *reference = None;
                reset = true;
            }
        }
        if b[4] < 7 || b[5] & 0x10 == 0 || b[10] & 0x7e != 0x7e {
            return reset;
        }
        let pcr =
            ((u32::from_be_bytes([b[6], b[7], b[8], b[9]]) as u64) << 1) | (b[10] >> 7) as u64;
        if let Some(r) = reference.as_mut() {
            let delta = pcr.wrapping_sub(r.last_pcr) & ((1 << 33) - 1);
            if pid == r.pid && delta <= 90000 * 5 {
                let elapsed = now - r.last_ms;
                // Model 1x playback against delivered PCR time. After a
                // prolonged HTTP gap, start the estimate at the new clock.
                r.lead_ticks = if elapsed >= 3000 {
                    0
                } else {
                    (r.lead_ticks + delta).saturating_sub(elapsed * 90)
                };
                r.last_ms = now;
                r.last_pcr = pcr;
                r.ticks += delta;
                return true;
            }
        }
        *reference = Some(Reference {
            pid,
            first_ms: now,
            last_ms: now,
            last_pcr: pcr,
            ticks: 0,
            lead_ticks: 0,
        });
        true
    }
    fn feed(&mut self, mut b: &[u8], now: u64) -> bool {
        // Assemble enough header bytes to establish sync even with short reads.
        let mut changed = false;
        while !self.synced && (!self.search.is_empty() || b.len() < 564) {
            let n = (564 - self.search.len()).min(b.len());
            self.search.extend_from_slice(&b[..n]);
            if self.search.len() < 564 {
                return changed;
            }
            let search = std::mem::take(&mut self.search);
            changed |= self.parse(&search, now);
            b = &b[n..];
        }
        changed | self.parse(b, now)
    }
    fn parse(&mut self, mut b: &[u8], now: u64) -> bool {
        let mut changed = false;
        if !self.tail.is_empty() {
            let n = (188 - self.tail.len()).min(b.len());
            self.tail.extend_from_slice(&b[..n]);
            if self.tail.len() < 188 {
                return false;
            }
            changed |= Self::packet(&mut self.reference, &self.tail, now);
            b = &b[n..];
            self.tail.clear();
        }
        while !b.is_empty() {
            if !self.synced || b[0] != 0x47 {
                self.synced = false;
                let Some(i) = (0..b.len().saturating_sub(376))
                    .find(|&i| b[i] == 0x47 && b[i + 188] == 0x47 && b[i + 376] == 0x47)
                else {
                    self.search
                        .extend_from_slice(&b[b.len().saturating_sub(376)..]);
                    break;
                };
                b = &b[i..];
                self.synced = true;
            }
            if b.len() < 188 {
                self.tail.extend_from_slice(b);
                break;
            }
            if b[3] & 0x20 != 0 {
                changed |= Self::packet(&mut self.reference, b, now);
            }
            b = &b[188..];
        }
        changed
    }
}

#[derive(Default)]
struct Rates {
    last: Option<(Instant, (u64, u64), [u64; 4])>,
}
impl Rates {
    fn update(&mut self, id: (u64, u64), values: [u64; 4]) -> [Option<f64>; 4] {
        let now = Instant::now();
        let Some((when, prev_id, prev)) = self.last.replace((now, id, values)) else {
            return [None; 4];
        };
        if id != prev_id {
            return [None; 4];
        }
        let elapsed = now.duration_since(when).as_secs_f64();
        std::array::from_fn(|i| {
            Some((values[i].saturating_sub(prev[i]) as f64 * 8e-3 / elapsed).round() / 1000.)
        })
    }
}
fn history(path: &str, line: &str) -> io::Result<()> {
    if fs::metadata(path).is_ok_and(|m| m.len() >= 1024 * 1024) {
        fs::rename(path, format!("{path}.1"))?;
    }
    writeln!(
        fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)?,
        "{line}"
    )
}
pub(super) fn process_cpu() -> Option<(Instant, f64)> {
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
        let retune = (source && self.auto_tune).then(|| {
            let path =
                std::path::Path::new(p).with_file_name(format!("retune.{}", std::process::id()));
            // A stale request must not survive PID reuse.
            let _ = fs::remove_file(&path);
            path
        });
        let mut previous_cpu = None;
        let mut rates = Rates::default();
        let mut previous_buffer_low = None;
        loop {
            let q = ACTIVE.lock().unwrap().clone();
            let active = q.as_ref().and_then(|m| *m.policy.lock().unwrap());
            let configured = self.policy();
            let effective = active.unwrap_or(configured);
            let t = if !source && self.auto {
                effective.for_receiver()
            } else {
                effective
            };
            let cpu = process_cpu().and_then(|sample| {
                let (at, used) = previous_cpu.replace(sample)?;
                Some(
                    (1000. * (sample.1 - used) / sample.0.duration_since(at).as_secs_f64()).round()
                        / 10.,
                )
            });
            let mut status = json!({
                "cpu_pct":cpu,"version":env!("CARGO_PKG_VERSION"),"dns_queries":dns::QUERIES.load(Relaxed),"dns_recoveries":dns::RECOVERIES.load(Relaxed),"ts":SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs(),
                "pid":std::process::id(),"role":self.get("mode"),"crypto":crypto,"aes_bits":self.bits,
                "gso":self.gso,"gso_packets":GSO.load(Relaxed),"wire_packets":PACKETS.load(Relaxed),
                "tx_batch":self.batch,"smooth_pacing":self.smooth,"adaptive_wire":self.adaptive,
                "wire_limit_mbps":self.effective_wire(),"wire_configured_mbps":self.wire_configured,"dscp":self.dscp,"rx_queue_drops":RX_QUEUE_DROPS.load(Relaxed),
                "prebuffer_ms":self.prebuffer.as_millis() as u64,"ack_liveness":self.ack_liveness,"collect_ms":self.collect_ms,"capacity_mib":self.cap,
                "video_bytes":VIDEO.load(Relaxed),"wire_bytes":WIRE.load(Relaxed),"wire_drops":DROPS.load(Relaxed),
                "streaming":q.is_some(),"queue_bytes":q.as_ref().map_or(0,|m|m.used.load(Relaxed)),
                "peak_bytes":q.as_ref().map_or(0,|m|m.peak.load(Relaxed)),
                "sndwnd":t.snd,"rcvwnd":t.rcv,"resend":t.resend,"min_rto_ms":t.min_rto,
                "interval_ms":t.interval.max(10),"fec_data":t.data,"fec_parity":t.parity,
            });
            if source {
                let mut tuning = self.tune.lock().unwrap();
                if retune
                    .as_ref()
                    .is_some_and(|path| fs::remove_file(path).is_ok())
                {
                    tuning.queue_retune();
                    eprintln!("tune manual request queued");
                }
                status["tune"] = tuning.status(self.auto_tune);
            }
            if self.auto {
                let cache = self.policy.lock().unwrap();
                let synced = source || cache.value.is_some();
                status["policy"] = json!({
                    "state":if cache.invalid {"invalid"}else if !synced {"waiting"}else if active.is_some_and(|p|p!=configured) {"next"}else {"synced"},
                    "configured":synced.then(||configured.status()),
                    "active":active.map(Policy::status),
                    "full":cache.full,"matched":cache.matched
                });
            }
            if self.probing {
                let active = q.as_ref().filter(|_| self.ack_liveness);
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
                let age = m.ms();
                let read = m.ingress.load(Relaxed);
                let written = m.delivered.load(Relaxed);
                let [input, output, retx, acked] = rates.update(
                    (m.id, l.generation),
                    [read, written, t.retx_bytes, t.acked_bytes],
                );
                let last = m.last_write.load(Relaxed);
                let gap = if last == 0 {
                    0
                } else {
                    age.saturating_sub(last)
                };
                let pcr = m
                    .clock
                    .lock()
                    .unwrap()
                    .filter(|p| last.saturating_sub(p.at_ms) < 2000);
                let estimate = pcr.map(|p| p.remaining_at(age));
                let trough = m.buffer_low.swap(u64::MAX, Relaxed);
                let estimate_low = estimate.map(|current| {
                    let low = current.min(trough);
                    let session_id = (m.id, l.generation);
                    previous_buffer_low
                        .replace((session_id, low))
                        .filter(|(old_id, _)| *old_id == session_id)
                        .map_or(low, |(_, old_low)| old_low.min(low))
                });
                if estimate.is_none() {
                    previous_buffer_low = None;
                }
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
                    "udp_send_errors":l.datagrams.lost_local,"pace_mbps":l.rate,
                    "acked_bytes":t.acked_bytes,"acked_mbps":acked,
                    "startup_buffer_bytes":m.startup_bytes.load(Relaxed),
                    "startup_wait_ms":startup_wait,"startup_remaining_ms":startup_remaining,
                    "estimated_buffer_ms":estimate,"estimated_buffer_low_ms":estimate_low,
                    "transport_age_ms":m.transport_age(),"srtt_ms":t.srtt_ms,"rto_ms":t.rto_ms,
                    "fast_retrans":t.fast,"timeout_retrans":t.timeout,"retrans_bytes":t.retx_bytes,
                    "retrans_mbps":retx,"window_span":t.span,"window_limit":t.window,
                    "window_pct":if t.window==0 {None} else {Some((t.span as f64*1000./t.window as f64).round()/10.)},
                    "peak_span":l.peak_span,"pending":t.waiting,"oldest_ms":t.oldest_ms,
                    "peak_oldest_ms":l.peak_age,"out_of_order":t.out_of_order,"peak_out_of_order":l.peak_ooo,
                    "ingress_bytes":read,"ingress_mbps":input,"http_bytes":written,"http_mbps":output,
                    "http_gap_ms":gap,"peak_http_gap_ms":gap.max(m.max_gap.load(Relaxed)),
                    "pcr_pid":pcr.map(|p|p.pid),"pcr_lag_ms":pcr.map(|p|p.lag_ms+gap)
                });
                status["session"]["channel"] = json!(m.channel);
            }
            let line = status.to_string();
            let tmp = format!("{p}.new");
            if fs::write(&tmp, &line).is_ok() {
                let _ = fs::rename(tmp, p);
            }
            let path = self.get("history");
            if q.is_some() && !path.is_empty() {
                let _ = history(path, &line);
            }
            drop(q);
            thread::sleep(SEC)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn packet(pcr: u64) -> [u8; 188] {
        let mut b = [0xff; 188];
        b[..6].copy_from_slice(&[0x47, 0x01, 1, 0x30, 7, 0x10]);
        b[6..10].copy_from_slice(&((pcr >> 1) as u32).to_be_bytes());
        b[10] = 0x7e | ((pcr as u8 & 1) << 7);
        b[11] = 0;
        b
    }
    #[test]
    fn pcr_wrap_stall_catchup_discontinuity() {
        let mut c = ProgramClock::default();
        let first = packet((1 << 33) - 9000);
        let mut data = vec![2, 3, 4];
        data.extend(first.repeat(3));
        for b in data.chunks(53) {
            c.feed(b, 10);
        }
        assert_eq!(c.reading(), None);
        c.feed(&packet(0), 510);
        assert_eq!(c.reading().map(|p| p.lag_ms), Some(400));
        c.feed(&packet(45000), 610);
        assert_eq!(c.reading().map(|p| p.lag_ms), Some(0));
        let p = c.reading().unwrap();
        assert_eq!(p.remaining_at(610), 400);
        assert_eq!(p.remaining_at(910), 100);
        assert_eq!(p.remaining_at(1100), 0);
        c.feed(&packet(49500), 661);
        assert_eq!(c.reading().unwrap().remaining_at(661), 399);
        let mut reset = packet(54000);
        reset[5] |= 128;
        c.feed(&reset, 1000);
        assert_eq!(c.reading(), None);
    }
    #[test]
    fn retransmit_age_and_counts() {
        let mut k = kcp::Kcp::new_stream(42, Vec::<u8>::new());
        k.set_wndsize(1536, 1536);
        k.set_nodelay(true, 8, 3, true);
        k.set_rx_minrto(70);
        k.update(0).unwrap();
        for _ in 0..4 {
            k.send(&[0; 100]).unwrap();
            k.flush().unwrap();
        }
        k.update(10).unwrap();
        for sn in 1u32..=3 {
            let mut ack = [0u8; 24];
            ack[0] = 42;
            ack[4] = 82;
            ack[6..8].copy_from_slice(&1536u16.to_le_bytes());
            ack[12..16].copy_from_slice(&sn.to_le_bytes());
            k.input(&ack).unwrap();
        }
        k.flush().unwrap();
        let t = k.transport_stats();
        assert_eq!(
            (t.span, t.window, t.waiting, t.fast, t.timeout, t.retx_bytes),
            (4, 1536, 1, 1, 0, 124)
        );
        assert_eq!((t.srtt_ms, t.rto_ms), (10, 70));
        k.update(220).unwrap();
        let t = k.transport_stats();
        assert_eq!(
            (t.oldest_ms, t.fast, t.timeout, t.retx_bytes),
            (220, 1, 1, 248)
        );
        assert_eq!(t.acked_bytes, 300);
        let mut ack = [0u8; 24];
        ack[0] = 42;
        ack[4] = 82;
        ack[6..8].copy_from_slice(&1536u16.to_le_bytes());
        ack[12..16].copy_from_slice(&3u32.to_le_bytes());
        k.input(&ack).unwrap(); // Duplicate selective ACK.
        assert_eq!(k.transport_stats().acked_bytes, 300);
        ack[16..20].copy_from_slice(&4u32.to_le_bytes());
        k.input(&ack).unwrap(); // UNA confirms the remaining 100 bytes once.
        k.input(&ack).unwrap();
        assert_eq!(k.transport_stats().acked_bytes, 400);
    }
}
