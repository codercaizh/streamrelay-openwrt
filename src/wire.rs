use super::*;
use reed_solomon_erasure::galois_8::ReedSolomon as RS;
use ring::rand::{SecureRandom, SystemRandom};
pub struct Pace {
    next: Instant,
    rate: u64,
    burst: D,
}
impl Pace {
    pub fn new(rate: u64, burst: u64) -> Self {
        Self {
            next: Instant::now(),
            rate,
            burst: D::from_nanos(burst * 8000 / rate),
        }
    }
    pub fn wait(&mut self, n: usize) {
        let cost = D::from_nanos(n as u64 * 8000 / self.rate);
        let now = Instant::now();
        self.next = self.next.max(now) + cost;
        if self.next > now + self.burst {
            thread::sleep(self.next - now - cost);
        }
    }
}
// Spend at most one batch of credit after idle. Charge before sending so a
// delayed wakeup cannot create an additional burst.
pub struct BatchPace {
    last: Instant,
    credit: u64,
}
impl BatchPace {
    pub fn new() -> Self {
        Self {
            last: Instant::now(),
            credit: u64::MAX,
        }
    }

    pub(super) fn wait(&mut self, bytes: usize, mbps: u64, max_bytes: usize) {
        // Credit units are bit nanoseconds per microsecond, i.e. bytes × 8000.
        let now = Instant::now();
        let cap = max_bytes as u64 * 8000;
        let accrued = now.duration_since(self.last).as_nanos().min(cap as u128) as u64;
        self.credit = (self.credit.min(cap) + accrued * mbps).min(cap);
        let cost = bytes as u64 * 8000;
        let deficit = cost.saturating_sub(self.credit);
        self.credit = self.credit.saturating_sub(cost);
        if deficit != 0 {
            let delay = D::from_nanos(deficit.div_ceil(mbps));
            let deadline = now + delay;
            while let Some(left) = deadline.checked_duration_since(Instant::now()) {
                thread::sleep(left);
            }
            self.last = deadline;
        } else {
            self.last = now;
        }
    }
}

