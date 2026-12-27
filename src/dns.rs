use super::*;
use ring::rand::{SecureRandom, SystemRandom};
use simple_dns::{
    CLASS, Name, Packet, PacketFlag as Flag, QCLASS, Question, RCODE, TYPE, rdata::RData,
};

pub fn domain(remote: &str) -> Option<(&str, u16)> {
    if remote.parse::<SocketAddr>().is_ok() {
        return None;
    }
    let (host, port) = remote.rsplit_once(':')?;
    let host = host.trim_end_matches('.');
    if host.is_empty()
        || host.parse::<IpAddr>().is_ok()
        || !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
    {
        return None;
    }
    Some((host, port.parse().ok()?))
}

fn resolve_system(remote: &str) -> Vec<SocketAddr> {
    let Ok(addresses) = remote.to_socket_addrs() else {
        return Vec::new();
    };
    let (v6, v4): (Vec<_>, Vec<_>) = addresses.partition(SocketAddr::is_ipv6);
    v6.iter()
        .take(1)
        .chain(v4.iter().take(1))
        .chain(v6.iter().skip(1))
        .chain(v4.iter().skip(1))
        .copied()
        .take(3)
        .collect()
}

// One remote per process. Only pin endpoints after an authenticated reply.
pub static PIN: Mutex<Option<(Instant, SocketAddr)>> = Mutex::new(None);
type Answer = (Vec<SocketAddr>, bool);
#[derive(Default)]
struct Lookup {
    last: Option<(Instant, Vec<SocketAddr>)>,
    waiters: Vec<ch::Sender<Answer>>,
}
// Each process has exactly one configured remote. Coalesce concurrent
// requests separately so a slow resolver never holds up the other one.
static LOOKUPS: std::sync::LazyLock<[Mutex<Lookup>; 2]> =
    std::sync::LazyLock::new(Default::default);
