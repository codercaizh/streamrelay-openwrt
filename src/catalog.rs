use super::*;
use regex::{Captures, Regex};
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
    pub text: String,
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
pub fn source_list(b: &[u8], base: &str, epg: &str) -> Result<Catalog> {
    let base = Url::parse(base)?;
    ensure!(web(&base));
    let mut lines = parse(b)?;
    let mut cat = Catalog::default();
    let guide = Regex::new(r#"(?i)(?:x-tvg-url|url-tvg|tvg-url)="([^"]*)""#)?;
    let logo = Regex::new(r#"(?i)tvg-logo="([^"]*)""#)?;
    let mut target = epg.to_string();
    if epg.is_empty()
        && let Some(m) = guide.captures(&lines[0])
        && let Ok(u) = base.join(&m[1])
        && web(&u)
    {
        if base.origin() == u.origin() {
            target = u.into()
        } else {
            lines[0] = guide
                .replace_all(&lines[0], regex::NoExpand(&format!("x-tvg-url=\"{u}\"")))
                .into_owned()
        }
    }
    if !target.is_empty() {
        ensure!(web(&Url::parse(&target)?));
        cat.assets.insert(GUIDE.into(), target);
        lines[0] = format!(
            "{} x-tvg-url=\"/epg.xml\"",
            guide.replace_all(&lines[0], "")
        )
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
            *l = logo
                .replace_all(l, |m: &Captures| {
                    if !m[1].is_empty()
                        && let Ok(u) = base.join(&m[1])
                        && web(&u)
                    {
                        if u.origin() != base.origin() {
                            return format!("tvg-logo=\"{u}\"");
                        }
                        let id = format!("l{}", &token(&u)[..31]);
                        cat.assets.insert(id.clone(), u.into());
                        return format!("tvg-logo=\"/logo/{id}\"");
                    }
                    m[0].to_string()
                })
                .into_owned();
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
    cat.text = lines.join("\n");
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
        if v.is_empty() || v.starts_with('#') {
            *l = l
                .replace("=\"/epg.xml\"", &format!("=\"{lan}/epg.xml\""))
                .replace("tvg-logo=\"/logo/", &format!("tvg-logo=\"{lan}/logo/"))
        } else {
            let id = v.strip_prefix("/live/").context("channel")?;
            ensure!(id.len() == 32 && id.bytes().all(|c| c.is_ascii_hexdigit()));
            if let Some(name) = name.take() {
                cat.names.entry(id.into()).or_insert(name);
            }
            cat.ids.insert(id.into(), String::new());
            *l = format!("{lan}{v}")
        }
    }
    ensure!(!cat.ids.is_empty());
    cat.text = lines.join("\n");
    Ok(cat)
}
pub fn upstream(raw: &str, timeout: Option<D>) -> Result<impl Read + Send + use<>> {
    ensure!(web(&Url::parse(raw)?));
    let cfg = ureq::Agent::config_builder()
        .proxy(None)
        .max_redirects(0)
        .timeout_global(timeout)
        .timeout_connect(Some(5 * SEC))
        .timeout_recv_response(Some(5 * SEC))
        .timeout_per_read(Some(DEAD))
        .build();
    let r = ureq::Agent::new_with_config(cfg)
        .get(raw)
        .header("Connection", "close")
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
