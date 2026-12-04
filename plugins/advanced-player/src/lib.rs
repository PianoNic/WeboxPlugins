//! Advanced Player: YouTube links in chats play in Webox's own video player and can be downloaded, through an ArgonFetch server
//! (argon.rs). Webox draws the player, the dialogs and the progress; this plugin resolves links, chooses the files and saves
//! downloads. The server hears of a video only when the person presses play or download, and gets the video's link and nothing else.
mod argon;
mod download;
mod i18n;
mod net;

use collabhost_plugin_api::{export_plugin, Host, Plugin, Schema, Values};
use i18n::t;
use net::Net;
use serde_json::{json, Value};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// What Webox must offer (a Webox before it has none of these).
const PLAY: [&str; 2] = ["video.play", "video.source"];
const SAVE: [&str; 2] = ["ui.save_file", "ui.progress"];
/// Keys expire an hour after the resolve; a remembered one is used for less.
const KEEP: Duration = Duration::from_secs(45 * 60);
const DOWNLOADS_MAX: usize = 3;

#[derive(Clone, Debug, PartialEq)]
struct Cfg { on: bool, server: String }
impl Default for Cfg { fn default() -> Self { Cfg { on: true, server: argon::HOSTED.into() } } }
impl Cfg {
    /// The server to use: None when switched off, empty or not allowed.
    fn server(&self) -> Option<String> { if self.on { net::server(&self.server) } else { None } }
}

/// A piece of work on a thread of its own: cancelled by its id (a download's progress card) or by `stop`.
struct Work { id: String, cancel: Arc<AtomicBool>, net: Arc<Net>, thread: Option<JoinHandle<()>> }
impl Work { fn cancel(&self) { self.cancel.store(true, Ordering::SeqCst); self.net.close(); } }

/// The last resolved video, so that "Download" in the player does not ask the server again.
type Last = Arc<Mutex<Option<(String, String, Instant, argon::Media)>>>;

#[derive(Default)]
pub struct AdvancedPlayer { host: Option<Host>, cfg: Cfg, work: Vec<Work>, seq: u64, last: Last, can_play: bool, can_save: bool }

fn parse(payload: &str) -> Value { serde_json::from_str(payload).unwrap_or(Value::Null) }
fn text<'a>(v: &'a Value, k: &str) -> &'a str { v.get(k).and_then(Value::as_str).unwrap_or("") }
fn call(h: Host, method: &str, arg: Value) -> Value { h.call(method, &arg.to_string()).map_or(Value::Null, |r| parse(&r)) }

/// The answer to `video.play` from a resolved video (or why not).
fn source(id: &str, r: Result<&argon::Media, String>, save: bool) -> Value {
    match r.and_then(|m| argon::playable(m).ok_or_else(|| t("The server offers nothing Webox can play."))) {
        Err(e) => json!({ "id": id, "error": e }),
        Ok((list, selected)) => {
            let q: Vec<Value> = list.iter().map(|(v, a)| {
                let mut q = json!({ "label": v.label, "video": v.url });
                if v.bytes > 0 { q["bytes"] = v.bytes.into(); }
                if let Some(a) = a { q["audio"] = a.url.clone().into(); }
                q
            }).collect();
            let buttons = if save { json!([{ "id": "download", "label": "Download", "icon": "download-regular" }]) } else { json!([]) };
            json!({ "id": id, "qualities": q, "selected": selected, "buttons": buttons })
        }
    }
}