fn subscribe(remote: &'static str, direct: bool, tx: ch::Sender<Answer>) {
    let slot = &LOOKUPS[direct as usize];
    let mut state = slot.lock().unwrap();
    if let Some((at, addrs)) = &state.last
        && at.elapsed() < SEC
    {
        let _ = tx.try_send((addrs.clone(), direct));
        return;
    }
    state.waiters.push(tx);
    if state.waiters.len() > 1 {
        return;
    }
    if thread::Builder::new()
        .spawn(move || {
            let addrs = if direct {
                fresh(remote)
            } else {
                resolve_system(remote)
            };
            let mut state = slot.lock().unwrap();
            for tx in state.waiters.drain(..) {
                let _ = tx.try_send((addrs.clone(), direct));
            }
            state.last = Some((Instant::now(), addrs));
        })
        .is_err()
    {
        state.waiters.clear();
    }
}
pub fn system(remote: &'static str) -> Vec<SocketAddr> {
    if let Ok(addr) = remote.parse::<SocketAddr>() {
        return vec![addr];
    }
    let (tx, rx) = ch::bounded(1);
    subscribe(remote, false, tx);
    rx.recv_timeout(2 * SEC).map(|a| a.0).unwrap_or_default()
}
pub fn alternatives(
    remote: &'static str,
    failed: Option<SocketAddr>,
) -> impl Iterator<Item = (SocketAddr, bool)> {
    {
        let mut pin = PIN.lock().unwrap();
        if pin.is_some_and(|(_, addr)| Some(addr) == failed) {
            *pin = None;
        }
    }
    let (tx, rx) = ch::bounded(2);
    subscribe(remote, false, tx.clone());
    subscribe(remote, true, tx);
    let mut seen = vec![];
    let deadline = Instant::now() + 3 * SEC;
    std::iter::from_fn(move || rx.recv_deadline(deadline).ok())
        .flat_map(|(addrs, direct)| addrs.into_iter().map(move |addr| (addr, direct)))
        .filter(move |(addr, _)| {
            if Some(*addr) == failed || seen.contains(addr) {
                return false;
            }
            seen.push(*addr);
            true
        })
        .take(4)
}
pub fn pin(addr: SocketAddr, authoritative: bool) {
    *PIN.lock().unwrap() = Some((Instant::now(), addr));
    if authoritative {
        RECOVERIES.fetch_add(1, Relaxed);
        eprintln!("authoritative DNS reconnect succeeded");
    }
}
fn query(
    server: SocketAddr,
    host: &str,
    kind: TYPE,
    direct: bool,
    end: Instant,
) -> Result<Vec<RData<'static>>> {
    let timeout = end
        .saturating_duration_since(Instant::now())
        .min(D::from_millis(400));
    ensure!(!timeout.is_zero());
    let mut id = [0; 2];
    SystemRandom::new()
        .fill(&mut id)
        .map_err(|_| io::Error::other("rng"))?;
    let mut request = Packet::new_query(u16::from_ne_bytes(id));
    if !direct {
        request.set_flags(Flag::RECURSION_DESIRED);
    }
    request.questions.push(Question::new(
        Name::new(host)?,
        kind.into(),
        QCLASS::CLASS(CLASS::IN),
        false,
    ));
    let sock = UdpSocket::bind(if server.is_ipv6() {
        "[::]:0"
    } else {
        "0.0.0.0:0"
    })?;
    sock.connect(server)?;
    sock.set_read_timeout(Some(timeout))?;
    sock.send(&request.build_bytes_vec()?)?;
    let mut buf = [0u8; 4096];
    let n = sock.recv(&mut buf)?;
    let reply = Packet::parse(&buf[..n])?;
    ensure!(
        reply.id() == request.id()
            && reply.has_flags(Flag::RESPONSE)
            && reply.rcode() == RCODE::NoError
            && !reply.has_flags(Flag::TRUNCATION)
    );
    ensure!(
        !direct || reply.has_flags(Flag::AUTHORITATIVE_ANSWER),
        "non-authoritative DNS response"
    );
    ensure!(
        reply.questions.len() == 1
            && reply.questions[0].qtype == request.questions[0].qtype
            && reply.questions[0].qclass == QCLASS::CLASS(CLASS::IN)
            && reply.questions[0]
                .qname
                .to_string()
                .eq_ignore_ascii_case(host)
    );
    Ok(reply
        .answers
        .into_iter()
        .filter(|r| r.class == CLASS::IN && r.name.to_string().eq_ignore_ascii_case(host))
        .map(|r| r.rdata.into_owned())
        .collect())
}

fn lookup(name: &str, servers: &[SocketAddr], end: Instant) -> Result<Vec<Ipv6Addr>> {
    let recursive = |zone: &str, kind: TYPE| {
        servers
            .iter()
            .find_map(|s| {
                query(*s, zone, kind, false, end)
                    .ok()
                    .filter(|v| !v.is_empty())
            })
            .unwrap_or_default()
    };
    let mut host = name.to_owned();
    'alias: for _ in 0..4 {
        let mut zone = host.as_str();
        let ns = loop {
            let names = recursive(zone, TYPE::NS)
                .into_iter()
                .filter_map(|v| {
                    if let RData::NS(n) = v {
                        Some(n.0.to_string())
                    } else {
                        None
                    }
                })
                .collect::<Vec<_>>();
            if !names.is_empty() {
                break names;
            }
            zone = zone.split_once('.').context("missing zone")?.1;
            ensure!(zone.contains('.') && Instant::now() < end);
        };
        for n in ns.iter().take(3) {
            for kind in [TYPE::AAAA, TYPE::A] {
                for server in recursive(n, kind)
                    .into_iter()
                    .filter_map(|rr| match rr {
                        RData::A(a) => Some(IpAddr::V4(a.address.into())),
                        RData::AAAA(a) => Some(IpAddr::V6(a.address.into())),
                        _ => None,
                    })
                    .take(2)
                {
                    if server.is_loopback() || server.is_unspecified() || server.is_multicast() {
                        continue;
                    }
                    let Ok(answers) = query((server, 53).into(), &host, TYPE::AAAA, true, end)
                    else {
                        continue;
                    };
                    let mut addresses = vec![];
                    for r in answers {
                        match r {
                            RData::AAAA(a) => addresses.push(Ipv6Addr::from(a.address)),
                            RData::CNAME(c) => {
                                host = c.0.to_string();
                                continue 'alias;
                            }
                            _ => {}
                        }
                    }
                    addresses.retain(|v| {
                        !v.is_unspecified()
                            && !v.is_multicast()
                            && !v.is_loopback()
                            && v.to_ipv4_mapped().is_none()
                    });
                    if !addresses.is_empty() {
                        return Ok(addresses);
                    }
                }
            }
        }
        break;
    }
    bail!("no authoritative AAAA answer")
}

