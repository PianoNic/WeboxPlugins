//! The OutNote bridge (bridge.py) as a child process, spoken to in JSON lines, ended in `stop` (its stdin closes; it is killed
//! when it does not end by itself).
//!
//! It runs as the frozen bridge built into this library (frozen/, build.rs): one executable with Python, OutNote and its
//! dependencies, written to the plugin's folder on first use, its SHA-256 checked before every start. A build without it, or the
//! "Use my own Python" setting, runs bridge.py with a Python that has the pinned OutNote instead.
//!
//! Threads: one reads what the bridge says (and sets it up or tries the Pythons), one writes the commands; `stop` joins both.
use crate::{say, Event, OUTNOTE};
use sha2::{Digest, Sha256};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

const BRIDGE: &str = include_str!("bridge.py");
/// The frozen bridge and its SHA-256 (build.rs); both empty in a build without it.
const FROZEN: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/bridge.bin"));
const FROZEN_SHA256: &str = include_str!(concat!(env!("OUT_DIR"), "/bridge.sha256"));
/// The folder in the plugin's folder that holds the frozen bridge, and nothing else.
const FROZEN_DIR: &str = "bridge";
/// A line longer than this is not read on (the bridge is stopped).
const LINE_MAX: u64 = 64 << 20;
/// How long the bridge may take to end by itself.
const GRACE: Duration = Duration::from_secs(2);

/// This build carries the frozen bridge.
pub fn frozen() -> bool { !FROZEN_SHA256.is_empty() }

/// One way to start the bridge: an executable, or a Python command (bridge.py goes with `-c`).
#[derive(Clone, Debug, PartialEq)]
enum Way { Exe(PathBuf), Python(Vec<String>) }

/// The Pythons to try: the configured one, else what the system calls Python.
fn candidates(setting: &str) -> Vec<Vec<String>> {
    if !setting.trim().is_empty() { return vec![vec![setting.trim().into()]]; }
    let l: &[&[&str]] = if cfg!(windows) { &[&["py", "-3"], &["python"]] } else { &[&["python3"], &["python"]] };
    l.iter().map(|c| c.iter().map(|s| s.to_string()).collect()).collect()
}

fn sha256_file(p: &Path) -> std::io::Result<String> {
    let mut h = Sha256::new();
    std::io::copy(&mut std::fs::File::open(p)?, &mut h)?;
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// The frozen bridge in `dir/bridge/`, named by OutNote's version and the executable's SHA-256: written when it is missing or
/// its hash is not the one built in, and checked either way; every other file there (an older version) is deleted.
fn install(dir: &Path, exe: &[u8], sha256: &str) -> std::io::Result<PathBuf> {
    let bin = dir.join(FROZEN_DIR);
    std::fs::create_dir_all(&bin)?;
    let name = format!("outnote-bridge-{OUTNOTE}-{}{}", &sha256[..16], std::env::consts::EXE_SUFFIX);
    let path = bin.join(&name);
    if !sha256_file(&path).is_ok_and(|s| s == sha256) {
        let part = bin.join(format!("{name}.part"));
        let mut o = std::fs::OpenOptions::new();
        o.write(true).create(true).truncate(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o700); // executable, for this user only
        o.open(&part)?.write_all(exe)?;
        if sha256_file(&part)? != sha256 {
            let _ = std::fs::remove_file(&part);
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "the written bridge does not match its hash"));
        }
        let _ = std::fs::remove_file(&path);
        std::fs::rename(&part, &path)?;
    }
    for e in std::fs::read_dir(&bin)?.flatten() {
        if e.file_name() != name.as_str() { let _ = std::fs::remove_file(e.path()); }
    }
    Ok(path)
}

/// The ways to try, in order. Err: the frozen bridge could not be set up.
fn ways(python: &str, dir: &Path) -> std::io::Result<Vec<Way>> {
    if python.trim().is_empty() && frozen() { return Ok(vec![Way::Exe(install(dir, FROZEN, FROZEN_SHA256)?)]); }
    Ok(candidates(python).into_iter().map(Way::Python).collect())
}

