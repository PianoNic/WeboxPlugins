//! The import: loads `discord.com/app`, finds the gg sans faces in its style files and the icons in its scripts, converts
//! the fonts from WOFF2 to TrueType, and writes everything into the theme's user-assets folder. Everything is downloaded and
//! checked first; files are written only when nothing is missing, so a failed import leaves the folder as it was.
use crate::extract::{self, Icon, FONTS, ICONS};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Mutex;

/// Size caps: the page, one style file, one script, one font file (WOFF2, and the TrueType it becomes), everything together.
pub const PAGE_MAX: usize = 4 << 20;
pub const CSS_MAX: usize = 4 << 20;
pub const JS_MAX: usize = 48 << 20;
pub const WOFF2_MAX: usize = 4 << 20;
pub const TTF_MAX: usize = 8 << 20;
pub const TOTAL_MAX: usize = 160 << 20;
/// At most this many style and script files are read.
pub const FILES_MAX: usize = 1500;

/// Downloads a URL (https, Discord's origin) into memory, at most `max` bytes; stops early when `cancel` is set.
pub trait Fetch: Sync {
    fn get(&self, url: &str, max: usize, cancel: &AtomicBool) -> Result<Vec<u8>, String>;
}

/// What an import wrote.
#[derive(Debug, PartialEq)]
pub struct Outcome { pub fonts: usize, pub icons: usize, pub missing: Vec<&'static str> }

/// Why an import stopped. `Changed` means Discord's client no longer looks the way the importer expects.
#[derive(Debug, PartialEq)]
pub enum Fail { Cancelled, Net(String), Changed(String), Write(String) }

/// Counts what was downloaded, to stop at [`TOTAL_MAX`].
struct Budget { bytes: AtomicUsize, files: AtomicUsize }
impl Budget {
    fn take(&self, n: usize) -> Result<(), Fail> {
        let files = self.files.fetch_add(1, Ordering::Relaxed) + 1;
        let bytes = self.bytes.fetch_add(n, Ordering::Relaxed) + n;
        if bytes > TOTAL_MAX || files > FILES_MAX { return Err(Fail::Net(format!("more than {} MB or {FILES_MAX} files; stopped", TOTAL_MAX >> 20))) }
        Ok(())
    }
}

fn text(b: Vec<u8>) -> String { String::from_utf8(b).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned()) }

/// Runs the import into `dir`: the fonts and the `wanted` icons ([`ICONS`] in the plugin). `say` reports progress.
pub fn run(f: &dyn Fetch, dir: &Path, wanted: &[Icon], cancel: &AtomicBool, say: &dyn Fn(&str)) -> Result<Outcome, Fail> {
    let budget = Budget { bytes: AtomicUsize::new(0), files: AtomicUsize::new(0) };
    let check = || if cancel.load(Ordering::Relaxed) { Err(Fail::Cancelled) } else { Ok(()) };
    say("Loading discord.com/app …");
    let html = text(f.get(extract::APP, PAGE_MAX, cancel).map_err(|e| Fail::Net(format!("{}: {e}", extract::APP)))?);
    let (js, css) = extract::asset_urls(&html);
    if js.is_empty() || css.is_empty() { return Err(Fail::Changed("the script and style files on discord.com/app".into())) }

    // Fonts: the style files are many and small; a few at a time, until every weight is found.
    check()?;
    say("Looking for the gg sans font …");
    let faces = find_faces(f, &css, cancel, &budget)?;
    let mut ttf = vec![];
    for (w, file) in FONTS {
        check()?;
        let Some((_, url)) = faces.iter().find(|x| x.0 == *w) else { return Err(Fail::Changed(format!("the gg sans font, weight {w}"))) };
        let woff2 = f.get(url, WOFF2_MAX, cancel).map_err(|e| Fail::Net(format!("{url}: {e}")))?;
        budget.take(woff2.len())?;
        let font = wuff::decompress_woff2(&woff2).map_err(|e| Fail::Changed(format!("a readable gg sans font, weight {w} ({e:?})")))?;
        if font.len() > TTF_MAX || !is_sfnt(&font) { return Err(Fail::Changed(format!("a readable gg sans font, weight {w}"))) }
        ttf.push((*file, font));
    }

    // Icons: by export name in the main bundle first, then in the other scripts; by shape signature when a name changed.
    say("Looking for the icons …");
    let mut found: Vec<Option<String>> = vec![None; wanted.len()];
    for url in &js {
        if found.iter().all(Option::is_some) { break }
        check()?;
        let src = text(f.get(url, JS_MAX, cancel).map_err(|e| Fail::Net(format!("{url}: {e}")))?);
        budget.take(src.len())?;
        if !src.contains("Icon:function(") { continue }
        for (i, ic) in wanted.iter().enumerate() {
            if found[i].is_none() { found[i] = extract::icon(&src, ic.export) }
        }
        if found.iter().any(Option::is_none) {
            for (_, svg) in extract::icons(&src) {
                let sig = extract::signature(&svg);
                if let Some(i) = wanted.iter().position(|ic| ic.sig == sig) { if found[i].is_none() { found[i] = Some(svg) } }
            }
        }
    }
    let missing: Vec<&'static str> = wanted.iter().zip(&found).filter(|(_, s)| s.is_none()).map(|(ic, _)| ic.export).collect();
    if missing.len() == wanted.len() { return Err(Fail::Changed("Discord's icons".into())) }

    check()?;
    say("Saving …");
    let icons: Vec<(&str, Vec<u8>)> = wanted.iter().zip(found).filter_map(|(ic, s)| Some((ic.file, s?.into_bytes()))).collect();
    for (file, bytes) in ttf.iter().map(|(f, b)| (*f, b)).chain(icons.iter().map(|(f, b)| (*f, b))) { write(dir, file, bytes)? }
    // An icon that is not found any more must not stay behind from an earlier import.
    for ic in wanted.iter().filter(|ic| missing.contains(&ic.export)) { let _ = std::fs::remove_file(dir.join(ic.file)); }
    Ok(Outcome { fonts: ttf.len(), icons: icons.len(), missing })
}