pub fn mark_socket(c: C, udp: &UdpSocket) -> io::Result<()> {
    if c.dscp == 0 {
        return Ok(());
    }
    use std::os::fd::AsRawFd;
    let traffic_class = libc::c_int::from(c.dscp) << 2;
    let (level, option) = if udp.local_addr()?.is_ipv4() {
        (libc::IPPROTO_IP, libc::IP_TOS)
    } else {
        (libc::IPPROTO_IPV6, libc::IPV6_TCLASS)
    };
    let result = unsafe {
        libc::setsockopt(
            udp.as_raw_fd(),
            level,
            option,
            (&traffic_class as *const libc::c_int).cast(),
            std::mem::size_of_val(&traffic_class) as libc::socklen_t,
        )
    };
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[derive(Default, Clone, Copy)]
pub struct DatagramStats {
    pub sent: u64,
    pub received: u64,
    pub lost_local: u64,
    pub sent_bytes: u64,
    pub received_bytes: u64,
}

pub fn open<'a>(c: C, b: &'a mut [u8]) -> Option<&'a mut [u8]> {
    if b.len() < 36 {
        return None;
    }
    let (nonce, body) = b.split_at_mut(12);
    c.rx_key
        .open_in_place(
            aead::Nonce::try_assume_unique_for_key(nonce).ok()?,
            aead::Aad::empty(),
            body,
        )
        .ok()
}
pub fn payload(p: &[u8]) -> Option<&[u8]> {
    match p.get(4..6)? {
        [241, 0] => shard(&p[6..]),
        [242, 0] => None,
        _ => Some(p),
    }
    .filter(|v| v.len() >= 24)
}
fn shard(b: &[u8]) -> Option<&[u8]> {
    b.get(2..u16::from_le_bytes(b.get(..2)?.try_into().ok()?) as usize)
}
const MAX_BATCH: usize = 8;
struct Tx {
    c: C,
    udp: Arc<UdpSocket>,
    dst: Option<Reply>,
    ip_overhead: usize,
    rng: SystemRandom,
    random: [[u8; 12]; 32],
    remaining: usize,
    slots: Box<[[u8; 1500]; MAX_BATCH]>,
    lens: [usize; MAX_BATCH],
    used: usize,
    stats: DatagramStats,
    pace: Option<BatchPace>,
    uncapped_probe: bool,
    rate: u64,
    #[cfg(target_os = "linux")]
    gso: bool,
}
impl Tx {
    fn packet(&mut self, head: Option<(u32, u8)>, body: &[u8]) -> io::Result<()> {
        if self.remaining == 0 {
            self.rng
                .fill(self.random.as_flattened_mut())
                .map_err(|_| io::Error::other("rng"))?;
            self.remaining = self.random.len();
        }
        self.remaining -= 1;
        let nonce = self.random[self.remaining];
        let b = &mut self.slots[self.used];
        b[..12].copy_from_slice(&nonce);
        let off = if let Some((seq, t)) = head {
            b[12..16].copy_from_slice(&seq.to_le_bytes());
            b[16] = t;
            b[17] = 0;
            18
        } else {
            12
        };
        let end = off + body.len();
        b[off..end].copy_from_slice(body);
        let tag = self
            .c
            .tx_key
            .seal_in_place_separate_tag(
                aead::Nonce::assume_unique_for_key(nonce),
                aead::Aad::empty(),
                &mut b[12..end],
            )
            .map_err(|_| io::Error::other("seal"))?;
        b[end..end + 16].copy_from_slice(tag.as_ref());
        if self.dst.is_none() {
            let cost = end + 16 + self.ip_overhead;
            let result = self.udp.send(&b[..end + 16]);
            self.record(
                u64::from(result.is_ok()),
                u64::from(result.is_err()),
                if result.is_ok() { cost } else { 0 },
            );
            result?;
            return Ok(());
        }
        self.lens[self.used] = end + 16;
        self.used += 1;
        if self.used == self.c.batch {
            self.flush_batch()
        }
        Ok(())
    }
    #[cfg(target_os = "linux")]
    fn send_linux(&mut self, dst: Reply, n: usize) -> usize {
        use std::os::fd::AsRawFd;
        if n < 2 {
            return 0;
        }
        let addr = socket2::SockAddr::from(dst.peer);
        let fd = self.udp.as_raw_fd();
        let mut iov: [libc::iovec; MAX_BATCH] = std::array::from_fn(|i| libc::iovec {
            iov_base: self.slots[i].as_mut_ptr().cast(),
            iov_len: self.lens[i],
        });
        // Linux UDP_SEGMENT accepts equal-sized datagrams followed by one
        // possibly shorter datagram. Each has its own nonce and GCM tag.
        let size = self.lens[0];
        if self.gso && self.lens[n - 1] <= size && self.lens[1..n - 1].iter().all(|&x| x == size) {
            let mut control = reply::Control::new(dst, Some(size as u16));
            let done = unsafe {
                let mut h: libc::msghdr = std::mem::zeroed();
                h.msg_name = addr.as_ptr().cast_mut().cast();
                h.msg_namelen = addr.len();
                h.msg_iov = iov.as_mut_ptr();
                h.msg_iovlen = n as _;
                control.attach(&mut h);
                libc::sendmsg(fd, &h, 0)
            };
            if done >= 0 {
                GSO.fetch_add(n as u64, Relaxed);
                return n;
            }
            // Some OpenWrt kernels or routes do not support segmentation.
            self.gso = false;
        }
        let mut msgs: [libc::mmsghdr; MAX_BATCH] = unsafe { std::mem::zeroed() };
        let mut control = reply::Control::new(dst, None);
        for i in 0..n {
            let h = &mut msgs[i].msg_hdr;
            control.attach(h);
            h.msg_name = addr.as_ptr().cast_mut().cast();
            h.msg_namelen = addr.len();
            h.msg_iov = &mut iov[i];
            h.msg_iovlen = 1;
        }
        // Each descriptor points into fixed arrays until the syscall completes.
        let done = unsafe { libc::sendmmsg(fd, msgs.as_mut_ptr(), n as _, 0) };
        done.max(0) as usize
    }

