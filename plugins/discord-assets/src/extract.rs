//! Finds the Discord theme's assets in the files of Discord's web client, read as text: nothing from them runs.
//!
//! - [`asset_urls`]: the script and style files `https://discord.com/app` links.
//! - [`font_faces`]: the `@font-face` rules of the gg sans font in a style file.
//! - [`icon`]: an icon component in a script, found by its export name (`MicrophoneIcon:function(e){...}`) and turned into a
//!   plain SVG; [`icons`] lists every icon component of a script, so [`signature`] finds an icon whose export name changed.
//!
//! Hashed file names are never relied on: they change with every Discord release.
use sha2::{Digest, Sha256};

/// Where everything comes from. Every request goes to this origin, over https.
pub const ORIGIN: &str = "https://discord.com";
pub const APP: &str = "https://discord.com/app";

/// One icon the Discord theme uses: the file it is saved as (the theme's manifest names it), the export name of Discord's
/// component, and the signature of its shapes ([`signature`]), which finds it again when the export name changes.
pub struct Icon { pub file: &'static str, pub export: &'static str, pub sig: &'static str }

/// The icons the Discord theme maps onto Webox's icons (themes/discord/webox-ui.json).
pub const ICONS: &[Icon] = &[
    Icon { file: "icons/apps.svg", export: "AppsIcon", sig: "83cb6e1c9b508ef1" },
    Icon { file: "icons/arrow-small-left.svg", export: "ArrowSmallLeftIcon", sig: "54d722448306b1fe" },
    Icon { file: "icons/arrow-small-right.svg", export: "ArrowSmallRightIcon", sig: "9313b9698885ae01" },
    Icon { file: "icons/at.svg", export: "AtIcon", sig: "ad592a3eb411255d" },
    Icon { file: "icons/bell.svg", export: "BellIcon", sig: "f3466e05a59b8b3a" },
    Icon { file: "icons/chat.svg", export: "ChatIcon", sig: "f5bb8c59ee13c465" },
    Icon { file: "icons/circle-plus.svg", export: "CirclePlusIcon", sig: "661909d2b28fed6b" },
    Icon { file: "icons/circle-question.svg", export: "CircleQuestionIcon", sig: "23af8bd1ceedb0bd" },
    Icon { file: "icons/clyde.svg", export: "ClydeIcon", sig: "7d565bdf2dc105b5" },
    Icon { file: "icons/friends.svg", export: "FriendsIcon", sig: "4bbdd43d966c653a" },
    Icon { file: "icons/gif.svg", export: "GifIcon", sig: "c0d2f34acaebde72" },
    Icon { file: "icons/headphones.svg", export: "HeadphonesIcon", sig: "13b17889bfb9ae4d" },
    Icon { file: "icons/magnifying-glass.svg", export: "MagnifyingGlassIcon", sig: "a661dba11d58ec13" },
    Icon { file: "icons/microphone-slash.svg", export: "MicrophoneSlashIcon", sig: "c463152102ed2f86" },
    Icon { file: "icons/microphone.svg", export: "MicrophoneIcon", sig: "b3851d860a163287" },
    Icon { file: "icons/more-horizontal.svg", export: "MoreHorizontalIcon", sig: "7ef13e88856cb690" },
    Icon { file: "icons/phone-call.svg", export: "PhoneCallIcon", sig: "589b6c6ac5ed1e36" },
    Icon { file: "icons/pin.svg", export: "PinIcon", sig: "a9d939f7d4ce1c2d" },
    Icon { file: "icons/reaction.svg", export: "ReactionIcon", sig: "d728299324ab9b35" },
    Icon { file: "icons/screen-arrow.svg", export: "ScreenArrowIcon", sig: "b0c37554bb81461c" },
    Icon { file: "icons/settings.svg", export: "SettingsIcon", sig: "b7fd078cb3dc556e" },
    Icon { file: "icons/video.svg", export: "VideoIcon", sig: "baa41d15999eab85" },
    Icon { file: "icons/x-small.svg", export: "XSmallIcon", sig: "a94d827506b04063" },
];

/// The gg sans weights the theme uses, and the files they are saved as.
pub const FONTS: &[(u16, &str)] = &[(400, "fonts/gg-sans-400.ttf"), (500, "fonts/gg-sans-500.ttf"), (600, "fonts/gg-sans-600.ttf"), (700, "fonts/gg-sans-700.ttf")];
/// The font family, as Discord's style files name it.
pub const FAMILY: &str = "gg sans";

/// An asset path on Discord's origin: `/assets/<name>` with a plain file name.
fn asset_path(p: &str) -> bool {
    p.strip_prefix("/assets/").is_some_and(|n| !n.is_empty() && n.len() <= 128 && !n.starts_with('.') && n.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-' || b == b'_'))
}

/// A URL found in Discord's files, resolved against its origin: only `/assets/...` paths and absolute URLs of the same paths.
pub fn resolve(u: &str) -> Option<String> {
    let p = u.strip_prefix(ORIGIN).unwrap_or(u);
    asset_path(p).then(|| format!("{ORIGIN}{p}"))
}

/// The values of `attr="..."` in every tag named `tag` (`<script ... src="...">`).
fn tag_attrs<'a>(html: &'a str, tag: &str, attr: &str) -> Vec<&'a str> {
    let (open, key) = (format!("<{tag}"), format!(" {attr}=\""));
    let mut out = vec![];
    let mut rest = html;
    while let Some(i) = rest.find(&open) {
        let t = &rest[i..];
        let end = t.find('>').unwrap_or(t.len());
        if let Some(j) = t[..end].find(&key) {
            let v = &t[j + key.len()..end];
            if let Some(k) = v.find('"') { out.push(&v[..k]); }
        }
        rest = &t[end.max(1)..];
    }
    out
}

