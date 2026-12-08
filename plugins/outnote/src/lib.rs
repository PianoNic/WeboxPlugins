//! OutNote: Microsoft Teams chats in Webox, through the OutNote library (https://github.com/PianoNic/OutNote): read, send, reply,
//! edit, delete, react, typing, pictures, profile pictures and notifications (Webox's external chats, version 3).
//!
//! The library runs in a child process (bridge.py, child.rs): a frozen executable with Python and OutNote built into this plugin,
//! so nothing has to be installed. It is started only while signed in or signing in. Webox shows the
//! chats through its `chats.*` methods and events. The sign-in is OutNote's browser sign-in: Microsoft's page in the system's
//! browser (its single sign-on and device state apply; no device code, which Conditional Access often blocks), then the address
//! it ends on is pasted into the settings. The plugin never sees a password, and the token is kept only in OutNote's own file
//! in the plugin's folder (`plugin.data_dir`).
mod child;
mod i18n;

use child::Bridge;
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use collabhost_plugin_api::{export_plugin, Host, Plugin, Schema, Values};
use i18n::t;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// The OutNote version the bridge is written for.
pub(crate) const OUTNOTE: &str = "2.3.1";
/// OutNote's token file (bridge.py `TOKEN_FILE`).
const TOKEN_FILE: &str = "outnote-token";
const NEEDS: &[&str] = &["chats.spaces", "chats.messages", "chats.status", "chats.sent", "chats.send", "plugin.data_dir", "ui.dialog"];
/// The settings field the address after the browser sign-in is pasted into.
const ADDRESS: &str = "address";
/// The only pages the sign-in dialog links to.
const SIGNIN_PAGE: &str = "https://login.microsoftonline.com/";
/// What the bridge may call in Webox.
const CALLS: &[&str] = &["chats.spaces", "chats.messages", "chats.typing", "chats.attachment", "chats.notify", "chats.avatar"];
/// What Webox waits for an answer to (`chats.sent`).
const ACTIONS: &[&str] = &["send", "reply", "edit", "delete", "react"];
/// The settings switch for desktop notifications.
const NOTIFY: &str = "notify";

/// How Webox presents the chats (`chats.provider`, Webox 0.7 and later): in a space of their own under the service's name with
/// this icon, or under the heading among the Webex spaces. The icon is a one-colour Teams-style silhouette (two people and a
/// "T" tile, cut with masks), which Webox draws as a mask in the colour of its other navigation icons. The texts are English;
/// Webox translates them with this plugin's table.
const ICON: &str = include_str!("../icon.svg");
/// The picture of messages Teams itself or an app posts (`author_id` "app:…"): the icon on a plain square, a PNG as
/// `chats.avatar` takes it.
const APP_PICTURE: &[u8] = include_bytes!("../app-avatar.png");
pub(crate) fn provider() -> Value { json!({ "name": "Microsoft Teams", "section": "Teams chats", "icon_svg": ICON }) }

fn install_command() -> String { format!("{} -m pip install outnote=={OUTNOTE}", if cfg!(windows) { "py -3" } else { "python3" }) }

/// What the bridge says.
#[derive(Debug, PartialEq)]
pub(crate) enum Event {
    Hello,
    /// No Python with the pinned OutNote (a build without the frozen bridge, or "Use my own Python").
    NoPython,
    /// The frozen bridge could not be written or does not match its hash.
    Broken,
    /// The bridge ended.
    Ended,
    /// The browser sign-in opened Microsoft's page.
    Browser { uri: String },
    SignedIn { asked: bool },
    /// `detail`: Microsoft's own words, if it refused the sign-in.
    SignedOut { text: String, detail: String },
    Call { method: String, args: Value },
    Status { text: String, error: bool },
    Sent { id: String, error: String },
}

/// One line of the bridge; None for anything it does not say.
pub(crate) fn say(line: &str) -> Option<Event> {
    let v: Value = serde_json::from_str(line).ok()?;
    let s = |k: &str| v[k].as_str().unwrap_or("").to_string();
    let text = || t(&s("text")).replace("{n}", &v["n"].as_i64().unwrap_or(0).to_string());
    Some(match v["event"].as_str()? {
        "hello" => Event::Hello,
        "browser" if s("uri").starts_with(SIGNIN_PAGE) => Event::Browser { uri: s("uri") },
        "signed_in" => Event::SignedIn { asked: v["asked"] == true },
        "signed_out" => Event::SignedOut { text: text(), detail: s("detail") },
        "call" if CALLS.contains(&s("method").as_str()) => Event::Call { method: s("method"), args: v["args"].clone() },
        "status" => Event::Status { text: text(), error: v["error"] == true },
        "sent" => Event::Sent { id: s("id"), error: text() },
        _ => return None,
    })
}