    fn flush_batch(&mut self) {
        let n = std::mem::take(&mut self.used);
        if n == 0 {
            return;
        }
        let dst = self.dst.unwrap();
        let overhead = self.ip_overhead;
        let cost = self.lens[..n].iter().sum::<usize>() + n * overhead;
        if !self.uncapped_probe {
            if let Some(pace) = &mut self.pace {
                pace.wait(cost, self.rate, self.c.batch * 1548);
            }
            if self.c.smooth {
                self.c.smooth_wire.lock().unwrap().wait(
                    cost,
                    self.c.wire_limit,
                    self.c.batch * 1548,
                );
            } else {
                self.c.wire.lock().unwrap().wait(cost);
            }
        }
        #[cfg(target_os = "linux")]
        let sent = self.send_linux(dst, n);
        #[cfg(not(target_os = "linux"))]
        let sent = 0;
        let mut failed = 0;
        // Unsent suffix only, also covers unsupported sendmmsg.
        let mut bytes = cost;
        for i in sent..n {
            if dst.send(&self.udp, &self.slots[i][..self.lens[i]]).is_err() {
                bytes -= self.lens[i] + overhead;
                failed += 1;
            }
        }
        self.record(n as u64 - failed, failed, bytes);
    }

    fn record(&mut self, sent: u64, failed: u64, bytes: usize) {
        self.stats.sent += sent;
        self.stats.lost_local += failed;
        self.stats.sent_bytes += bytes as u64;
        PACKETS.fetch_add(sent, Relaxed);
        DROPS.fetch_add(failed, Relaxed);
        WIRE.fetch_add(bytes as u64, Relaxed);
    }
}

pub struct Output {
    data: usize,
    tx: Tx,
    seq: u32,
    rs: Option<Arc<RS>>,
    shards: Vec<Vec<u8>>,
}
impl Write for Output {
    fn flush(&mut self) -> io::Result<()> {
        self.tx.flush_batch();
        Ok(())
    }
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        let Some(rs) = &self.rs else {
            self.tx.packet(None, b)?;
            return Ok(b.len());
        };
        let i = self.seq as usize % self.shards.len();
        let slot = &mut self.shards[i];
        slot.clear();
        slot.extend_from_slice(&((b.len() + 2) as u16).to_le_bytes());
        slot.extend_from_slice(b);
        self.tx.packet(Some((self.seq, 241)), slot)?;
        self.seq += 1;
        if i + 1 == self.data {
            let n = self.shards[..=i].iter().map(Vec::len).max().unwrap();
            for s in &mut self.shards {
                s.resize(n, 0)
            }
            rs.encode(&mut self.shards).map_err(io::Error::other)?;
            for s in &self.shards[i + 1..] {
                self.tx.packet(Some((self.seq, 242)), s)?;
                self.seq += 1;
            }
            if self.seq > u32::MAX - self.shards.len() as u32 {
                self.seq = 0
            }
        }
        Ok(b.len())
    }
}
type Group = (u32, Vec<Option<Vec<u8>>>);
pub struct Session {
    pub k: kcp::Kcp<Output>,
    start: Instant,
    rs: Option<Arc<RS>>,
    groups: HashMap<u32, Group>,
    pub c: C,
    pub policy: Policy,
    ceiling: u64,
}
impl Session {
    pub fn new(
        c: C,
        udp: Arc<UdpSocket>,
        dst: Option<Reply>,
        conv: u32,
        policy: Policy,
    ) -> Result<Self> {
        let cfg = if dst.is_none() && c.auto {
            policy.for_receiver()
        } else {
            policy
        };
        let rs = if cfg.data > 0 {
            Some(Arc::new(RS::new(cfg.data, cfg.parity)?))
        } else {
            None
        };
        let out = Output {
            data: cfg.data,
            tx: Tx {
                c,
                ip_overhead: if udp.local_addr()?.is_ipv4() { 28 } else { 48 },
                udp,
                dst,
                rng: SystemRandom::new(),
                random: [[0; 12]; 32],
                remaining: 0,
                slots: Box::new([[0; 1500]; MAX_BATCH]),
                lens: [0; MAX_BATCH],
                used: 0,
                stats: DatagramStats::default(),
                pace: None,
                uncapped_probe: false,
                rate: c.wire_limit,
                #[cfg(target_os = "linux")]
                gso: c.gso,
            },
            seq: 0,
            rs: rs.clone(),
            shards: vec![vec![]; cfg.data + cfg.parity],
        };
        let mut k = kcp::Kcp::new_stream(conv, out);
        k.set_mtu(cfg.mtu - 28 - if cfg.data > 0 { 8 } else { 0 })?;
        k.set_wndsize(cfg.snd, cfg.rcv);
        k.set_nodelay(cfg.nd, cfg.interval as _, cfg.resend, cfg.nc);
        k.set_rx_minrto(cfg.min_rto);
        k.update(0)?;
        Ok(Self {
            k,
            policy,
            ceiling: c.wire_limit,
            start: Instant::now(),
            rs,
            groups: HashMap::new(),
            c,
        })
    }
    pub fn tick(&mut self) -> Result<()> {
        self.k.update(self.start.elapsed().as_millis() as u32)?;
        Ok(())
    }
    pub fn send(&mut self, b: &[u8]) -> Result<()> {
        self.k.send(b)?;
        self.k.flush()?;
        Ok(())
    }
    pub fn limit(&mut self, rate: u64) {
        let rate = rate.clamp(crate::tune::MIN_UPLINK, self.ceiling);
        let tx = &mut self.k.output_mut().tx;
        tx.rate = rate;
        if rate < self.c.wire_limit {
            tx.pace.get_or_insert_with(BatchPace::new);
        } else {
            tx.pace = None;
        }
    }