/// Reads the style files with four workers until every weight of [`FONTS`] is found.
fn find_faces(f: &dyn Fetch, css: &[String], cancel: &AtomicBool, budget: &Budget) -> Result<Vec<(u16, String)>, Fail> {
    let next = AtomicUsize::new(0);
    let faces: Mutex<Vec<(u16, String)>> = Mutex::new(vec![]);
    let error: Mutex<Option<Fail>> = Mutex::new(None);
    let done = || FONTS.iter().all(|(w, _)| faces.lock().unwrap().iter().any(|x| x.0 == *w));
    std::thread::scope(|s| {
        for _ in 0..4 {
            s.spawn(|| loop {
                if done() || cancel.load(Ordering::Relaxed) || error.lock().unwrap().is_some() { return }
                let Some(url) = css.get(next.fetch_add(1, Ordering::Relaxed)) else { return };
                let r = f.get(url, CSS_MAX, cancel).map_err(|e| Fail::Net(format!("{url}: {e}"))).and_then(|b| budget.take(b.len()).map(|_| b));
                match r {
                    Ok(b) => {
                        let mut list = faces.lock().unwrap();
                        for x in extract::font_faces(&text(b)) { if !list.iter().any(|y| y.0 == x.0) { list.push(x) } }
                    }
                    Err(e) => { error.lock().unwrap().get_or_insert(e); return }
                }
            });
        }
    });
    if cancel.load(Ordering::Relaxed) { return Err(Fail::Cancelled) }
    if let Some(e) = error.into_inner().unwrap() { if !done() { return Err(e) } }
    Ok(faces.into_inner().unwrap())
}

/// A TrueType or OpenType font file.
fn is_sfnt(b: &[u8]) -> bool { matches!(b.get(..4), Some([0, 1, 0, 0] | b"OTTO" | b"true")) }

/// Writes `rel` below `dir` through a temporary file, so a reader never sees half a file.
fn write(dir: &Path, rel: &str, bytes: &[u8]) -> Result<(), Fail> {
    let p = dir.join(rel);
    let e = |e: std::io::Error| Fail::Write(format!("{}: {e}", p.display()));
    if let Some(parent) = p.parent() { std::fs::create_dir_all(parent).map_err(e)?; }
    let tmp = p.with_extension("part");
    std::fs::write(&tmp, bytes).map_err(e)?;
    std::fs::rename(&tmp, &p).map_err(|x| { let _ = std::fs::remove_file(&tmp); e(x) })
}

/// Removes every file an import writes (and the folders it made, when empty). Returns how many files were removed.
pub fn remove(dir: &Path) -> usize {
    let n = FONTS.iter().map(|f| f.1).chain(ICONS.iter().map(|i| i.file)).filter(|f| std::fs::remove_file(dir.join(f)).is_ok()).count();
    for sub in ["fonts", "icons"] { let _ = std::fs::remove_dir(dir.join(sub)); }
    n
}