fn spawn(way: &Way, dir: &Path) -> std::io::Result<Child> {
    let mut c = match way {
        Way::Exe(p) => Command::new(p),
        Way::Python(py) => {
            let mut c = Command::new(&py[0]);
            // -E / -P: neither PYTHON* variables nor the folder add code (the frozen bridge reads neither).
            c.args(&py[1..]).args(["-E", "-P", "-X", "utf8", "-u", "-c", BRIDGE]);
            c
        }
    };
    // No shell, and no argument but the fixed ones above.
    c.current_dir(dir).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut r = c.spawn();
    // A virus scanner may hold a just-written executable for a moment (ERROR_SHARING_VIOLATION).
    for _ in 0..5 {
        if !(matches!(way, Way::Exe(_)) && r.as_ref().is_err_and(|e| e.raw_os_error() == Some(32))) { break }
        std::thread::sleep(Duration::from_millis(400));
        r = c.spawn();
    }
    r
}

/// Ends the bridge for good. The frozen bridge is two processes (a starter that unpacks it, then Python): both go.
fn kill(c: &mut Child) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let root = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
        let _ = Command::new(Path::new(&root).join("System32").join("taskkill.exe")).args(["/F", "/T", "/PID", &c.id().to_string()])
            .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).creation_flags(0x0800_0000).status();
    }
    #[cfg(unix)]
    {
        // The starter passes SIGTERM on to Python (SIGKILL it cannot).
        if Command::new("kill").args(["-TERM", &c.id().to_string()]).stderr(Stdio::null()).status().is_ok_and(|s| s.success()) {
            let end = Instant::now() + Duration::from_secs(1);
            while Instant::now() < end && c.try_wait().is_ok_and(|s| s.is_none()) { std::thread::sleep(Duration::from_millis(10)); }
        }
    }
    let _ = c.kill();
    let _ = c.wait();
}

#[derive(Default)]
struct State { child: Option<Child>, commands: Option<Sender<String>>, stopping: bool }
fn lock(s: &Mutex<State>) -> MutexGuard<'_, State> { s.lock().unwrap_or_else(|e| e.into_inner()) }

/// A running bridge (or the search for a Python).
pub struct Bridge { state: Arc<Mutex<State>>, reader: Option<JoinHandle<()>> }