    pub fn disable_pacing_for_probe(&mut self) {
        self.k.output_mut().tx.uncapped_probe = true;
    }

    pub fn set_wire_ceiling(&mut self, rate: u64) {
        self.ceiling = rate.min(self.c.wire_limit);
        self.limit(self.ceiling);
    }
    pub fn wire_ceiling(&self) -> u64 {
        self.ceiling
    }

    pub fn datagrams(&self) -> DatagramStats {
        self.k.output().tx.stats
    }

    pub fn rate(&self) -> u64 {
        self.k.output().tx.rate
    }

    pub fn input(&mut self, p: &[u8]) {
        if let Some(body) = payload(p) {
            if self.k.input(body).is_err() {
                return;
            }
        }
        let tx = &mut self.k.output_mut().tx;
        tx.stats.received += 1;
        tx.stats.received_bytes += (p.len() + 28 + tx.ip_overhead) as u64;
        let Some(rs) = &self.rs else { return };
        if !matches!(p.get(4..6), Some([241 | 242, 0])) {
            return;
        }
        let seq = u32::from_le_bytes(p[..4].try_into().unwrap());
        let size = (self.policy.data + self.policy.parity) as u32;
        let group = seq / size;
        let i = (seq % size) as usize;
        if (i < self.policy.data) != (p[4] == 241) {
            return;
        }
        let (id, parts) = self
            .groups
            .entry(group % 32)
            .or_insert_with(|| (group, vec![None; size as usize]));
        if *id != group {
            *id = group;
            parts.clear();
            parts.resize(size as usize, None)
        }
        if parts.is_empty() || parts[i].is_some() {
            return;
        }
        parts[i] = Some(p[6..].to_vec());
        if parts.iter().flatten().count() < self.policy.data {
            return;
        }
        let missing: Vec<_> = (0..self.policy.data)
            .filter(|&j| parts[j].is_none())
            .collect();
        if !missing.is_empty() {
            let n = parts.iter().flatten().map(Vec::len).max().unwrap();
            for v in parts.iter_mut().flatten() {
                v.resize(n, 0)
            }
            if rs.reconstruct_data(&mut *parts).is_ok() {
                for j in missing {
                    if let Some(b) = parts[j].as_deref().and_then(shard) {
                        let _ = self.k.input(b);
                    }
                }
            }
        }
        parts.clear();
    }
}