/// `Host` on the bridge's reading thread. Webox's host methods are safe to call from any thread, and the thread is joined before
/// `stop` returns.
struct Webox(Host, Arc<AtomicBool>);
impl Webox {
    fn call(&self, method: &str, args: Value) { self.0.call(method, &args.to_string()); }
    fn on(&self, e: Event) {
        match e {
            Event::Hello => {}
            Event::Ended => self.call("chats.status", json!({ "text": t("OutNote is not running."), "error": true })),
            Event::Broken => self.0.toast(&t("The built-in OutNote could not be set up in the plugin's folder.")),
            Event::NoPython => self.0.toast(&t("Python 3.11 or newer with OutNote {v} was not found. Install it with: {cmd}").replace("{v}", OUTNOTE).replace("{cmd}", &install_command())),
            Event::Browser { uri } => {
                let text = [t("1. Sign in on Microsoft's page in your browser. If it did not open, open this address: {uri}"),
                    t("2. At the end the browser shows an empty Microsoft page. Its address holds a one-time sign-in code, not your password."),
                    t("3. Copy the whole address from the address bar and paste it into \"Address after sign-in\" on this plugin's settings page.")].join("\n\n");
                self.call("ui.dialog", json!({ "title": "Sign in to Microsoft Teams", "tabs": [{ "text": text.replace("{uri}", &uri) }] }));
            }
            Event::SignedIn { asked } => if asked { self.0.toast(&t("Signed in to Microsoft Teams.")) },
            Event::SignedOut { text, detail } => {
                self.call("chats.spaces", json!({ "label": "Teams", "spaces": [] }));
                if detail.is_empty() { self.0.toast(&text) } else {
                    self.call("ui.dialog", json!({ "title": "Sign in to Microsoft Teams", "tabs": [{ "text": format!("{text}\n\n{}\n{detail}", t("Microsoft says:")) }] }));
                }
            }
            // Notifications only while they are switched on in the settings.
            Event::Call { method, .. } if method == "chats.notify" && self.1.load(Ordering::Relaxed) => {}
            Event::Call { method, args } => self.call(&method, args),
            Event::Status { text, error } => self.call("chats.status", json!({ "text": text, "error": error })),
            Event::Sent { id, error } => self.call("chats.sent", if error.is_empty() { json!({ "id": id }) } else { json!({ "id": id, "error": error }) }),
        }
    }
}

#[derive(Default)]
pub struct OutNote { host: Option<Host>, python: String, dir: Option<PathBuf>, bridge: Option<Bridge>, /// Desktop notifications are switched off.
    quiet: Arc<AtomicBool> }

impl OutNote {
    fn signed_in(&self) -> bool { self.dir.as_ref().is_some_and(|d| d.join(TOKEN_FILE).is_file()) }
    fn running(&self) -> bool { self.bridge.as_ref().is_some_and(|b| !b.finished()) }
    fn run(&mut self, signin: bool) {
        self.end();
        let (Some(host), Some(dir)) = (self.host, self.dir.clone()) else { return };
        let webox = Webox(host, self.quiet.clone());
        // Pictures of chats and people only for a Webox that takes them (`chats.avatar`).
        // What the bridge writes itself (system rows, links) in the person's language.
        let first = json!({ "op": "start", "signin": signin, "avatars": host.has("chats.avatar"), "app_picture": STANDARD.encode(APP_PICTURE),
            "strings": i18n::active_table() }).to_string();
        self.bridge = Some(Bridge::start(&self.python, dir, first, move |e| { let webox = &webox; webox.on(e) }));
    }
    fn end(&mut self) { if let Some(mut b) = self.bridge.take() { b.stop(); } }
}

