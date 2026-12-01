//! The importer against made-up client files (no Discord data in this repository), and once against the real
//! discord.com (`cargo test -p collabhost_discord_assets -- --ignored`, which writes to `DISCORD_ASSETS_OUT` if set).
use super::*;
use crate::extract::{Icon, FONTS};
use crate::import::{Fail, Fetch};
use std::collections::HashMap;
use std::sync::atomic::AtomicBool;

const WOFF2: &[u8] = include_bytes!("../testdata/square.woff2");

/// A made-up icon component shaped like the ones in Discord's bundle: a secondary shape in a colour that defaults to
/// "transparent", then the icon's own path.
fn component(name: &str, d: &str) -> String {
    format!(r#"{name}:function(e){{let{{size:t="md",secondaryColor:o="transparent",color:c=r.A.colors.X,colorClass:u="",..._}}=e;return(0,i.jsxs)("svg",{{...(0,a.A)(_),xmlns:"http://www.w3.org/2000/svg",width:t,height:t,fill:"none",viewBox:"0 0 24 24",children:[(0,i.jsx)("circle",{{cx:"12",cy:"12",r:"10",fill:"string"==typeof o?o:o.css,className:u}}),(0,i.jsx)("path",{{fill:"string"==typeof c?c:c.css,fillRule:"evenodd",d:"{d}",clipRule:"evenodd",className:u}})]}})}}}})"#)
}

fn icon(file: &'static str, export: &'static str, d: &str) -> Icon {
    let svg = extract::svg_of(&component(export, d)).unwrap();
    Icon { file, export, sig: Box::leak(extract::signature(&svg).into_boxed_str()) }
}

const PAGE: &str = r#"<html><head><link rel="stylesheet" href="/assets/a1.css"><link rel="stylesheet" href="/assets/fonts.css">
<link href="https://evil.example/x.css"><script defer src="/assets/1.js"></script><script defer src="/assets/web.abc.js"></script>
<script src="/assets/../x.js"></script><script defer src="/assets/1.js"></script></head></html>"#;

fn fonts_css() -> String {
    let mut s = String::from("@font-face{font-family:Other;font-weight:400;src:url(/assets/other.woff2) format(\"woff2\")}");
    for (w, _) in FONTS {
        s += &format!("@font-face{{font-display:swap;font-family:gg sans;font-style:italic;font-weight:{w};src:url(\"/assets/i{w}.woff2\") format(\"woff2\")}}");
        s += &format!("@font-face{{font-display:swap;font-family:\"gg sans\";font-style:normal;font-weight:{w};src:url(\"/assets/n{w}.woff2\") format(\"woff2\")}}");
    }
    s
}

/// Serves a made-up client from memory and counts the requests.
struct Fake { files: HashMap<String, Vec<u8>>, asked: std::sync::Mutex<Vec<String>> }
impl Fake {
    fn new(js: &[(&str, String)]) -> Fake {
        let mut files: HashMap<String, Vec<u8>> = HashMap::new();
        files.insert("https://discord.com/app".into(), PAGE.as_bytes().to_vec());
        files.insert("https://discord.com/assets/a1.css".into(), b".x{color:red}".to_vec());
        files.insert("https://discord.com/assets/fonts.css".into(), fonts_css().into_bytes());
        for (w, _) in FONTS { files.insert(format!("https://discord.com/assets/n{w}.woff2"), WOFF2.to_vec()); }
        for (name, src) in js { files.insert(format!("https://discord.com/assets/{name}"), src.clone().into_bytes()); }
        Fake { files, asked: Default::default() }
    }
}
impl Fetch for Fake {
    fn get(&self, url: &str, max: usize, _: &AtomicBool) -> Result<Vec<u8>, String> {
        assert!(net::allowed(url), "{url}");
        self.asked.lock().unwrap().push(url.into());
        let b = self.files.get(url).cloned().ok_or_else(|| "HTTP 404".to_string())?;
        if b.len() > max { return Err("too large".into()) }
        Ok(b)
    }
}

fn tmp(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("discord-assets-test-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}

fn quiet(_: &str) {}

#[test]
fn the_page_gives_scripts_and_styles_on_discords_origin_only() {
    let (js, css) = extract::asset_urls(PAGE);
    assert_eq!(js, ["https://discord.com/assets/web.abc.js", "https://discord.com/assets/1.js"], "the main bundle first, each once");
    assert_eq!(css, ["https://discord.com/assets/a1.css", "https://discord.com/assets/fonts.css"]);
    assert_eq!(extract::resolve("https://discord.com/assets/x.woff2").as_deref(), Some("https://discord.com/assets/x.woff2"));
    for bad in ["https://cdn.example/assets/x.js", "/assets/../x", "/assets/", "/app", "//evil.example/assets/x.js", "/assets/a b.js"] {
        assert_eq!(extract::resolve(bad), None, "{bad}");
    }
    for bad in ["http://discord.com/app", "https://discord.com.evil.example/x", "https://discord.com@evil.example/", "https://discord.com//x", "https://discord.comx/"] {
        assert!(!net::allowed(bad), "{bad}");
    }
}

#[test]
fn only_upright_gg_sans_faces_count() {
    let faces = extract::font_faces(&fonts_css());
    assert_eq!(faces.len(), FONTS.len());
    for (w, _) in FONTS { assert!(faces.contains(&(*w, format!("https://discord.com/assets/n{w}.woff2"))), "{w}"); }
}

#[test]
fn an_icon_becomes_a_one_colour_svg() {
    let js = format!("x={{{},{}}}", component("UserSettingsIcon", "M9 9h1v1H9z"), component("SettingsIcon", "M1 1h2v2H1z"));
    let svg = extract::icon(&js, "SettingsIcon").unwrap();
    assert_eq!(svg, "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"24\" height=\"24\" fill=\"none\" viewBox=\"0 0 24 24\"><path fill=\"currentColor\" fill-rule=\"evenodd\" d=\"M1 1h2v2H1z\" clip-rule=\"evenodd\"/></svg>\n",
        "the transparent secondary circle is left out, and not the longer name's icon");
    assert_eq!(extract::icon(&js, "NoSuchIcon"), None);
    let all = extract::icons(&js);
    assert_eq!(all.iter().map(|x| x.0.as_str()).collect::<Vec<_>>(), ["UserSettingsIcon", "SettingsIcon"]);
    assert_eq!(extract::signature(&svg), extract::signature(&all[1].1));
    assert_ne!(extract::signature(&svg), extract::signature(&all[0].1));
}

#[test]
fn an_import_writes_fonts_and_icons_and_finds_a_renamed_icon_by_its_shape() {
    let wanted = [icon("icons/a.svg", "AIcon", "M1 1h2v2H1z"), icon("icons/b.svg", "BIcon", "M3 3h4v4H3z"), icon("icons/c.svg", "CIcon", "M5 5h1v1H5z")];
    // B was renamed; C is in the second script only.
    let main = format!("e={{{},{}}}", component("AIcon", "M1 1h2v2H1z"), component("RenamedBIcon", "M3 3h4v4H3z"));
    let f = Fake::new(&[("web.abc.js", main), ("1.js", format!("e={{{}}}", component("CIcon", "M5 5h1v1H5z")))]);
    let dir = tmp("ok");
    let o = import::run(&f, &dir, &wanted, &AtomicBool::new(false), &quiet).unwrap();
    assert_eq!(o, import::Outcome { fonts: 4, icons: 3, missing: vec![] });
    for (_, file) in FONTS {
        let b = std::fs::read(dir.join(file)).unwrap();
        assert_eq!(&b[..4], &[0, 1, 0, 0], "{file}: TrueType");
    }
    assert!(std::fs::read_to_string(dir.join("icons/b.svg")).unwrap().contains("M3 3h4v4H3z"));
    assert!(!f.asked.lock().unwrap().iter().any(|u| u.contains("other.woff2") || u.contains("/i4")), "only the faces it needs");
    assert_eq!(import::remove(&dir), 4, "the fonts: only the plugin's own file names are removed");
    assert!(dir.join("icons/a.svg").exists());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_missing_icon_is_reported_and_missing_fonts_change_nothing() {
    let wanted = [icon("icons/a.svg", "AIcon", "M1 1h2v2H1z"), icon("icons/z.svg", "ZIcon", "M7 7h1v1H7z")];
    let f = Fake::new(&[("web.abc.js", component("AIcon", "M1 1h2v2H1z")), ("1.js", "nothing".into())]);
    let dir = tmp("partial");
    std::fs::create_dir_all(dir.join("icons")).unwrap();
    std::fs::write(dir.join("icons/z.svg"), "old").unwrap();
    let o = import::run(&f, &dir, &wanted, &AtomicBool::new(false), &quiet).unwrap();
    assert_eq!((o.icons, o.missing.clone()), (1, vec!["ZIcon"]));
    assert!(!dir.join("icons/z.svg").exists(), "an icon that is gone does not stay from an earlier import");
    assert!(result_text(&Ok(o)).contains("ZIcon"));
    // No font: an error naming what Discord changed, and nothing is written.
    let mut f = Fake::new(&[("web.abc.js", component("AIcon", "M1 1h2v2H1z"))]);
    f.files.insert("https://discord.com/assets/fonts.css".into(), b"@font-face{font-family:gg sans;font-weight:400;src:url(/assets/n400.woff2)}".to_vec());
    let dir2 = tmp("nofont");
    let r = import::run(&f, &dir2, &wanted, &AtomicBool::new(false), &quiet);
    assert_eq!(r, Err(Fail::Changed("the gg sans font, weight 500".into())));
    assert!(result_text(&r).contains("needs an update"));
    assert!(!dir2.exists());
    // No icon at all: the same.
    let f = Fake::new(&[("web.abc.js", "nothing".into()), ("1.js", "nothing".into())]);
    assert!(matches!(import::run(&f, &dir2, &wanted, &AtomicBool::new(false), &quiet), Err(Fail::Changed(_))));
    // Cancelled before it starts: nothing is downloaded past the page.
    let f = Fake::new(&[]);
    assert_eq!(import::run(&f, &dir2, &wanted, &AtomicBool::new(true), &quiet), Err(Fail::Cancelled));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn settings_have_the_two_buttons_and_german_texts() {
    let s = Importer::default().settings().unwrap().to_json();
    for id in ["\"import\"", "\"remove\""] { assert!(s.contains(id), "{id}"); }
    assert_eq!(i18n::untranslated(&s, &[Importer::NAME]), Vec::<String>::new());
    // Not started: the buttons say so instead of doing anything.
    let mut p = Importer::default();
    assert_eq!(p.settings_action("import").as_deref(), Some("Switch the plugin on first."));
    assert_eq!(p.settings_action("nope"), None);
}

/// The real thing, against discord.com: `cargo test -p collabhost_discord_assets -- --ignored --nocapture`.
#[test]
#[ignore]
fn live_import_from_discord() {
    let dir = std::env::var_os("DISCORD_ASSETS_OUT").map(PathBuf::from).unwrap_or_else(|| tmp("live"));
    let say = |s: &str| println!("{s}");
    let t = std::time::Instant::now();
    let o = import::run(&net::Net::new(), &dir, extract::ICONS, &AtomicBool::new(false), &say).unwrap();
    println!("{o:?} in {:?} -> {}", t.elapsed(), dir.display());
    assert_eq!(o, import::Outcome { fonts: FONTS.len(), icons: extract::ICONS.len(), missing: vec![] });
    for ic in extract::ICONS {
        let svg = std::fs::read_to_string(dir.join(ic.file)).unwrap();
        assert_eq!(extract::signature(&svg), ic.sig, "{}: found by name, but its shape changed", ic.export);
    }
}

#[test]
fn the_theme_names_exactly_the_files_the_importer_writes() {
    let m: serde_json::Value = serde_json::from_str(include_str!("../../../themes/discord/webox-ui.json")).unwrap();
    assert_eq!(m["id"], THEME);
    assert_eq!(m["userAssets"], true);
    let mut named: Vec<&str> = m["fonts"].as_object().unwrap().values().chain(m["icons"].as_object().unwrap().values())
        .map(|v| v.as_str().unwrap().strip_prefix("user:").expect("every font and icon is imported")).collect();
    named.sort();
    named.dedup();
    // gg sans 600 is imported too (Discord's headings), but Webox has three font slots.
    let mut written: Vec<&str> = FONTS.iter().map(|f| f.1).filter(|f| !f.ends_with("600.ttf")).chain(extract::ICONS.iter().map(|i| i.file)).collect();
    written.sort();
    assert_eq!(named, written);
}
