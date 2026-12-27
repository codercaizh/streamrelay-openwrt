use super::*;
use regex::{Captures, Regex};
use std::sync::LazyLock;
use url::{Position, Url};
pub const LIST: &str = "playlist-v1_____________________";
pub const GUIDE: &str = "epg-v1__________________________";
pub const M3U: usize = 2 << 20;
pub const XML: usize = 16 << 20;
pub const LOGO: usize = 1 << 20;
#[derive(Default)]
pub struct Catalog {
    pub ids: HashMap<String, String>,
    pub names: HashMap<String, String>,
    pub assets: HashMap<String, String>,
    pub text: Arc<str>,
    rendered: Mutex<Option<(SocketAddr, Arc<str>)>>,
}
impl Catalog {
    pub fn local_list(&self, addr: SocketAddr) -> Arc<str> {
        let mut last = self.rendered.lock().unwrap();
        if let Some((key, text)) = &*last
            && *key == addr
        {
            return text.clone();
        }
        let text: Arc<str> = render(&self.text, &format!("http://{addr}")).into();
        *last = Some((addr, text.clone()));
        text
    }
}
pub fn logo(s: &str) -> bool {
    s.len() == 32
        && s.starts_with('l')
        && s[1..]
            .bytes()
            .all(|v| v.is_ascii_hexdigit() && !v.is_ascii_uppercase())
}
fn web(u: &Url) -> bool {
    matches!(u.scheme(), "http" | "https")
        && u.has_host()
        && u.username().is_empty()
        && u.password().is_none()
        && u.fragment().is_none()
}
fn token(u: &Url) -> String {
    use ring::digest::*;
    digest(&SHA256, u[Position::BeforePath..].as_bytes()).as_ref()[..16]
        .iter()
        .map(|v| format!("{v:02x}"))
        .collect()
}
fn parse(b: &[u8]) -> Result<Vec<String>> {
    ensure!(b.len() <= M3U);
    let s = std::str::from_utf8(b)?
        .trim_start_matches('\u{feff}')
        .replace("\r\n", "\n");
    ensure!(
        s.split('\n')
            .next()
            .is_some_and(|h| h == "#EXTM3U" || h.starts_with("#EXTM3U "))
    );
    Ok(s.split('\n').map(str::to_owned).collect())
}
fn display_name(line: &str) -> Option<String> {
    let info = line.strip_prefix("#EXTINF:")?;
    let mut quoted = false;
    let comma = info.char_indices().find_map(|(index, ch)| match ch {
        '"' => {
            quoted = !quoted;
            None
        }
        ',' if !quoted => Some(index),
        _ => None,
    });
    let name = comma
        .map(|i| info[i + 1..].trim())
        .filter(|name| !name.is_empty())
        .or_else(|| {
            info.split_once("tvg-name=\"")?
                .1
                .split_once('"')
                .map(|(name, _)| name.trim())
        })
        .filter(|name| !name.is_empty())?;
    Some(
        name.chars()
            .filter(|ch| !ch.is_control())
            .take(160)
            .collect(),
    )
}
// ASCII attribute keys, UTF-8 values. Compile each expression once.
static GUIDE_ATTR: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i-u:[ \t]+(?:x-tvg-url|url-tvg|tvg-url)[ \t]*=[ \t]*)"([^"]*)""#).unwrap()
});
static LOGO_ATTR: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?i-u:[ \t]+tvg-logo[ \t]*=[ \t]*)"([^"]*)""#).unwrap());
pub fn source_list(b: &[u8], base: &str, epg: &str) -> Result<Catalog> {
    let base = Url::parse(base)?;
    ensure!(web(&base));
    let mut lines = parse(b)?;
    let mut cat = Catalog::default();
    let mut target = (!epg.is_empty()).then(|| epg.to_owned());
    let header = GUIDE_ATTR.replace_all(&lines[0], |m: &Captures<'_>| {
        if target.is_some() {
            return String::new();
        }
        let Some(u) = base.join(&m[1]).ok().filter(web) else {
            return m[0].to_owned();
        };
        if u.origin() != base.origin() {
            return format!(" x-tvg-url=\"{u}\"");
        }
        target = Some(u.into());
        String::new()
    });
    if let std::borrow::Cow::Owned(h) = header {
        lines[0] = h;
    }
    if let Some(url) = target {
        ensure!(web(&Url::parse(&url)?));
        cat.assets.insert(GUIDE.into(), url);
        lines[0].push_str(" x-tvg-url=\"/epg.xml\"");
    }
    let mut name = None;
    for l in &mut lines {
        let v = l.trim();
        if v.is_empty() {
            continue;
        }
        if v.starts_with('#') {
            if v.starts_with("#EXTINF:") {
                name = display_name(v);
            }
            let rewritten = LOGO_ATTR.replace_all(l, |m: &Captures<'_>| {
                let Some(u) = base
                    .join(&m[1])
                    .ok()
                    .filter(web)
                    .filter(|_| !m[1].is_empty())
                else {
                    return m[0].to_owned();
                };
                if u.origin() != base.origin() {
                    return format!(" tvg-logo=\"{u}\"");
                }
                let id = format!("l{}", &token(&u)[..31]);
                cat.assets.insert(id.clone(), u.into());
                format!(" tvg-logo=\"/logo/{id}\"")
            });
            if let std::borrow::Cow::Owned(line) = rewritten {
                *l = line;
            }
        } else {
            let u = base.join(v)?;
            ensure!(
                web(&u) && u.origin() == base.origin(),
                "channel origin mismatch"
            );
            let id = token(&u);
            *l = format!("/live/{id}");
            if let Some(name) = name.take() {
                cat.names.entry(id.clone()).or_insert(name);
            }
            cat.ids.insert(id, u.into());
        }
    }
    cat.text = lines.join("\n").into();
    ensure!(!cat.ids.is_empty() && cat.text.len() <= M3U);
    Ok(cat)
}
pub fn receiver_list(b: &[u8], lan: &str) -> Result<Catalog> {
    let mut lines = parse(b)?;
    let mut cat = Catalog::default();
    let mut name = None;
    for l in &mut lines {
        let v = l.trim();
        if v.starts_with("#EXTINF:") {
            name = display_name(v);
        }
        if !v.is_empty() && !v.starts_with('#') {
            let id = v.strip_prefix("/live/").context("channel")?;
            ensure!(id.len() == 32 && id.bytes().all(|c| c.is_ascii_hexdigit()));
            if let Some(name) = name.take() {
                cat.names.entry(id.into()).or_insert(name);
            }
            cat.ids.insert(id.into(), String::new());
            *l = v.to_owned();
        }
    }
    ensure!(!cat.ids.is_empty());
    cat.text = render(&lines.join("\n"), lan).into();
    Ok(cat)
}
// The cached list has already been validated and indexed. Only add the
// listener address for the interface on which the player connected.
pub fn render(text: &str, lan: &str) -> String {
    if lan.is_empty() {
        return text.to_owned();
    }
    text.replace("\n/live/", &format!("\n{lan}/live/"))
        .replace("=\"/epg.xml\"", &format!("=\"{lan}/epg.xml\""))
        .replace("tvg-logo=\"/logo/", &format!("tvg-logo=\"{lan}/logo/"))
}
pub fn upstream(raw: &str, timeout: Option<D>) -> Result<impl Read + Send + use<>> {
    ensure!(web(&Url::parse(raw)?));
    static AGENT: LazyLock<ureq::Agent> = LazyLock::new(|| {
        ureq::Agent::config_builder()
            .proxy(None)
            .max_redirects(0)
            .timeout_connect(Some(5 * SEC))
            .timeout_recv_response(Some(5 * SEC))
            .timeout_per_read(Some(DEAD))
            .build()
            .into()
    });
    let request = AGENT.get(raw).config().timeout_global(timeout).build();
    let r = if timeout.is_some() {
        request
    } else {
        request.header("Connection", "close")
    }
    .call()?;
    ensure!(r.status() == 200);
    Ok(r.into_body().into_reader())
}
pub fn asset(raw: &str, max: usize, t: u32) -> Result<Vec<u8>> {
    let mut b = vec![];
    upstream(raw, Some(t * SEC))?
        .take(max as u64 + 1)
        .read_to_end(&mut b)?;
    ensure!(!b.is_empty() && b.len() <= max);
    Ok(b)
}
pub fn refresh(c: C, fetch: impl FnOnce() -> Result<Catalog>) {
    let mut last = c.fetch.lock().unwrap();
    if last.is_some_and(|t| t.elapsed() < 15 * SEC) {
        return;
    }
    *last = Some(Instant::now());
    if let Ok(cat) = fetch() {
        eprintln!("catalog channels={}", cat.ids.len());
        *c.cat.write().unwrap() = cat
    } else {
        eprintln!("playlist unavailable; keeping previous catalog")
    }
}
#[test]
fn origin_and_ids() {
    let base = "http://a/index.m3u";
    for uri in ["//b/x", "https://a/x", "http://me@a/x", "/x#fragment"] {
        assert!(source_list(format!("#EXTM3U\n{uri}").as_bytes(), base, "").is_err());
    }
    let cat = source_list(b"#EXTM3U\r\n/A\r\n", base, "").unwrap();
    assert!(cat.ids.contains_key("7436eae81cb77ce33ca185411f49e3d1"));
    assert!(receiver_list(b"#EXTM3U\n/live/anything", "").is_err())
}

