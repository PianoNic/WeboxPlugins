//! The ArgonFetch API (github.com/PianoNic/ArgonFetch, docs/api.md and docs/public/openapi.json): `GET /api/Fetch/GetResource?url=`
//! resolves a page link into renditions with keys, `GET /api/Stream/Media/{key}` streams one and
//! `GET /api/Stream/Combined/{key}` streams picture and sound muxed into MP4. No authentication; keys expire after an hour.
//! Everything in an answer is untrusted: keys are checked, texts cleaned and cut, unknown file types left out.
use crate::i18n::t;
use crate::net::{self, Net};
use serde_json::Value;

/// The hosted instance the project documents (docs/api.md: "app.argonfetch.dev, the hosted instance").
pub const HOSTED: &str = "https://app.argonfetch.dev";
/// Largest answer read.
const ANSWER_MAX: u64 = 1 << 20;
const RENDITIONS_MAX: usize = 24;

/// One file ArgonFetch offers.
#[derive(Clone, Debug, PartialEq)]
pub struct Rendition { pub url: String, pub label: String, pub ext: &'static str, pub bytes: u64, pub height: u32 }
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Media { pub title: String, pub author: String, pub video: Vec<Rendition>, pub audio: Vec<Rendition> }

/// The id of a YouTube video link (watch, youtu.be, shorts, live, embed), as Webox's own cards recognise them.
fn video_id(u: &str) -> Option<String> {
    let p = url::Url::parse(u).ok()?;
    if !matches!(p.scheme(), "http" | "https") { return None; }
    let host = p.host_str()?.trim_end_matches('.').to_ascii_lowercase();
    let host = ["www.", "m.", "music."].iter().find_map(|w| host.strip_prefix(w)).unwrap_or(&host).to_string();
    let mut segs = p.path_segments()?.filter(|s| !s.is_empty());
    let id = match host.as_str() {
        "youtu.be" => segs.next()?.to_string(),
        "youtube.com" | "youtube-nocookie.com" => match segs.next()? {
            "watch" => p.query_pairs().find(|(n, _)| n == "v")?.1.into_owned(),
            "shorts" | "live" | "embed" | "v" => segs.next()?.to_string(),
            _ => return None,
        },
        _ => return None,
    };
    (id.len() == 11 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')).then_some(id)
}
/// The video's plain address: all that is ever sent to the server (no list, time or share parameters of the posted link).
pub fn link(u: &str) -> Option<String> { video_id(u).map(|id| format!("https://www.youtube.com/watch?v={id}")) }

/// One line of text, at most `max` characters, without control and text-direction characters.
pub fn line(v: Option<&Value>, max: usize) -> String {
    v.and_then(Value::as_str).unwrap_or("").chars().map(|c| if c.is_whitespace() { ' ' } else { c })
        .filter(|c| !c.is_control() && !matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}')).take(max).collect::<String>().trim().to_string()
}

/// A file type that may be saved, by the extension the server names.
fn ext(v: Option<&Value>) -> Option<&'static str> {
    let e = v?.as_str()?.trim_start_matches('.').to_ascii_lowercase();
    ["mp4", "webm", "m4a", "mp3", "opus", "ogg"].into_iter().find(|x| *x == e)
}

fn rendition(server: &str, r: &Value) -> Option<Rendition> {
    let key = r.get("key")?.as_str().filter(|k| (1..=64).contains(&k.len()) && k.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'))?;
    let ext = ext(r.get("fileExtension"))?;
    let url = match r.get("urlType").and_then(Value::as_str)? {
        "Combined" => format!("{server}/api/Stream/Combined/{key}"),
        "Media" => match r.get("convertTo").and_then(Value::as_str) {
            None => format!("{server}/api/Stream/Media/{key}"),
            Some("mp3") => format!("{server}/api/Stream/Media/{key}?format=mp3"),
            Some(_) => return None,
        },
        _ => return None,
    };
    let label = line(r.get("label"), 20);
    if label.is_empty() { return None; }
    Some(Rendition { url, label, ext, bytes: r.get("fileSizeBytes").and_then(Value::as_u64).unwrap_or(0), height: r.get("height").and_then(Value::as_u64).map_or(0, |h| h.min(99_999) as u32) })
}

/// The renditions of a `GetResource` answer.
pub fn parse(server: &str, body: &[u8]) -> Option<Media> {
    let j: Value = serde_json::from_slice(body).ok()?;
    if j.get("type")?.as_str()? != "Media" { return None; }
    let m = j.get("mediaItems")?.get(0)?;
    let list = |k: &str| -> Vec<Rendition> {
        m.get(k).and_then(|x| x.get("renditions")).and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default().iter().take(RENDITIONS_MAX).filter_map(|r| rendition(server, r)).collect()
    };
    let m = Media { title: line(m.get("title"), 150), author: line(m.get("author"), 60), video: list("video"), audio: list("audio") };
    (!m.video.is_empty() || !m.audio.is_empty()).then_some(m)
}

/// What an error answer (RFC 7807 ProblemDetails) means, in plain words.
pub fn status_text(status: u16, body: &[u8]) -> String {
    let detail = serde_json::from_slice::<Value>(body).ok().map(|j| line(j.get("detail"), 160)).unwrap_or_default();
    match status {
        400 | 404 => t("The server found no video behind this link."),
        415 if !detail.is_empty() => detail,
        415 => t("The server can't deliver this video."),
        429 => t("The server has too many requests right now. Try again later."),
        502 => t("The server couldn't fetch the video."),
        503 => t("The server is updating itself. Try again in a moment."),
        s => t("The server answered with error {status}.").replace("{status}", &s.to_string()),
    }
}

pub fn error_text(e: net::Error) -> String {
    match e {
        net::Error::Refused => t("The server's address or a redirect of it is not allowed."),
        net::Error::Offline => t("The server can't be reached."),
        net::Error::Status(s, b) => status_text(s, &b),
    }
}

/// Resolves a video link. Sends the link and nothing else.
pub fn resolve(net: &Net, server: &str, link: &str) -> Result<Media, String> {
    let q: String = url::form_urlencoded::Serializer::new(String::new()).append_pair("url", link).finish();
    let r = net.get(&format!("{server}/api/Fetch/GetResource?{q}")).map_err(error_text)?;
    parse(server, &net::read(r, ANSWER_MAX)).ok_or_else(|| t("The server found no video behind this link."))
}

/// The qualities for the player (muxed or plain MP4 up to 1080p, which is what Webox shows at most) and which one to start with:
/// the best one that is not huge. The sound comes from the M4A track when there is one (AAC, which every platform decodes).
/// A picture and, when it is apart, its sound.
pub type Pair<'a> = (&'a Rendition, Option<&'a Rendition>);

pub fn playable(m: &Media) -> Option<(Vec<Pair<'_>>, usize)> {
    let sound = m.audio.iter().filter(|a| a.ext == "m4a").max_by_key(|a| a.bytes);
    let v: Vec<_> = m.video.iter().filter(|r| r.ext == "mp4" && r.height <= 1080).map(|r| (r, sound)).collect();
    if v.is_empty() { return None; }
    const FINE: u64 = 150 << 20;
    let best = v.iter().enumerate().filter(|(_, (r, _))| r.bytes <= FINE && (r.bytes > 0 || r.height <= 720)).max_by_key(|(_, (r, _))| r.height).map(|x| x.0);
    let smallest = v.iter().enumerate().min_by_key(|(_, (r, _))| r.height).map_or(0, |x| x.0);
    Some((v, best.unwrap_or(smallest)))
}

pub fn size_text(bytes: u64) -> String {
    let mb = bytes as f64 / 1_048_576.0;
    if bytes == 0 { String::new() } else if mb >= 1024.0 { format!("{:.1} GB", mb / 1024.0) } else if mb >= 10.0 { format!("{mb:.0} MB") } else { format!("{mb:.1} MB") }
}
/// The choices of the download dialog: videos, then sound only.
pub fn choices(m: &Media) -> Vec<(String, &Rendition)> {
    let label = |r: &Rendition, what: String| { let s = size_text(r.bytes); format!("{what} ({}{})", r.ext.to_uppercase(), if s.is_empty() { s } else { format!(", {s}") }) };
    m.video.iter().map(|r| (label(r, r.label.clone()), r)).chain(m.audio.iter().map(|r| (label(r, t("Audio only, {quality}").replace("{quality}", &r.label)), r))).take(24).collect()
}
/// The suggested file name (Webox makes it safe).
pub fn file_name(m: &Media, r: &Rendition) -> String {
    let base = if m.author.is_empty() || m.title.to_lowercase().contains(&m.author.to_lowercase()) { m.title.clone() } else { format!("{} - {}", m.author, m.title) };
    format!("{}.{}", if base.is_empty() { "video" } else { &base }, r.ext)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const S: &str = "https://argon.example.com";
    fn answer() -> Value {
        let v = |key: &str, label: &str, h: u32, bytes: u64| json!({ "key": key, "label": label, "fileExtension": ".mp4", "mimeType": "video/mp4", "urlType": "Combined", "fileSizeBytes": bytes, "height": h, "convertTo": null });
        json!({ "type": "Media", "mediaItems": [{ "title": "A\u{202e} title\n", "author": "Someone",
            "video": { "renditions": [v("k4", "2160p (4K)", 2160, 243_768_398), v("k1", "1080p", 1080, 84_345_754), v("k2", "360p", 360, 11_824_676), v("../../x", "144p", 144, 1)] },
            "audio": { "renditions": [
                { "key": "a1", "label": "129 kbps", "fileExtension": ".webm", "urlType": "Media", "fileSizeBytes": 3_433_755, "convertTo": null },
                { "key": "a2", "label": "130 kbps", "fileExtension": ".m4a", "urlType": "Media", "fileSizeBytes": 3_449_447, "convertTo": null },
                { "key": "a1", "label": "192 kbps", "fileExtension": ".mp3", "urlType": "Media", "fileSizeBytes": null, "convertTo": "mp3" },
                { "key": "a3", "label": "x", "fileExtension": ".exe", "urlType": "Media" },
                { "key": "a4", "label": "x", "fileExtension": ".mp3", "urlType": "Media", "convertTo": "a/../b" }] } }] })
    }

    #[test]
    fn an_answer_becomes_renditions_and_addresses_on_the_server_only() {
        let m = parse(S, answer().to_string().as_bytes()).unwrap();
        assert_eq!((m.title.as_str(), m.author.as_str()), ("A title", "Someone"));
        assert_eq!(m.video.iter().map(|r| r.url.as_str()).collect::<Vec<_>>(), ["https://argon.example.com/api/Stream/Combined/k4", "https://argon.example.com/api/Stream/Combined/k1", "https://argon.example.com/api/Stream/Combined/k2"]);
        assert_eq!(m.audio.iter().map(|r| r.url.as_str()).collect::<Vec<_>>(), ["https://argon.example.com/api/Stream/Media/a1", "https://argon.example.com/api/Stream/Media/a2", "https://argon.example.com/api/Stream/Media/a1?format=mp3"]);
        for bad in [json!({ "type": "PlayList", "mediaItems": [] }), json!({ "type": "Media", "mediaItems": [] }), json!([]), json!({ "type": "Media", "mediaItems": [{ "title": "x" }] })] { assert!(parse(S, bad.to_string().as_bytes()).is_none()); }
        assert!(parse(S, b"<html>").is_none());
    }

    #[test]
    fn the_player_gets_mp4_up_to_1080p_with_aac_sound() {
        let m = parse(S, answer().to_string().as_bytes()).unwrap();
        let (q, start) = playable(&m).unwrap();
        assert_eq!(q.iter().map(|x| x.0.label.as_str()).collect::<Vec<_>>(), ["1080p", "360p"]);
        assert_eq!((start, q[0].1.unwrap().ext), (0, "m4a"));
        // A long video: not the huge one by itself.
        let mut long = m.clone();
        long.video[1].bytes = 900 << 20;
        assert_eq!(playable(&long).unwrap().1, 1);
        assert!(playable(&Media { video: vec![], ..m }).is_none());
    }

    #[test]
    fn downloads_are_named_and_labelled() {
        let m = parse(S, answer().to_string().as_bytes()).unwrap();
        let c = choices(&m);
        assert_eq!(c.iter().map(|x| x.0.as_str()).collect::<Vec<_>>(), ["2160p (4K) (MP4, 232 MB)", "1080p (MP4, 80 MB)", "360p (MP4, 11 MB)",
            "Audio only, 129 kbps (WEBM, 3.3 MB)", "Audio only, 130 kbps (M4A, 3.3 MB)", "Audio only, 192 kbps (MP3)"]);
        assert_eq!(file_name(&m, c[5].1), "Someone - A title.mp3");
        assert_eq!(file_name(&Media { title: "Someone - Song".into(), ..m.clone() }, c[0].1), "Someone - Song.mp4");
    }

    #[test]
    fn only_the_plain_video_address_is_sent() {
        let w = Some("https://www.youtube.com/watch?v=dQw4w9WgXcQ".to_string());
        for u in ["https://youtu.be/dQw4w9WgXcQ?si=tracking&t=9", "https://m.youtube.com/watch?list=PL1&v=dQw4w9WgXcQ", "https://www.youtube.com/shorts/dQw4w9WgXcQ"] { assert_eq!(link(u), w, "{u}"); }
        for u in ["https://www.youtube.com/@channel", "https://youtube.com.evil.example/watch?v=dQw4w9WgXcQ", "https://vimeo.com/1", "ftp://youtu.be/dQw4w9WgXcQ", "x"] { assert_eq!(link(u), None, "{u}"); }
    }

    #[test]
    fn errors_are_plain_words() {
        assert_eq!(status_text(415, br#"{"detail":"This media is DRM protected and cannot be downloaded."}"#), "This media is DRM protected and cannot be downloaded.");
        assert_eq!(status_text(503, b"{}"), "The server is updating itself. Try again in a moment.");
        assert_eq!(status_text(418, b"<html>"), "The server answered with error 418.");
    }
}
