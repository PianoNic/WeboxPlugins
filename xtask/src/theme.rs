//! Theme packages (`themes/<name>/`): data-only folders with a `webox-ui.json` manifest (Webox's docs/plugins.md, "Themes").
//! The index lists each as `"kind": "theme"` with one `"any"` file: the folder as a zip, built here the same way every time
//! (stored entries, sorted names, a fixed time), so an unchanged theme keeps its SHA-256. `README.md` stays out of the zip.
use crate::meta::valid_pkg;
use crate::R;
use serde_json::Value;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub struct ThemeMeta {
    pub name: String, pub pkg: String, pub version: String, pub description: String, pub authors: Vec<String>,
    pub homepage: Option<String>, pub min_webox: Option<String>,
    /// The theme's folder.
    pub dir: PathBuf,
}

/// The repository's `themes/` folder.
pub fn root() -> PathBuf { Path::new(env!("CARGO_MANIFEST_DIR")).join("../themes") }

/// Every theme under `root` (none when the folder is missing), checked: schema, reverse-DNS id, version, name, description.
pub fn read(root: &Path) -> R<Vec<ThemeMeta>> {
    let Ok(rd) = std::fs::read_dir(root) else { return Ok(vec![]) };
    let mut dirs: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
    dirs.sort();
    let mut out: Vec<ThemeMeta> = vec![];
    for dir in dirs {
        let f = dir.join("webox-ui.json");
        let at = f.display().to_string();
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&f).map_err(|e| format!("{at}: {e}"))?).map_err(|e| format!("{at}: {e}"))?;
        let s = |k: &str| v[k].as_str().map(str::trim).filter(|s| !s.is_empty()).map(String::from);
        if v["schema"] != "webox-ui/1" { return Err(format!("{at}: schema must be \"webox-ui/1\"")) }
        let pkg = s("id").ok_or(format!("{at}: id missing"))?;
        if !valid_pkg(&pkg) { return Err(format!("{at}: id '{pkg}' is not a reverse-DNS id")) }
        if out.iter().any(|t| t.pkg == pkg) { return Err(format!("theme id '{pkg}' is used twice")) }
        let version = s("version").ok_or(format!("{at}: version missing"))?;
        semver::Version::parse(&version).map_err(|e| format!("{at}: version {version}: {e}"))?;
        let min_webox = s("minWebox");
        if let Some(m) = &min_webox { semver::Version::parse(m).map_err(|e| format!("{at}: minWebox {m}: {e}"))?; }
        let authors = match &v["authors"] { Value::Array(a) => a.iter().filter_map(Value::as_str).map(String::from).collect(), Value::String(a) => vec![a.clone()], _ => vec![] };
        out.push(ThemeMeta { name: s("name").ok_or(format!("{at}: name missing"))?, pkg, version,
            description: s("description").ok_or(format!("{at}: description missing"))?, authors, homepage: s("homepage"), min_webox, dir });
    }
    Ok(out)
}

/// The files of a theme folder that go into its zip: (name inside the zip, path), sorted, `README.md` left out.
pub fn files(dir: &Path) -> R<Vec<(String, PathBuf)>> {
    let mut out = vec![];
    let mut todo = vec![(dir.to_path_buf(), String::new())];
    while let Some((d, prefix)) = todo.pop() {
        for e in std::fs::read_dir(&d).map_err(|e| format!("{}: {e}", d.display()))?.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            let rel = format!("{prefix}{name}");
            if e.path().is_dir() { todo.push((e.path(), format!("{rel}/"))); continue }
            if rel == "README.md" { continue }
            if name.starts_with('.') || rel.contains(['\\', ':']) { return Err(format!("{}: not a file name a theme may contain", e.path().display())) }
            out.push((rel, e.path()));
        }
    }
    out.sort();
    Ok(out)
}

/// The theme folder as a zip (see the module comment).
pub fn zip(dir: &Path) -> R<Vec<u8>> {
    let mut list = vec![];
    for (name, p) in files(dir)? { list.push((name, std::fs::read(&p).map_err(|e| format!("{}: {e}", p.display()))?)); }
    Ok(write_zip(&list))
}

fn crc32(data: &[u8]) -> u32 {
    let mut c = !0u32;
    for &b in data {
        c ^= u32::from(b);
        for _ in 0..8 { c = if c & 1 != 0 { (c >> 1) ^ 0xEDB8_8320 } else { c >> 1 } }
    }
    !c
}

/// A zip of stored entries with a fixed date (1980-01-01), readable by Webox's theme reader.
pub fn write_zip(files: &[(String, Vec<u8>)]) -> Vec<u8> {
    let (mut out, mut dir) = (vec![], vec![]);
    for (name, data) in files {
        let off = out.len() as u32;
        let head = |sig: &[u8], central: bool| {
            let mut h = sig.to_vec();
            if central { h.extend(20u16.to_le_bytes()); }
            // version needed, flags (bit 11: UTF-8 names), method 0, time 00:00, date 1980-01-01
            h.extend(20u16.to_le_bytes()); h.extend(0x0800u16.to_le_bytes()); h.extend(0u16.to_le_bytes());
            h.extend(0u16.to_le_bytes()); h.extend(0x0021u16.to_le_bytes());
            h.extend(crc32(data).to_le_bytes()); h.extend((data.len() as u32).to_le_bytes()); h.extend((data.len() as u32).to_le_bytes());
            h.extend((name.len() as u16).to_le_bytes()); h.extend(0u16.to_le_bytes());
            if central { h.extend([0u8; 10]); h.extend(off.to_le_bytes()); }
            h.extend(name.as_bytes());
            h
        };
        out.extend(head(b"PK\x03\x04", false));
        out.extend(data);
        dir.extend(head(b"PK\x01\x02", true));
    }
    let at = out.len() as u32;
    out.extend(&dir);
    out.extend(b"PK\x05\x06"); out.extend([0u8; 4]);
    out.extend((files.len() as u16).to_le_bytes()); out.extend((files.len() as u16).to_le_bytes());
    out.extend((dir.len() as u32).to_le_bytes()); out.extend(at.to_le_bytes()); out.extend(0u16.to_le_bytes());
    out
}