impl AdvancedPlayer {
    /// Runs `f` on a thread of its own, unless too much is going on.
    fn spawn(&mut self, kind: &str, max: usize, f: impl FnOnce(Host, &str, &AtomicBool, &Net) + Send + 'static) -> bool {
        let Some(host) = self.host else { return false };
        for w in self.work.iter_mut().filter(|w| w.thread.as_ref().is_some_and(JoinHandle::is_finished)) { if let Some(t) = w.thread.take() { let _ = t.join(); } }
        self.work.retain(|w| w.thread.is_some());
        if self.work.iter().filter(|w| w.id.starts_with(kind)).count() >= max { return false; }
        self.seq += 1;
        let id = format!("{kind}{}", self.seq);
        // The server resolves with yt-dlp, which takes a while; a download that stalls this long has failed.
        let (cancel, net) = (Arc::new(AtomicBool::new(false)), Arc::new(Net::new(Duration::from_secs(40))));
        let (i, c, n) = (id.clone(), cancel.clone(), net.clone());
        match std::thread::Builder::new().name("advanced-player".into()).spawn(move || f(host, &i, &c, &n)) {
            Ok(th) => { self.work.push(Work { id, cancel, net, thread: Some(th) }); true }
            Err(_) => false,
        }
    }

    fn play(&mut self, p: &Value) -> bool {
        let (Some(server), Some(link)) = (self.cfg.server(), argon::link(text(p, "url"))) else { return false };
        if !self.can_play { return false; }
        let (id, last, save) = (text(p, "id").to_string(), self.last.clone(), self.can_save);
        self.spawn("play", 4, move |h, _, cancel, net| {
            let r = resolve(net, &server, &link, &last);
            if cancel.load(Ordering::SeqCst) { return; }
            h.call("video.source", &source(&id, r.as_ref().map_err(String::clone), save).to_string());
        })
    }

    fn download(&mut self, url: &str) {
        let Some(h) = self.host else { return };
        let Some(link) = argon::link(url) else { return };
        let Some(server) = self.cfg.server() else { h.toast("The ArgonFetch server is switched off or its address is not allowed (see the plugin's settings)."); return };
        let last = self.last.clone();
        if !self.spawn("save", DOWNLOADS_MAX, move |h, id, cancel, net| download_thread(h, id, cancel, net, &server, &link, &last)) {
            h.toast("Too many downloads at once. Wait for one to finish.");
        }
    }

    fn can_save(&self) -> bool { self.can_save && self.cfg.server().is_some() }
}

/// Resolves `link`, or takes what was resolved a moment ago from the same server.
fn resolve(net: &Net, server: &str, link: &str, last: &Last) -> Result<argon::Media, String> {
    let lock = || last.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(m) = lock().as_ref().filter(|l| l.0 == server && l.1 == link && l.2.elapsed() < KEEP).map(|l| l.3.clone()) { return Ok(m); }
    let m = argon::resolve(net, server, link)?;
    *lock() = Some((server.to_string(), link.to_string(), Instant::now(), m.clone()));
    Ok(m)
}

/// Resolve, choose, save as, download: each step cancellable, every failure said in plain words.
fn download_thread(h: Host, id: &str, cancel: &AtomicBool, net: &Net, server: &str, link: &str, last: &Last) {
    let cancelled = || cancel.load(Ordering::SeqCst);
    let card = |text: String, got: u64, total: u64| { call(h, "ui.progress", json!({ "id": id, "text": text, "got": got, "total": total })); };
    let done = || { call(h, "ui.progress", json!({ "id": id, "done": true })); };
    let fail = |e: String| { done(); if !cancelled() { h.toast(&t("Download failed: {e}").replace("{e}", &e)); } };
    card(t("Looking for downloads…"), 0, 0);
    let m = match resolve(net, server, link, last) { Ok(m) => m, Err(e) => return fail(e) };
    done();
    if cancelled() { return; }
    let choices = argon::choices(&m);
    let labels: Vec<&str> = choices.iter().map(|c| c.0.as_str()).collect();
    let a = call(h, "ui.confirm", json!({ "title": "Download video", "text": m.title, "ok": "Download", "options": labels, "timeout": 600 }));
    if cancelled() || a.get("ok").and_then(Value::as_bool) != Some(true) { return; }
    // A Webox whose dialog has no options answers without one: the first choice is what it showed.
    let Some((_, r)) = choices.get(a.get("option").and_then(Value::as_u64).unwrap_or(0) as usize) else { return };
    let name = argon::file_name(&m, r);
    let a = call(h, "ui.save_file", json!({ "name": name }));
    if let Some(e) = a.get("error").and_then(Value::as_str) { return fail(e.to_string()); }
    let Some(path) = a.get("path").and_then(Value::as_str).filter(|p| !p.is_empty()) else { return };
    if cancelled() { return; }
    let shown = Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let mut at = Instant::now() - Duration::from_secs(1);
    card(shown.clone(), 0, r.bytes);
    let end = download::run(net, &r.url, r.ext, Path::new(path), &cancelled, &mut |got, total| {
        // The card: a few times a second is enough.
        if at.elapsed() >= Duration::from_millis(250) { at = Instant::now(); card(shown.clone(), got, if total > 0 { total } else { r.bytes.max(got) }); }
    });
    match end {
        Ok(()) => { done(); h.toast(&t("Saved: {name}").replace("{name}", &shown)); }
        Err(download::End::Cancelled) => done(),
        Err(download::End::Failed(e)) => fail(e),
    }
}

