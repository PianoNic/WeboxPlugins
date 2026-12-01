//! Discord Assets Importer: fills the Discord theme's user-assets folder with Discord's gg sans font and icons, downloaded
//! on this computer from Discord's public web client (`https://discord.com/app`, a plain GET without cookies or account).
//! Neither Webox nor this plugin contain them. Webox gives the folder (`themes.user_assets_dir`) and loads the theme again
//! afterwards (`themes.reload`); the theme (themes/discord in this repository) names the files as `user:` paths.
mod extract;
mod i18n;
mod import;
mod net;

use collabhost_plugin_api::{export_plugin, Host, Plugin, Schema};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;

/// The theme the assets are for (themes/discord/webox-ui.json).
pub const THEME: &str = "dev.webox.themes.discord";
const DIR_METHOD: &str = "themes.user_assets_dir";
const RELOAD_METHOD: &str = "themes.reload";

#[derive(Default)]
pub struct Importer {
    host: Option<Host>,
    /// The running import and its cancel flag.
    job: Option<(JoinHandle<()>, Arc<AtomicBool>)>,
}

/// The theme's user-assets folder, from Webox.
fn assets_dir(h: Host) -> Result<PathBuf, String> {
    let r = h.call(DIR_METHOD, &serde_json::json!({ "theme": THEME }).to_string()).ok_or_else(update_text)?;
    let v: serde_json::Value = serde_json::from_str(&r).map_err(|e| e.to_string())?;
    if let Some(e) = v.get("error").and_then(|e| e.as_str()) { return Err(e.to_string()) }
    v.get("path").and_then(|p| p.as_str()).filter(|p| !p.is_empty()).map(PathBuf::from).ok_or_else(|| "no folder".to_string())
}

fn update_text() -> String { i18n::t("This Webox version can't use imported theme assets yet. Please update Webox.") }

fn toast(h: Host, text: &str) { h.call("ui.toast", &serde_json::json!({ "text": text }).to_string()); }

fn reload(h: Host) { h.call(RELOAD_METHOD, &serde_json::json!({ "theme": THEME }).to_string()); }

/// What the person sees after an import.
fn result_text(r: &Result<import::Outcome, import::Fail>) -> String {
    use import::Fail;
    match r {
        Ok(o) if o.missing.is_empty() => i18n::t("Imported Discord's font ({fonts} files) and {icons} icons. Choose the Discord theme under Settings > Themes.")
            .replace("{fonts}", &o.fonts.to_string()).replace("{icons}", &o.icons.to_string()),
        Ok(o) => i18n::t("Imported Discord's font and {icons} icons. Couldn't find {missing}; the importer needs an update, Webox's own icons stay there.")
            .replace("{icons}", &o.icons.to_string()).replace("{missing}", &o.missing.join(", ")),
        Err(Fail::Cancelled) => i18n::t("The import was cancelled."),
        Err(Fail::Changed(what)) => i18n::t("Couldn't find {what}: Discord changed its web client, so the importer needs an update. Nothing was changed.").replace("{what}", what),
        Err(Fail::Net(e)) => i18n::t("Couldn't download from discord.com: {error}. Nothing was changed.").replace("{error}", e),
        Err(Fail::Write(e)) => i18n::t("Couldn't save the files: {error}").replace("{error}", e),
    }
}

impl Importer {
    fn running(&self) -> bool { self.job.as_ref().is_some_and(|j| !j.0.is_finished()) }

    fn start_import(&mut self) -> String {
        let Some(h) = self.host else { return i18n::t("Switch the plugin on first.") };
        if self.running() { return i18n::t("An import is already running.") }
        if let Some((j, _)) = self.job.take() { let _ = j.join(); }
        if !h.has(DIR_METHOD) || !h.has(RELOAD_METHOD) { return update_text() }
        let dir = match assets_dir(h) { Ok(d) => d, Err(e) => return e };
        let cancel = Arc::new(AtomicBool::new(false));
        let c = cancel.clone();
        let job = std::thread::spawn(move || {
            let say = |s: &str| toast(h, &i18n::t(s));
            let r = import::run(&net::Net::new(), &dir, extract::ICONS, &c, &say);
            if c.load(Ordering::Relaxed) { return } // switched off: Webox may be unloading the plugin, so no more calls
            h.log(&format!("import: {r:?}"));
            if r.is_ok() { reload(h) }
            toast(h, &result_text(&r));
        });
        self.job = Some((job, cancel));
        i18n::t("Importing Discord's font and icons from discord.com …")
    }

    fn remove(&mut self) -> String {
        let Some(h) = self.host else { return i18n::t("Switch the plugin on first.") };
        if self.running() { return i18n::t("An import is already running.") }
        if !h.has(DIR_METHOD) { return update_text() }
        let dir = match assets_dir(h) { Ok(d) => d, Err(e) => return e };
        let n = import::remove(&dir);
        reload(h);
        i18n::t("Removed {n} imported files.").replace("{n}", &n.to_string())
    }
}

impl Plugin for Importer {
    const NAME: &'static str = "Discord Assets Importer";
    const AUTHOR: &'static str = "Webox";
    const VERSION: &'static str = env!("CARGO_PKG_VERSION");
    const DESCRIPTION: &'static str = env!("CARGO_PKG_DESCRIPTION");
    const EVENTS: &'static str = "i18n.strings";
    fn on_event(&mut self, name: &str, payload: &str) -> Option<String> { (name == "i18n.strings").then(|| i18n::strings(payload)) }

    fn start(&mut self, host: Host) {
        i18n::sync(host);
        self.host = Some(host);
    }
    // No thread may outlive `stop`: the import is cancelled (it checks between and inside downloads) and joined.
    fn stop(&mut self) {
        if let Some((j, c)) = self.job.take() { c.store(true, Ordering::Relaxed); let _ = j.join(); }
        self.host = None;
    }

    fn settings(&self) -> Option<Schema> {
        Some(Schema::new()
            .section("Discord assets", "The Discord theme uses Discord's gg sans font and icons. Webox and this plugin don't include them: \
                \"Import Discord assets\" downloads them from Discord's public web client (discord.com/app, without an account or cookies) \
                onto this computer, into the theme's own folder. Nothing else is sent or changed.")
            .button("import", "Import Discord assets", "Downloads about 15 MB from discord.com and takes a few seconds. Run it again when Discord changes its look.")
            .button("remove", "Remove imported assets", "Deletes the imported files. The Discord theme then uses Webox's own font and icons."))
    }
    fn settings_action(&mut self, id: &str) -> Option<String> {
        match id { "import" => Some(self.start_import()), "remove" => Some(self.remove()), _ => None }
    }
}

export_plugin!(Importer);

#[cfg(test)]
mod tests;
