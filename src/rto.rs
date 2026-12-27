//! Sender-side ACK delay tail, independent of KCP's own SRTT estimator.
use super::{D, Instant, IpAddr, Mutex, kcp};
use std::collections::VecDeque;

const COLD_MS: u32 = 70;
const WINDOW_MS: u32 = 30_000;
const PER_MILLE: usize = 1_000;
const REUSE: D = D::from_secs(120);
static LAST: Mutex<Option<(IpAddr, Instant, u32)>> = Mutex::new(None);

pub struct Tail {
    peer: IpAddr,
    samples: VecDeque<(u32, u32)>,
    updated: u32,
    floor: u32,
    pub p999: Option<u32>,
}
impl Tail {
    pub fn new(peer: IpAddr) -> Self {
        let floor = LAST
            .lock()
            .unwrap()
            .filter(|(addr, when, _)| *addr == peer && when.elapsed() < REUSE)
            .map_or(COLD_MS, |(_, _, value)| value);
        Self {
            peer,
            samples: VecDeque::with_capacity((WINDOW_MS / kcp::INTERVAL + 1) as usize),
            updated: 0,
            floor,
            p999: None,
        }
    }
    pub fn floor(&self) -> u32 {
        self.floor
    }
    pub fn count(&self) -> usize {
        self.samples.len()
    }
    pub fn observe(&mut self, now: u32, delay: u32) -> Option<u32> {
        // KCP time wraps every ~49 days. Group nearby ACKs into one sample.
        while self
            .samples
            .front()
            .is_some_and(|&(at, _)| now.wrapping_sub(at) >= WINDOW_MS)
        {
            self.samples.pop_front();
        }
        if let Some((at, peak)) = self.samples.back_mut()
            && now.wrapping_sub(*at) < kcp::INTERVAL
        {
            *peak = (*peak).max(delay);
            return None;
        }
        self.samples.push_back((now, delay));
        if now.wrapping_sub(self.updated) < 1000 {
            return None;
        }
        self.updated = now;
        if self.samples.len() < PER_MILLE {
            self.p999 = None;
            return None;
        }
        // Nearest-rank P99.9. The window is bounded by the KCP tick rate.
        let mut values: Vec<_> = self.samples.iter().map(|&(_, ms)| ms).collect();
        let rank = values.len() - 1 - values.len() / PER_MILLE;
        let tail = *values.select_nth_unstable(rank).1;
        self.p999 = Some(tail);
        let target = (tail + kcp::INTERVAL).max(kcp::min_rto_ms());
        // Raise promptly, decay by at most 1 ms per evaluation.
        self.floor = target.max(self.floor.saturating_sub(1));
        *LAST.lock().unwrap() = Some((self.peer, Instant::now(), self.floor));
        Some(self.floor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tail_peak_decay_expiry_and_wrap() {
        let ip: IpAddr = "192.0.2.7".parse().unwrap();
        let mut t = Tail::new(ip);
        assert_eq!(t.floor(), 70);
        for n in 0..1000 {
            t.observe(n * 10, 21);
            t.observe(
                n * 10 + 1,
                if n == 40 {
                    110
                } else if n == 50 {
                    85
                } else {
                    24
                },
            );
        }
        assert_eq!(t.count(), 1000);
        assert_eq!(t.observe(10000, 22), Some(95));
        assert_eq!(t.p999, Some(85));
        assert_eq!(Tail::new(ip).floor(), 95);
        assert_eq!(Tail::new("192.0.2.8".parse().unwrap()).floor(), 70);
        for n in 1001..=4000 {
            t.observe(n * 10, 20);
        }
        assert_eq!(t.count(), 3000);
        assert_eq!(t.p999, Some(20));
        assert!(t.floor() < 95 && t.floor() >= 65);
        for n in 4001..=11000 {
            t.observe(n * 10, 15);
        }
        assert_eq!(t.floor(), kcp::min_rto_ms());
        t.observe(u32::MAX - 5, 20);
        t.observe(8, 24);
        assert_eq!(t.count(), 2);
    }
}