impl Plugin for AdvancedPlayer {
    const NAME: &'static str = "Advanced Player";
    const AUTHOR: &'static str = "Webox";
    const VERSION: &'static str = env!("CARGO_PKG_VERSION");
    const DESCRIPTION: &'static str = env!("CARGO_PKG_DESCRIPTION");
    const EVENTS: &'static str = "i18n.strings video.play video.action message.menu message.menu_action ui.progress_cancelled";

    fn start(&mut self, host: Host) {
        i18n::sync(host);
        self.host = Some(host);
        self.can_play = PLAY.iter().all(|m| host.has(m));
        self.can_save = SAVE.iter().all(|m| host.has(m)) && host.version("ui.confirm").is_some_and(|v| v >= 2);
        if !self.can_play || !self.can_save {
            host.toast("This Webox version is too old for the Advanced Player: videos play and download as before. Please update Webox.");
        }
    }

    fn stop(&mut self) {
        for w in &self.work { w.cancel(); }
        for mut w in self.work.drain(..) { if let Some(t) = w.thread.take() { let _ = t.join(); } }
        self.host = None;
        *self.last.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    fn on_event(&mut self, name: &str, payload: &str) -> Option<String> {
        if name == "i18n.strings" { return Some(i18n::strings(payload)); }
        let p = parse(payload);
        match name {
            "video.play" => Some(json!({ "take": self.play(&p) }).to_string()),
            "video.action" if text(&p, "button") == "download" => { self.download(text(&p, "url")); None }
            "message.menu" if self.can_save() && argon::link(text(&p, "link")).is_some() =>
                Some(json!({ "items": [{ "id": "download", "label": "Download video", "icon": "download-regular" }] }).to_string()),
            "message.menu_action" if text(&p, "item") == "download" => { self.download(text(&p, "link")); None }
            "ui.progress_cancelled" => {
                if let Some(w) = self.work.iter().find(|w| w.id == text(&p, "id")) { w.cancel(); }
                None
            }
            _ => None,
        }
    }

    fn settings(&self) -> Option<Schema> {
        Some(Schema::new()
            .section("ArgonFetch server", "The server that finds and delivers the videos. It gets a video's link only when you press play or download that video, and nothing else: no Webex data, no sign-in, no name. Webox never asks it in advance. Without it, videos play in YouTube's own player.")
            .toggle("on", "Use the server", "Off: videos play in YouTube's own player and there is no download.", true)
            .text("server", "Server address", "An https:// address of an ArgonFetch server. The default is the one its developers host. Empty turns it off.", argon::HOSTED))
    }
    fn settings_changed(&mut self, v: &Values) {
        let d = Cfg::default();
        let new = Cfg { on: v.bool("on").unwrap_or(d.on), server: v.text("server").map_or(d.server, String::from) };
        let bad = new.on && !new.server.trim().is_empty() && net::server(&new.server).is_none();
        if new != self.cfg && bad { if let Some(h) = self.host { h.toast("This server address is not allowed: it must start with https:// and name a public server."); } }
        self.cfg = new;
    }
}

export_plugin!(AdvancedPlayer);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_text_has_a_german_line() {
        let s = AdvancedPlayer::default().settings().unwrap().to_json();
        let more = [AdvancedPlayer::NAME, AdvancedPlayer::DESCRIPTION, "Download", "Download video",
            "This Webox version is too old for the Advanced Player: videos play and download as before. Please update Webox.",
            "This server address is not allowed: it must start with https:// and name a public server.",
            "The ArgonFetch server is switched off or its address is not allowed (see the plugin's settings).", "Too many downloads at once. Wait for one to finish."];
        assert_eq!(i18n::untranslated(&s, &more), Vec::<String>::new());
        // and every text built at run time: the arguments of `t("...")` in the sources
        let src = concat!(include_str!("argon.rs"), include_str!("download.rs"), include_str!("lib.rs"));
        let found: Vec<&str> = src.match_indices("t(\"").filter(|(i, _)| !src[..*i].ends_with(|c: char| c.is_alphanumeric() || c == '_' || c == '.')).map(|(i, _)| { let s = &src[i + 3..]; &s[..s.find('"').unwrap()] }).filter(|s| s.contains(' ')).collect();
        assert!(found.len() > 12);
        assert_eq!(i18n::untranslated("{}", &found), Vec::<String>::new());
    }