// A separate unprivileged process has no relay keys or live KCP sockets.
pub fn worker(name: &str) -> Result<()> {
    #[cfg(target_os = "linux")]
    unsafe {
        if libc::geteuid() == 0 {
            ensure!(
                libc::setgroups(0, std::ptr::null()) == 0
                    && libc::setgid(65534) == 0
                    && libc::setuid(65534) == 0,
                "cannot drop privileges"
            );
        }
    }
    let servers = fs::read_to_string("/etc/resolv.conf")?
        .lines()
        .filter_map(|l| {
            let mut it = l.split_whitespace();
            if it.next()? != "nameserver" {
                return None;
            }
            Some(SocketAddr::new(it.next()?.parse().ok()?, 53))
        })
        .take(3)
        .collect::<Vec<_>>();
    let result = lookup(name, &servers, Instant::now() + D::from_millis(2300))?;
    for ip in result.iter().take(4) {
        println!("{ip}");
    }
    Ok(())
}

pub static QUERIES: AtomicU64 = AtomicU64::new(0);
pub static RECOVERIES: AtomicU64 = AtomicU64::new(0);
pub fn fresh(remote: &str) -> Vec<SocketAddr> {
    let Some((host, port)) = domain(remote) else {
        return vec![];
    };
    QUERIES.fetch_add(1, Relaxed);
    let output = std::env::current_exe()
        .and_then(|exe| Command::new(exe).args(["--authority-aaaa", host]).output());
    let mut v = vec![];
    if let Ok(out) = output
        && out.status.success()
    {
        v = String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter_map(|ip| {
                ip.parse::<Ipv6Addr>()
                    .ok()
                    .map(|ip| SocketAddr::new(ip.into(), port))
            })
            .collect();
    }
    v
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn targets() {
        assert_eq!(domain("a.example.org:2100"), Some(("a.example.org", 2100)));
        for ip in ["[2001:db8::1]:123", "127.0.0.1:53", "[::1]:2100"] {
            assert_eq!(domain(ip), None);
            assert!(fresh(ip).is_empty());
        }
    }
    #[test]
    fn reject_cached() {
        for auth in [false, true] {
            let s = UdpSocket::bind("127.0.0.1:0").unwrap();
            let addr = s.local_addr().unwrap();
            let h = thread::spawn(move || {
                let mut buf = [0; 512];
                let (len, from) = s.recv_from(&mut buf).unwrap();
                let q = Packet::parse(&buf[..len]).unwrap();
                assert!(!q.has_flags(Flag::RECURSION_DESIRED));
                let mut r = q.into_reply();
                r.remove_flags(Flag::AUTHORITATIVE_ANSWER);
                if auth {
                    r.set_flags(Flag::AUTHORITATIVE_ANSWER);
                }
                s.send_to(&r.build_bytes_vec().unwrap(), from).unwrap();
            });
            assert_eq!(
                query(
                    addr,
                    "tv.example.org",
                    TYPE::AAAA,
                    true,
                    Instant::now() + SEC
                )
                .is_ok(),
                auth
            );
            h.join().unwrap();
        }
    }
}
