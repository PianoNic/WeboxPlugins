//! OutNote: Microsoft Teams text chats in Webox, through the OutNote library (https://github.com/PianoNic/OutNote).
//!
//! The library runs in a child process (bridge.py, child.rs): a frozen executable with Python and OutNote built into this plugin,
//! so nothing has to be installed. It is started only while signed in or signing in. Webox shows the
//! chats through its `chats.*` methods and events. The sign-in is Microsoft's device code; the plugin never sees a password, and
//! the token is kept only in OutNote's own file in the plugin's folder (`plugin.data_dir`).
mod child;
mod i18n;

use child::Bridge;
use collabhost_plugin_api::{export_plugin, Host, Plugin, Schema, Values};
use i18n::t;
use serde_json::{json, Value};
use std::path::PathBuf;

/// The OutNote version the bridge is written for.
pub(crate) const OUTNOTE: &str = "2.3.1";
/// OutNote's token file (bridge.py `TOKEN_FILE`).
const TOKEN_FILE: &str = "outnote-token";
const NEEDS: &[&str] = &["chats.spaces", "chats.messages", "chats.status", "chats.sent", "chats.send", "plugin.data_dir", "ui.dialog"];
/// What the bridge may call in Webox.
const CALLS: &[&str] = &["chats.spaces", "chats.messages"];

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
    Code { uri: String, code: String },
    SignedIn { asked: bool },
    SignedOut { text: String },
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
        "code" => Event::Code { uri: s("uri"), code: s("code") },
        "signed_in" => Event::SignedIn { asked: v["asked"] == true },
        "signed_out" => Event::SignedOut { text: text() },
        "call" if CALLS.contains(&s("method").as_str()) => Event::Call { method: s("method"), args: v["args"].clone() },
        "status" => Event::Status { text: text(), error: v["error"] == true },
        "sent" => Event::Sent { id: s("id"), error: text() },
        _ => return None,
    })
}

/// `Host` on the bridge's reading thread. Webox's host methods are safe to call from any thread, and the thread is joined before
/// `stop` returns.
struct Webox(Host);
impl Webox {
    fn call(&self, method: &str, args: Value) { self.0.call(method, &args.to_string()); }
    fn on(&self, e: Event) {
        match e {
            Event::Hello => {}
            Event::Ended => self.call("chats.status", json!({ "text": t("OutNote is not running."), "error": true })),
            Event::Broken => self.0.toast(&t("The built-in OutNote could not be set up in the plugin's folder.")),
            Event::NoPython => self.0.toast(&t("Python 3.11 or newer with OutNote {v} was not found. Install it with: {cmd}").replace("{v}", OUTNOTE).replace("{cmd}", &install_command())),
            Event::Code { uri, code } => {
                let text = [t("1. Open {uri} in your browser."), t("2. Enter this code: {code}"), t("3. Sign in with your Microsoft account.")].join("\n");
                self.call("ui.dialog", json!({ "title": "Sign in to Microsoft Teams", "tabs": [{ "text": text.replace("{uri}", &uri).replace("{code}", &code) }] }));
            }
            Event::SignedIn { asked } => if asked { self.0.toast(&t("Signed in to Microsoft Teams.")) },
            Event::SignedOut { text } => {
                self.call("chats.spaces", json!({ "label": "Teams", "spaces": [] }));
                self.0.toast(&text);
            }
            Event::Call { method, args } => self.call(&method, args),
            Event::Status { text, error } => self.call("chats.status", json!({ "text": text, "error": error })),
            Event::Sent { id, error } => self.call("chats.sent", if error.is_empty() { json!({ "id": id }) } else { json!({ "id": id, "error": error }) }),
        }
    }
}

#[derive(Default)]
pub struct OutNote { host: Option<Host>, python: String, dir: Option<PathBuf>, bridge: Option<Bridge> }

impl OutNote {
    fn signed_in(&self) -> bool { self.dir.as_ref().is_some_and(|d| d.join(TOKEN_FILE).is_file()) }
    fn running(&self) -> bool { self.bridge.as_ref().is_some_and(|b| !b.finished()) }
    fn run(&mut self, signin: bool) {
        self.end();
        let (Some(host), Some(dir)) = (self.host, self.dir.clone()) else { return };
        let webox = Webox(host);
        let first = json!({ "op": "start", "signin": signin }).to_string();
        self.bridge = Some(Bridge::start(&self.python, dir, first, move |e| { let webox = &webox; webox.on(e) }));
    }
    fn end(&mut self) { if let Some(mut b) = self.bridge.take() { b.stop(); } }
}

impl Plugin for OutNote {
    const NAME: &'static str = "OutNote";
    const AUTHOR: &'static str = "Webox";
    const VERSION: &'static str = env!("CARGO_PKG_VERSION");
    const DESCRIPTION: &'static str = env!("CARGO_PKG_DESCRIPTION");
    const EVENTS: &'static str = "chats.opened chats.read chats.send chats.older i18n.strings";

    fn start(&mut self, host: Host) {
        i18n::sync(host);
        if NEEDS.iter().any(|n| !host.has(n)) {
            host.toast(&t("This Webox version cannot show chats of other services. Please update Webox."));
            return;
        }
        self.host = Some(host);
        self.dir = host.call("plugin.data_dir", "{}").and_then(|r| serde_json::from_str::<Value>(&r).ok()).and_then(|v| v["path"].as_str().map(PathBuf::from));
        if self.signed_in() { self.run(false); }
    }
    fn stop(&mut self) {
        self.end();
        (self.host, self.dir) = (None, None);
    }

    fn on_event(&mut self, name: &str, payload: &str) -> Option<String> {
        if name == "i18n.strings" { return Some(i18n::strings(payload)); }
        let op = name.strip_prefix("chats.")?;
        let mut v: Value = serde_json::from_str(payload).ok()?;
        v["op"] = op.into();
        if !self.bridge.as_ref().is_some_and(|b| b.send(&v)) && op == "send" {
            Webox(self.host?).on(Event::Sent { id: v["id"].as_str()?.into(), error: t("OutNote is not running.") });
        }
        None
    }

    fn settings(&self) -> Option<Schema> {
        Some(Schema::new()
            .section("Microsoft Teams", "Shows your Teams text chats in Webox. You sign in on Microsoft's own page with a code; the plugin never asks for your password.")
            .button("signin", "Sign in", "Shows a code and opens Microsoft's sign-in page.")
            .button("signout", "Sign out", "Deletes the saved sign-in from this computer.")
            .section("Advanced", "OutNote is built into the plugin; there is nothing to install.")
            .text("python", "Use my own Python", "Only to try another OutNote: the full path of a Python 3.11 or newer that has OutNote 2.3.1. Empty: the built-in one.", ""))
    }
    fn settings_changed(&mut self, v: &Values) { self.python = v.text("python").unwrap_or("").to_string(); }
    fn settings_action(&mut self, id: &str) -> Option<String> {
        let Some(host) = self.host else { return Some(t("Please turn the plugin on first.")) };
        Some(match id {
            "signin" if self.signed_in() && self.running() => t("You are already signed in."),
            "signin" => { self.run(true); t("Getting a code from Microsoft…") }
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