/// The script and style files `discord.com/app` loads, as absolute URLs, each once. The main bundle (`web.<hash>.js`), which
/// holds the icon components, comes first.
pub fn asset_urls(html: &str) -> (Vec<String>, Vec<String>) {
    let mut js: Vec<String> = vec![];
    for u in tag_attrs(html, "script", "src").into_iter().filter(|u| u.ends_with(".js")).filter_map(resolve) {
        if !js.contains(&u) { js.push(u) }
    }
    js.sort_by_key(|u| !u.rsplit('/').next().unwrap_or("").starts_with("web."));
    let mut css: Vec<String> = vec![];
    for u in tag_attrs(html, "link", "href").into_iter().filter(|u| u.ends_with(".css")).filter_map(resolve) {
        if !css.contains(&u) { css.push(u) }
    }
    (js, css)
}

/// The upright gg sans faces of a style file: (weight, WOFF2 URL).
pub fn font_faces(css: &str) -> Vec<(u16, String)> {
    let mut out = vec![];
    let mut rest = css;
    while let Some(i) = rest.find("@font-face") {
        let t = &rest[i..];
        let Some(open) = t.find('{') else { break };
        let Some(close) = t[open..].find('}') else { break };
        let body = &t[open + 1..open + close];
        rest = &t[open + close..];
        let (mut family, mut style, mut weight, mut src) = (None, "normal".to_string(), None, None);
        for decl in body.split(';') {
            let Some((k, v)) = decl.split_once(':') else { continue };
            let v = v.trim();
            match k.trim().to_ascii_lowercase().as_str() {
                "font-family" => family = Some(v.trim_matches(['"', '\'']).trim().to_ascii_lowercase()),
                "font-style" => style = v.to_ascii_lowercase(),
                "font-weight" => weight = v.parse::<u16>().ok(),
                "src" => src = woff2_url(v),
                _ => {}
            }
        }
        if let (Some(f), "normal", Some(w), Some(u)) = (family, style.as_str(), weight, src) {
            if f == FAMILY && !out.iter().any(|x: &(u16, String)| x.0 == w) { out.push((w, u)) }
        }
    }
    out
}

/// The first `url(...)` of a `src` list that is a WOFF2 file on Discord's origin.
fn woff2_url(src: &str) -> Option<String> {
    src.split("url(").skip(1).find_map(|part| {
        let u = part.split(')').next()?.trim().trim_matches(['"', '\'']);
        u.ends_with(".woff2").then(|| resolve(u)).flatten()
    })
}

/// The SVG of the icon component exported as `export` (`MicrophoneIcon`), if the script has it.
pub fn icon(js: &str, export: &str) -> Option<String> {
    let key = format!("{export}:function(");
    let mut from = 0;
    while let Some(i) = js[from..].find(&key) {
        let at = from + i;
        // A whole name: not the tail of a longer one (`SettingsIcon` in `UserSettingsIcon`).
        let whole = at == 0 || !js.as_bytes()[at - 1].is_ascii_alphanumeric() && js.as_bytes()[at - 1] != b'_' && js.as_bytes()[at - 1] != b'$';
        if whole { if let Some(svg) = svg_of(component(&js[at..])) { return Some(svg) } }
        from = at + key.len();
    }
    None
}

/// Every icon component of a script: (export name, SVG).
pub fn icons(js: &str) -> Vec<(String, String)> {
    let mut out = vec![];
    let key = "Icon:function(";
    let mut from = 0;
    while let Some(i) = js[from..].find(key) {
        let at = from + i;
        let start = js[..at].bytes().rposition(|b| !(b.is_ascii_alphanumeric() || b == b'_' || b == b'$')).map_or(0, |p| p + 1);
        let name = &js[start..at + 4];
        if name.starts_with(|c: char| c.is_ascii_uppercase()) {
            if let Some(svg) = svg_of(component(&js[at..])) { out.push((name.to_string(), svg)) }
        }
        from = at + key.len();
    }
    out
}

/// The text of one component: up to the end of its `return` (`}})`), at most 16 KB.
fn component(s: &str) -> &str {
    let mut end = s.len().min(16 << 10);
    while !s.is_char_boundary(end) { end -= 1 }
    let s = &s[..end];
    s.find("}})").map_or(s, |e| &s[..e + 3])
}