    #[test]
    fn off_empty_or_bad_addresses_mean_no_server() {
        assert_eq!(Cfg::default().server().as_deref(), Some("https://app.argonfetch.dev"));
        for (on, s) in [(false, argon::HOSTED), (true, ""), (true, "http://app.argonfetch.dev"), (true, "https://192.168.0.2")] { assert_eq!(Cfg { on, server: s.into() }.server(), None); }
        // Then nothing is taken and nothing offered: Webox plays the link itself.
        let mut p = AdvancedPlayer { can_play: true, can_save: true, cfg: Cfg { on: false, ..Cfg::default() }, ..Default::default() };
        assert_eq!(p.on_event("video.play", r#"{"id":"v1","url":"https://www.youtube.com/watch?v=dQw4w9WgXcQ"}"#).unwrap(), r#"{"take":false}"#);
        assert_eq!(p.on_event("message.menu", r#"{"link":"https://youtu.be/dQw4w9WgXcQ"}"#), None);
        assert!(p.work.is_empty(), "nothing started, so nothing sent");
    }

    #[test]
    fn the_menu_offers_a_download_on_video_links_only_and_asks_nobody() {
        let mut p = AdvancedPlayer { can_play: true, can_save: true, ..Default::default() };
        let items = p.on_event("message.menu", r#"{"link":"https://youtu.be/dQw4w9WgXcQ"}"#).unwrap();
        assert!(items.contains(r#""id":"download""#));
        for l in [r#"{"link":"https://example.com/"}"#, "{}"] { assert_eq!(p.on_event("message.menu", l), None); }
        assert!(p.work.is_empty());
        // An older Webox without the save dialog: no entry.
        p.can_save = false;
        assert_eq!(p.on_event("message.menu", r#"{"link":"https://youtu.be/dQw4w9WgXcQ"}"#), None);
    }

    #[test]
    fn the_answer_names_qualities_sound_and_the_button() {
        let r = |url: &str, label: &str, ext, height, bytes| argon::Rendition { url: url.into(), label: label.into(), ext, bytes, height };
        let m = argon::Media { title: "T".into(), author: "A".into(), video: vec![r("https://s/v", "720p", "mp4", 720, 5)], audio: vec![r("https://s/a", "130 kbps", "m4a", 0, 2)] };
        assert_eq!(source("v1", Ok(&m), true), json!({ "id": "v1", "selected": 0, "qualities": [{ "label": "720p", "video": "https://s/v", "audio": "https://s/a", "bytes": 5 }],
            "buttons": [{ "id": "download", "label": "Download", "icon": "download-regular" }] }));
        assert_eq!(source("v1", Ok(&m), false)["buttons"], json!([]));
        assert_eq!(source("v1", Err("no".into()), true), json!({ "id": "v1", "error": "no" }));
        assert!(source("v1", Ok(&argon::Media { video: vec![], ..m }), true).get("error").is_some());
    }
}
