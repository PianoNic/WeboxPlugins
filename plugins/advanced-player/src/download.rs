//! A download to disk: streamed (never the whole file in memory) into `<file>.part`, which becomes the file only when it is
//! complete and really the type it claims to be; on any failure or cancel nothing stays.
use crate::argon::error_text;
use crate::i18n::t;
use crate::net::Net;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

/// Largest file.
const MAX: u64 = 16 << 30;

/// Why a download ended early.
#[derive(Debug, PartialEq)]
pub enum End { Cancelled, Failed(String) }

/// The first bytes are the kind of file `ext` says.
fn looks_like(ext: &str, head: &[u8]) -> bool {
    match ext {
        "mp4" | "m4a" => head.get(4..8) == Some(b"ftyp"),
        "webm" => head.starts_with(&[0x1A, 0x45, 0xDF, 0xA3]),
        "mp3" => head.starts_with(b"ID3") || (head.first() == Some(&0xFF) && head.get(1).is_some_and(|b| b & 0xE0 == 0xE0)),
        "ogg" | "opus" => head.starts_with(b"OggS"),
        _ => false,
    }
}

fn part(path: &Path) -> PathBuf { let mut s = path.as_os_str().to_os_string(); s.push(".part"); PathBuf::from(s) }

fn disk(e: std::io::Error) -> End { End::Failed(t("The file can't be written: {e}").replace("{e}", &e.to_string())) }

/// Copies `from` into `path`; `total` 0 = unknown.
fn store(mut from: impl Read, path: &Path, ext: &str, total: u64, cancelled: &dyn Fn() -> bool, progress: &mut dyn FnMut(u64)) -> Result<(), End> {
    let tmp = part(path);
    // Only a new file: whatever else lies there is not ours to overwrite.
    let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(&tmp).map_err(disk)?;
    let mut run = || -> Result<(), End> {
        let mut buf = vec![0u8; 64 * 1024];
        let (mut got, mut head) = (0u64, vec![]);
        loop {
            if cancelled() { return Err(End::Cancelled); }
            let n = match from.read(&mut buf) {
                Ok(n) => n,
                Err(_) if cancelled() => return Err(End::Cancelled),
                Err(_) => return Err(End::Failed(t("The connection was lost."))),
            };
            if n == 0 { break; }
            if head.len() < 16 {
                head.extend_from_slice(&buf[..n.min(16)]);
                if head.len() >= 16 && !looks_like(ext, &head) { return Err(End::Failed(t("The server sent something other than the chosen file."))); }
            }
            got += n as u64;
            if got > MAX { return Err(End::Failed(t("The file is too large."))); }
            f.write_all(&buf[..n]).map_err(disk)?;
            progress(got);
        }
        if got == 0 || (total > 0 && got != total) { return Err(End::Failed(t("The connection was lost."))); }
        if !looks_like(ext, &head) { return Err(End::Failed(t("The server sent something other than the chosen file."))); }
        f.sync_all().map_err(disk)
    };
    let r = run();
    drop(f);
    // The save dialog asked before an existing file is replaced.
    let r = r.and_then(|()| std::fs::rename(&tmp, path).map_err(disk));
    if r.is_err() { let _ = std::fs::remove_file(&tmp); }
    r
}

pub fn run(net: &Net, url: &str, ext: &str, path: &Path, cancelled: &dyn Fn() -> bool, progress: &mut dyn FnMut(u64, u64)) -> Result<(), End> {
    let r = net.get(url).map_err(|e| if cancelled() { End::Cancelled } else { End::Failed(error_text(e)) })?;
    let kind = r.content_type().to_ascii_lowercase();
    if !kind.starts_with("video/") && !kind.starts_with("audio/") { return Err(End::Failed(t("The server sent something other than the chosen file."))); }
    let total = r.header("Content-Length").and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
    if total > MAX { return Err(End::Failed(t("The file is too large."))); }
    store(r.into_reader(), path, ext, total, cancelled, &mut |got| progress(got, total))?;
    mark(path);
    Ok(())
}

/// Mark-of-the-Web, as Webox puts on files from chats.
fn mark(path: &Path) {
    #[cfg(windows)]
    {
        let mut ads = path.as_os_str().to_os_string();
        ads.push(":Zone.Identifier");
        let _ = std::fs::write(PathBuf::from(ads), "[ZoneTransfer]\r\nZoneId=3\r\n");
    }
    #[cfg(not(windows))]
    let _ = path;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(n: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("advanced-player-{n}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }
    fn mp4(n: usize) -> Vec<u8> { let mut v = b"\0\0\0\x20ftypisom".to_vec(); v.resize(n, 7); v }
    fn left(d: &Path) -> Vec<String> { std::fs::read_dir(d).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect() }

    #[test]
    fn a_complete_file_is_saved_and_a_chosen_one_replaced() {
        let d = dir("ok");
        let p = d.join("a.mp4");
        std::fs::write(&p, b"old").unwrap();
        let mut seen = 0;
        assert_eq!(store(&mp4(200_000)[..], &p, "mp4", 200_000, &|| false, &mut |g| seen = g), Ok(()));
        assert_eq!((std::fs::metadata(&p).unwrap().len(), seen, left(&d)), (200_000, 200_000, vec!["a.mp4".to_string()]));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn nothing_stays_after_a_failure_or_cancel() {
        let d = dir("bad");
        let p = d.join("a.mp4");
        let mut none = |_| {};
        assert!(matches!(store(&mp4(1000)[..], &p, "mp4", 2000, &|| false, &mut none), Err(End::Failed(_))), "cut short");
        assert!(matches!(store(&b"<html>not a video at all</html>"[..], &p, "mp4", 0, &|| false, &mut none), Err(End::Failed(_))), "a web page");
        assert!(matches!(store(&b""[..], &p, "mp4", 0, &|| false, &mut none), Err(End::Failed(_))));
        let n = std::cell::Cell::new(0);
        assert_eq!(store(&mp4(500_000)[..], &p, "mp4", 0, &|| { n.set(n.get() + 1); n.get() > 3 }, &mut none), Err(End::Cancelled));
        assert_eq!(left(&d), Vec::<String>::new());
        // A file that is already called ".part" is not ours.
        std::fs::write(d.join("a.mp4.part"), b"theirs").unwrap();
        assert!(matches!(store(&mp4(1000)[..], &p, "mp4", 0, &|| false, &mut none), Err(End::Failed(_))));
        assert_eq!(std::fs::read(d.join("a.mp4.part")).unwrap(), b"theirs");
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn types_are_checked_by_content() {
        assert!(looks_like("webm", &[0x1A, 0x45, 0xDF, 0xA3, 0]) && looks_like("mp3", b"ID3\x04") && looks_like("mp3", &[0xFF, 0xFB]) && looks_like("opus", b"OggS"));
        assert!(!looks_like("mp4", b"MZ\x90\0") && !looks_like("exe", b"MZ") && !looks_like("mp3", b"") && !looks_like("m4a", b"\0\0\0"));
    }
}