/// The shapes a component draws, as a 24 x 24 SVG in `currentColor`. Shapes filled with a colour that defaults to
/// "transparent" (Discord's secondary colours) are left out: Webox draws an icon in one colour.
pub fn svg_of(body: &str) -> Option<String> {
    let view_box = between(body, "viewBox:\"", "\"").unwrap_or("0 0 24 24");
    if !view_box.bytes().all(|b| b.is_ascii_digit() || b == b' ' || b == b'.' || b == b'-') { return None }
    // Variables whose default is "transparent": `secondaryColor:o="transparent"`.
    let transparent: Vec<&str> = body.match_indices("=\"transparent\"").filter_map(|(i, _)| {
        let head = &body[..i];
        let s = head.rfind(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '$')).map_or(0, |p| p + 1);
        let v = &head[s..];
        head[..s].ends_with(':').then_some(v)
    }).collect();
    let mut parts = String::new();
    let mut rest = body;
    while let Some(i) = rest.find("(\"") {
        let t = &rest[i + 2..];
        rest = t;
        let Some(q) = t.find('"') else { break };
        let tag = &t[..q];
        if !["path", "circle", "rect", "ellipse", "polygon"].contains(&tag) { continue }
        let Some(a) = t[q..].strip_prefix("\",{") else { continue };
        let Some(close) = a.find("})") else { continue };
        let attrs = &a[..close];
        if a[..close].contains('{') { continue }
        if let Some(el) = element(tag, attrs, &transparent) { parts.push_str(&el) }
    }
    (!parts.is_empty()).then(|| format!("<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"24\" height=\"24\" fill=\"none\" viewBox=\"{view_box}\">{parts}</svg>\n"))
}

fn between<'a>(s: &'a str, a: &str, b: &str) -> Option<&'a str> {
    let i = s.find(a)? + a.len();
    let j = s[i..].find(b)?;
    Some(&s[i..i + j])
}

/// One shape element from its JSX props (`fill:"string"==typeof o?o:o.css,fillRule:"evenodd",d:"M...",className:u`).
fn element(tag: &str, attrs: &str, transparent: &[&str]) -> Option<String> {
    let mut out: Vec<String> = vec![];
    for (k, v) in props(attrs) {
        let k = k.trim_matches('"');
        let quoted = v.len() >= 2 && v.starts_with('"') && v.ends_with('"') && !v[1..v.len() - 1].contains('"');
        let text = if quoted { Some(&v[1..v.len() - 1]) } else if !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit() || b == b'.' || b == b'-') { Some(v) } else { None };
        if k == "fill" {
            let keep = matches!(text, Some("none" | "transparent"));
            if !keep && transparent.iter().any(|t| refers_to(v, t)) { return None }
            out.push(format!("fill=\"{}\"", if keep { text.unwrap_or_default() } else { "currentColor" }));
            continue;
        }
        let Some(text) = text else { continue };
        if k == "className" || text.contains(['<', '>', '&']) { continue }
        let name = match k {
            "fillRule" => "fill-rule", "clipRule" => "clip-rule", "strokeWidth" => "stroke-width",
            "strokeLinecap" => "stroke-linecap", "strokeLinejoin" => "stroke-linejoin",
            "d" | "cx" | "cy" | "r" | "rx" | "ry" | "x" | "y" | "width" | "height" | "points" | "transform" => k,
            _ => continue,
        };
        out.push(format!("{name}=\"{text}\""));
    }
    if !out.iter().any(|o| o.starts_with("fill=")) { out.push("fill=\"currentColor\"".into()) }
    Some(format!("<{tag} {}/>", out.join(" ")))
}

/// Whether a JS expression mentions the variable `var` as a whole word.
fn refers_to(expr: &str, var: &str) -> bool {
    expr.match_indices(var).any(|(i, _)| {
        let word = |b: Option<&u8>| b.is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'$');
        !word(i.checked_sub(1).and_then(|j| expr.as_bytes().get(j))) && !word(expr.as_bytes().get(i + var.len()))
    })
}

/// `key:value` pairs split at top-level commas (commas inside strings stay).
fn props(s: &str) -> Vec<(&str, &str)> {
    let mut out = vec![];
    let (mut start, mut quote) = (0, false);
    for (i, b) in s.bytes().enumerate() {
        match b {
            b'"' => quote = !quote,
            b',' if !quote => { push_prop(&s[start..i], &mut out); start = i + 1 }
            _ => {}
        }
    }
    push_prop(&s[start..], &mut out);
    out
}
fn push_prop<'a>(p: &'a str, out: &mut Vec<(&'a str, &'a str)>) {
    // The key ends at the first ':' outside a string (`"string"==typeof o?o:o.css` keeps its own ':').
    if let Some(i) = p.find(':') { out.push((p[..i].trim(), p[i + 1..].trim())) }
}

/// The signature of an icon's shapes: the first 16 hex digits of the SHA-256 of its path data (`d`), joined by `|`.
pub fn signature(svg: &str) -> String {
    let ds: Vec<&str> = svg.match_indices(" d=\"").filter_map(|(i, m)| { let v = &svg[i + m.len()..]; v.find('"').map(|e| &v[..e]) }).collect();
    Sha256::digest(ds.join("|").as_bytes()).iter().take(8).map(|b| format!("{b:02x}")).collect()
}