impl Plugin for OutNote {
    const NAME: &'static str = "OutNote";
    const AUTHOR: &'static str = "Webox";
    const VERSION: &'static str = env!("CARGO_PKG_VERSION");
    const DESCRIPTION: &'static str = env!("CARGO_PKG_DESCRIPTION");
    const EVENTS: &'static str = "chats.opened chats.read chats.send chats.older chats.reply chats.edit chats.delete chats.react chats.typing chats.attachment i18n.strings";

    fn start(&mut self, host: Host) {
        i18n::sync(host);
        if NEEDS.iter().any(|n| !host.has(n)) {
            host.toast(&t("This Webox version cannot show chats of other services. Please update Webox."));
            return;
        }
        self.host = Some(host);
        if host.has("chats.provider") { host.call("chats.provider", &provider().to_string()); }
        self.dir = host.call("plugin.data_dir", "{}").and_then(|r| serde_json::from_str::<Value>(&r).ok()).and_then(|v| v["path"].as_str().map(PathBuf::from));
        if self.signed_in() { self.run(false); }
    }
    fn stop(&mut self) {
        self.end();
        (self.host, self.dir) = (None, None);
    }

    fn on_event(&mut self, name: &str, payload: &str) -> Option<String> {
        if name == "i18n.strings" {
            let answer = i18n::strings(payload);
            if let Some(b) = &self.bridge { b.send(&json!({ "op": "strings", "strings": i18n::active_table() })); }
            return Some(answer);
        }
        let op = name.strip_prefix("chats.")?;
        let mut v: Value = serde_json::from_str(payload).ok()?;
        v["op"] = op.into();
        if !self.bridge.as_ref().is_some_and(|b| b.send(&v)) && ACTIONS.contains(&op) {
            Webox(self.host?, self.quiet.clone()).on(Event::Sent { id: v["id"].as_str()?.into(), error: t("OutNote is not running.") });
        }
        None
    }

    fn settings(&self) -> Option<Schema> {
        Some(Schema::new()
            .section("Microsoft Teams", "Shows your Teams text chats in Webox. You sign in on Microsoft's own page in your browser; the plugin never sees your password.")
            .button("signin", "Sign in", "Opens Microsoft's sign-in page in your browser.")
            .password(ADDRESS, "Address after sign-in", "Paste the whole address of the empty Microsoft page the sign-in ends on. It is used once, then cleared.")
            .button("signout", "Sign out", "Deletes the saved sign-in from this computer.")
            .toggle(NOTIFY, "Desktop notifications", "A notification for each new Teams message, as for Webex messages (Do not disturb and Webox's notification settings apply).", true)
            .section("Advanced", "OutNote is built into the plugin; there is nothing to install.")
            .text("python", "Use my own Python", "Only to try another OutNote: the full path of a Python 3.11 or newer that has OutNote 2.3.1. Empty: the built-in one.", ""))
    }
    fn settings_changed(&mut self, v: &Values) {
        self.python = v.text("python").unwrap_or("").to_string();
        self.quiet.store(!v.bool(NOTIFY).unwrap_or(true), Ordering::Relaxed);
        // The address the browser sign-in ended on: to the waiting sign-in, then out of the settings.
        let address = v.text(ADDRESS).unwrap_or("").trim();
        if address.contains("code=") || address.contains("error=") {
            if let Some(b) = &self.bridge { b.send(&json!({ "op": "paste", "url": address })); }
            if let Some(h) = self.host { h.call("settings.set", &json!({ "id": ADDRESS, "value": "" }).to_string()); }
        }
    }
    fn settings_action(&mut self, id: &str) -> Option<String> {
        let Some(host) = self.host else { return Some(t("Please turn the plugin on first.")) };
        Some(match id {
            "signin" if self.signed_in() && self.running() => t("You are already signed in."),
            "signin" => { self.run(true); t("Opening Microsoft's sign-in page in your browser…") }
            "signout" => {
                self.end();
                host.call("chats.spaces", &json!({ "label": "Teams", "spaces": [] }).to_string());
                host.call("chats.status", "{}");
                match self.dir.as_ref().map(|d| std::fs::remove_file(d.join(TOKEN_FILE))) {
                    Some(Err(e)) if e.kind() != std::io::ErrorKind::NotFound => t("The saved sign-in could not be deleted."),
                    _ => t("Signed out of Microsoft Teams on this computer."),
                }
            }
            _ => return None,
        })
    }
}

export_plugin!(OutNote);

#[cfg(test)]
mod tests;