impl Bridge {
    /// Starts the bridge in `dir` with `first` as its first command; `on` gets what it says, on the reading thread.
    pub fn start(python: &str, dir: PathBuf, first: String, on: impl Fn(Event) + Send + 'static) -> Bridge {
        let state = Arc::new(Mutex::new(State::default()));
        let (st, python) = (state.clone(), python.to_string());
        let reader = std::thread::spawn(move || match ways(&python, &dir) {
            Ok(list) => run(&list, &dir, &first, &st, &on),
            Err(_) => on(Event::Broken),
        });
        Bridge { state, reader: Some(reader) }
    }
    pub fn finished(&self) -> bool { self.reader.as_ref().is_none_or(JoinHandle::is_finished) }
    /// False: the bridge is not running.
    pub fn send(&self, command: &serde_json::Value) -> bool {
        lock(&self.state).commands.as_ref().is_some_and(|c| c.send(command.to_string()).is_ok())
    }
    /// Ends the bridge and its threads.
    pub fn stop(&mut self) {
        {
            let mut s = lock(&self.state);
            s.stopping = true;
            s.commands = None; // the writer ends and closes the bridge's stdin
        }
        let Some(reader) = self.reader.take() else { return };
        let end = Instant::now() + GRACE;
        while !reader.is_finished() {
            if Instant::now() >= end {
                if let Some(c) = &mut lock(&self.state).child { kill(c); }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = reader.join();
    }
}
impl Drop for Bridge { fn drop(&mut self) { self.stop(); } }

/// The reading thread: tries the ways until one says hello, then passes on what the bridge says until it ends.
fn run(list: &[Way], dir: &Path, first: &str, state: &Mutex<State>, on: &dyn Fn(Event)) {
    for way in list {
        let Ok(mut child) = spawn(way, dir) else { continue };
        let (Some(mut stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else { continue };
        let (tx, rx) = channel::<String>();
        let writer = {
            let mut s = lock(state);
            if s.stopping { drop(stdin); kill(&mut child); return; }
            let _ = tx.send(first.to_string());
            (s.child, s.commands) = (Some(child), Some(tx));
            std::thread::spawn(move || while let Ok(l) = rx.recv() { if writeln!(stdin, "{l}").and_then(|_| stdin.flush()).is_err() { break } })
        };
        let mut found = false;
        let mut out = BufReader::new(stdout);
        let mut line = String::new();
        loop {
            line.clear();
            match std::io::Read::take(&mut out, LINE_MAX).read_line(&mut line) { Ok(n) if n > 0 && line.ends_with('\n') => {} _ => break }
            match say(&line) {
                Some(Event::Hello) => found = true,
                Some(e) if found => on(e),
                _ => {}
            }
        }
        let child = { let mut s = lock(state); s.commands = None; s.child.take() };
        if let Some(mut c) = child { kill(&mut c); }
        let _ = writer.join();
        if found { on(Event::Ended); return; }
        if lock(state).stopping { return; }
    }
    on(if matches!(list, [Way::Exe(_)]) { Event::Broken } else { Event::NoPython });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::mpsc::RecvTimeoutError;

    /// The system's Python, if the tests may use one.
    fn python() -> Option<Vec<String>> {
        candidates("").into_iter().find(|c| Command::new(&c[0]).args(&c[1..]).args(["-E", "-P", "-c", ""]).stderr(Stdio::null()).status().is_ok_and(|s| s.success()))
    }

    #[test]
    fn the_configured_python_is_the_only_one_tried() {
        assert_eq!(candidates(" /opt/py/bin/python "), vec![vec!["/opt/py/bin/python".to_string()]]);
        assert!(candidates("").len() == 2);
    }

    #[test]
    fn no_python_is_said_and_leaves_nothing_running() {
        let (tx, rx) = channel();
        let mut b = Bridge::start("/no/such/python", std::env::temp_dir(), "{}".into(), move |e| { let _ = tx.send(e); });
        assert_eq!(rx.recv_timeout(Duration::from_secs(10)).unwrap(), Event::NoPython);
        b.stop();
        assert!(b.finished() && !b.send(&json!({})));
    }

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("outnote-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A frozen bridge from frozen/dist (frozen/build.py); CI (OUTNOTE_BRIDGE_REQUIRED=1) fails without it.
    fn built(name: &str) -> Option<PathBuf> {
        let p = Path::new(env!("CARGO_MANIFEST_DIR")).join("frozen/dist").join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
        if p.is_file() { return Some(p) }
        assert!(std::env::var("OUTNOTE_BRIDGE_REQUIRED").as_deref() != Ok("1"), "{} missing", p.display());
        eprintln!("{} not built: skipped", p.display());
        None
    }

    /// The bridge run by Python against a stand-in `outnote` package (tests/fake).
    #[test]
    fn the_bridge_speaks_to_outnote_and_ends_with_its_input() {
        let Some(py) = python() else { eprintln!("no Python 3.11+: skipped"); return };
        let dir = temp("python");
        // The fake package goes in front through a wrapper of its own: -E and -P keep every other way shut.
        let fake = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fake");
        let src = format!("import sys; sys.path.insert(0, {:?})\n{BRIDGE}", fake.to_string_lossy());
        let cmd = || { let mut c = Command::new(&py[0]); c.args(&py[1..]).args(["-E", "-P", "-X", "utf8", "-u", "-c", &src]); c };
        sign_in(&cmd, &dir);
        talk(&mut cmd(), &dir);
    }

    /// The same, frozen: the executable frozen/build.py --fake makes with the stand-in package in it.
    #[test]
    fn the_frozen_bridge_speaks_to_outnote_and_ends_with_its_input() {
        let Some(exe) = built("outnote-bridge-fake") else { return };
        let dir = temp("frozen");
        let path = install(&dir, &std::fs::read(&exe).unwrap(), &sha256_file(&exe).unwrap()).unwrap();
        sign_in(&|| Command::new(&path), &dir);
        talk(&mut Command::new(&path), &dir);
    }

    /// The real frozen bridge, as built into this library: written out, checked, and its self-test passes (OutNote and the
    /// native modules load). It asks no one.
    #[test]
    fn the_built_in_bridge_runs() {
        if !frozen() { assert!(built("outnote-bridge").is_none()); return }
        let dir = temp("built-in");
        let Ok(list) = ways("", &dir) else { panic!("not set up") };
        let [Way::Exe(path)] = &list[..] else { panic!("{list:?}") };
        let out = Command::new(path).arg("--version").stdin(Stdio::null()).output().unwrap();
        assert!(out.status.success());
        let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!((&v["bridge"], &v["outnote"]), (&json!(OUTNOTE), &json!(OUTNOTE)));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_bridge_is_written_once_checked_every_time_and_old_ones_go() {
        let dir = temp("install");
        let (exe, sha) = (b"new bridge".as_slice(), format!("{:x}", Sha256::digest(b"new bridge")));
        let bin = dir.join(FROZEN_DIR);
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(bin.join("outnote-bridge-2.3.0-0123456789abcdef"), "old").unwrap();
        let p = install(&dir, exe, &sha).unwrap();
        assert_eq!(p.file_name().unwrap().to_string_lossy(), format!("outnote-bridge-{OUTNOTE}-{}{}", &sha[..16], std::env::consts::EXE_SUFFIX));
        assert_eq!(std::fs::read(&p).unwrap(), exe);
        assert_eq!(std::fs::read_dir(&bin).unwrap().count(), 1);
        #[cfg(unix)]
        assert_eq!(std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(&p).unwrap().permissions()) & 0o777, 0o700);
        // Changed on disk: written again.
        std::fs::write(&p, "changed").unwrap();
        assert_eq!(std::fs::read(install(&dir, exe, &sha).unwrap()).unwrap(), exe);
        // Bytes that do not match the hash are never left to run.
        assert!(install(&dir, b"other", &format!("{:x}", Sha256::digest(b"x"))).is_err());
        assert_eq!(std::fs::read_dir(&bin).unwrap().count(), 1);
        let _ = std::fs::remove_dir_all(dir);
    }

    fn open(cmd: &mut Command, dir: &Path) -> (Child, std::process::ChildStdin, std::sync::mpsc::Receiver<serde_json::Value>) {
        let mut c = cmd.current_dir(dir).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        let (stdin, out, (tx, rx)) = (c.stdin.take().unwrap(), c.stdout.take().unwrap(), channel());
        std::thread::spawn(move || for l in BufReader::new(out).lines().map_while(Result::ok) { let _ = tx.send(serde_json::from_str::<serde_json::Value>(&l).unwrap()); });
        (c, stdin, rx)
    }
    fn until(rx: &std::sync::mpsc::Receiver<serde_json::Value>, want: &dyn Fn(&serde_json::Value) -> bool) -> serde_json::Value {
        loop {
            match rx.recv_timeout(Duration::from_secs(20)) { Ok(v) if want(&v) => return v, Ok(_) => {}, Err(RecvTimeoutError::Timeout) => panic!("the bridge said nothing more"), Err(e) => panic!("{e}") }
        }
    }
    /// Nothing the bridge did bound a socket to an address other than the loopback one (the stand-in OutNote notes any in
    /// listened.txt): such a socket makes Windows ask to let the bridge through its firewall.
    fn listened_on_nothing(dir: &Path) {
        if let Ok(l) = std::fs::read_to_string(dir.join("listened.txt")) { panic!("the bridge bound a socket to {}", l.trim()) }
    }
    fn ended(c: &mut Child) {
        let end = Instant::now() + Duration::from_secs(10);
        while c.try_wait().unwrap().is_none() { assert!(Instant::now() < end, "still running"); std::thread::sleep(Duration::from_millis(10)); }
    }

    /// The browser sign-in: Microsoft's page is opened (the stand-in `webbrowser` notes it), the pasted address finishes it and
    /// the token is saved; a refusal comes back with Microsoft's words.
    fn sign_in(cmd: &dyn Fn() -> Command, dir: &Path) {
        let _ = std::fs::remove_file(dir.join("outnote-token"));
        let (mut c, mut stdin, rx) = open(&mut cmd(), dir);
        writeln!(stdin, "{}", json!({ "op": "start", "signin": true })).unwrap();
        let b = until(&rx, &|v| v["event"] == "browser");
        assert!(b["uri"].as_str().unwrap().starts_with("https://login.microsoftonline.com/"));
        assert_eq!(std::fs::read_to_string(dir.join("browser.txt")).unwrap(), b["uri"].as_str().unwrap());
        assert!(say(&b.to_string()).is_some_and(|e| matches!(e, Event::Browser { .. })));
        writeln!(stdin, "{}", json!({ "op": "paste", "url": "https://login.microsoftonline.com/common/oauth2/nativeclient?code=one-time&state=s" })).unwrap();
        assert_eq!(until(&rx, &|v| v["event"] == "signed_in"), json!({ "event": "signed_in", "asked": true }));
        assert_eq!(std::fs::read_to_string(dir.join("outnote-token")).unwrap(), "fake");
        drop(stdin);
        ended(&mut c);
        listened_on_nothing(dir);

        std::fs::remove_file(dir.join("outnote-token")).unwrap();
        let (mut c, mut stdin, rx) = open(&mut cmd(), dir);
        writeln!(stdin, "{}", json!({ "op": "start", "signin": true })).unwrap();
        until(&rx, &|v| v["event"] == "browser");
        writeln!(stdin, "{}", json!({ "op": "paste", "url": "https://login.microsoftonline.com/common/oauth2/nativeclient?error=access_denied&error_description=AADSTS53003%3A+Access+has+been+blocked+by+Conditional+Access+policies." })).unwrap();
        let o = until(&rx, &|v| v["event"] == "signed_out");
        assert_eq!(o["text"], "Microsoft refused the sign-in.");
        assert_eq!(o["detail"], "Sign-in failed: access_denied: AADSTS53003: Access has been blocked by Conditional Access policies.");
        ended(&mut c);
        assert!(!dir.join("outnote-token").exists());
    }

    /// Chats, messages, live, sending, errors, and the bridge's end, against the stand-in OutNote.
    fn talk(cmd: &mut Command, dir: &Path) {
        std::fs::write(dir.join("outnote-token"), "fake").unwrap();
        let mut c = cmd.current_dir(dir).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        let mut stdin = c.stdin.take().unwrap();
        let (tx, rx) = channel();
        let out = c.stdout.take().unwrap();
        let reader = std::thread::spawn(move || for l in BufReader::new(out).lines().map_while(Result::ok) { let _ = tx.send(serde_json::from_str::<serde_json::Value>(&l).unwrap()); });
        let next = |want: &dyn Fn(&serde_json::Value) -> bool| loop {
            match rx.recv_timeout(Duration::from_secs(20)) { Ok(v) if want(&v) => return v, Ok(_) => {}, Err(RecvTimeoutError::Timeout) => panic!("the bridge said nothing more"), Err(e) => panic!("{e}") }
        };
        let method = |m: &'static str| move |v: &serde_json::Value| v["method"] == m;
        assert_eq!(next(&|_| true)["event"], "hello");
        writeln!(stdin, "{}", json!({ "op": "start" })).unwrap();
        next(&|v| v["event"] == "signed_in");
        let l = next(&method("chats.spaces"));
        assert_eq!(l["args"], json!({ "label": "Teams", "spaces": [
            { "id": "c1", "title": "Anna Berg", "direct": true, "unread": true }, { "id": "c2", "title": "Project", "direct": false, "unread": false }] }));
        writeln!(stdin, "{}", json!({ "op": "opened", "space": "c1" })).unwrap();
        let m = next(&method("chats.messages"));
        assert_eq!((&m["args"]["space"], &m["args"]["replace"], &m["args"]["start"]), (&json!("c1"), &json!(true), &json!(true)));
        assert_eq!(m["args"]["messages"], json!([
            { "id": "2", "author": "Me", "author_id": "me", "text": "Hi\n[file: plan.pdf]", "html": "<p>Hi \u{1f600}</p><p>[file: plan.pdf]</p>", "mine": true, "published_ms": 1796126520000i64, "edited": true },
            { "id": "1", "author": "Anna Berg", "author_id": "u1", "text": "Hello & welcome", "html": "", "mine": false, "published_ms": 1796126460000i64, "edited": false }]));
        // Opened and on screen: marked read once.
        writeln!(stdin, "{}", json!({ "op": "read", "space": "c1", "id": "2" })).unwrap();
        assert_eq!(next(&method("chats.spaces"))["args"]["spaces"][0]["unread"], false);
        // Sent as typed, whatever characters are in it.
        writeln!(stdin, "{}", json!({ "op": "send", "space": "c1", "id": "s1", "text": "On my way; $(x) \"q\" ü" })).unwrap();
        assert_eq!(next(&|v| v["event"] == "sent"), json!({ "event": "sent", "id": "s1" }));
        assert_eq!(next(&method("chats.messages"))["args"]["messages"][0]["text"], "On my way; $(x) \"q\" ü");
        // A 429: said, and nothing is asked again before the named time.
        writeln!(stdin, "{}", json!({ "op": "send", "space": "c1", "id": "s2", "text": "throttle" })).unwrap();
        assert_eq!(next(&|v| v["event"] == "sent"), json!({ "event": "sent", "id": "s2", "text": "Microsoft Teams is limiting requests. Try again in {n} s.", "n": 45 }));
        writeln!(stdin, "{}", json!({ "op": "send", "space": "c1", "id": "s3", "text": "again" })).unwrap();
        assert_eq!(next(&|v| v["event"] == "sent")["text"], "Microsoft Teams is limiting requests. Try again in {n} s.");
        // Webox is gone: the bridge ends, whatever its threads do.
        drop(stdin);
        let end = Instant::now() + Duration::from_secs(10);
        while c.try_wait().unwrap().is_none() { assert!(Instant::now() < end, "still running"); std::thread::sleep(Duration::from_millis(10)); }
        reader.join().unwrap();
        listened_on_nothing(dir);
        let _ = std::fs::remove_dir_all(dir);
    }
}