#[test]
fn public_playlist_keeps_labels_without_exposing_stream_urls() {
    let input = b"#EXTM3U x-tvg-url=\"guide.xml\"\r\n#EXTINF:-1 tvg-logo=\"logo.png\",Demo channel\r\n/live.ts?session=test-fixture\r\n";
    let source = source_list(input, "https://media.example.test/catalog/list.m3u", "").unwrap();
    let id = source.ids.keys().next().unwrap();
    assert_eq!(source.names[id], "Demo channel");
    assert_eq!(
        source.assets[GUIDE],
        "https://media.example.test/catalog/guide.xml"
    );
    assert!(source.text.contains("/logo/l"));
    assert!(!source.text.contains("session="));
    let receiver = receiver_list(source.text.as_bytes(), "http://127.0.0.1:5142").unwrap();
    assert!(
        receiver
            .text
            .contains(&format!("http://127.0.0.1:5142/live/{id}"))
    );
    assert!(receiver.text.contains("http://127.0.0.1:5142/epg.xml"));
    assert!(!receiver.text.contains("media.example.test"));
    assert_eq!(receiver.names[id], "Demo channel");
}

#[test]
fn invalid_or_oversize_catalogs_are_rejected() {
    let base = "https://media.example.test/list.m3u";
    for input in [
        b"#EXTINF:0,Demo\n/live.ts\n".as_slice(),
        b"#EXTM3U\n",
        b"#EXTM3U\nfile:///etc/hosts\n",
    ] {
        assert!(source_list(input, base, "").is_err());
    }
    assert!(source_list(&vec![b'a'; M3U + 1], base, "").is_err());
}

#[test]
fn quoted_attributes() {
    let input = br#"#EXTM3U URL-TVG="guide.xml"
#EXTINF:0 tvg-name="A, B" TVG-LOGO="icons/a.png" note="yes",One
/channel
"#;
    let c = source_list(input, "https://example.org/list", "").unwrap();
    assert_eq!(c.assets.len(), 2);
    assert!(c.text.contains(r#"tvg-name="A, B" tvg-logo="/logo/"#));
    assert!(c.text.contains(r#"note="yes",One"#));
    let list = receiver_list(c.text.as_bytes(), "").unwrap();
    let text = render(&list.text, "http://[::1]:5142");
    assert!(text.contains("http://[::1]:5142/live/"));
    assert!(text.contains("http://[::1]:5142/logo/"));
    assert!(text.contains("http://[::1]:5142/epg.xml"));
}
