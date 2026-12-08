//! The OutNote bridge (bridge.py) as a child process, spoken to in JSON lines, ended in `stop` (its stdin closes; it is killed
//! when it does not end by itself).
//!
//! It runs as the frozen bridge built into this library (frozen/, build.rs): one executable with Python, OutNote and its
//! dependencies, written to the plugin's folder on first use, its SHA-256 checked before every start. A build without it, or the
//! "Use my own Python" setting, runs bridge.py with a Python that has the pinned OutNote instead.
//!
//! Threads: one reads what the bridge says (and sets it up or tries the Pythons), one writes the commands. `stop` does not wait
//! for them: it closes the bridge's input and returns, and a third thread kills the bridge if it has not ended after `GRACE`.
//! The plugin's `destroy` (`impl Drop for OutNote` below) waits for all of them, so no thread of this library is left when Webox
//! unloads it.
use crate::{say, Event, OUTNOTE};
use sha2::{Digest, Sha256};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

const BRIDGE: &str = include_str!("bridge.py");
/// What a Python is given to run: a loader that reads the bridge's source from the first line of its input (one JSON string),
/// so the source is not on the command line, which Windows limits to 32 767 characters.
const LOADER: &str = "import sys,json;exec(compile(json.loads(sys.stdin.buffer.readline()),'bridge.py','exec'))";
/// The bridge's source as the loader reads it.
fn source_line(src: &str) -> String { serde_json::to_string(src).unwrap_or_default() }
/// The frozen bridge and its SHA-256 (build.rs); both empty in a build without it.
const FROZEN: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/bridge.bin"));
const FROZEN_SHA256: &str = include_str!(concat!(env!("OUT_DIR"), "/bridge.sha256"));
/// The folder in the plugin's folder that holds the frozen bridge, and nothing else.
const FROZEN_DIR: &str = "bridge";
/// A line longer than this is not read on (the bridge is stopped).
const LINE_MAX: u64 = 64 << 20;
/// How long the bridge may take to end by itself after `stop`, before it is killed.
const GRACE: Duration = Duration::from_secs(2);
/// How long `destroy` waits for stopped bridges' threads.
const DESTROY_WAIT: Duration = Duration::from_secs(5);
/// The threads of stopped bridges, each joining its reading thread (waited for in `destroy`).
static ENDING: Mutex<Vec<JoinHandle<()>>> = Mutex::new(Vec::new());

/// Stopped before it was done: set-up and start give up.
fn interrupted() -> std::io::Error { std::io::Error::new(std::io::ErrorKind::Interrupted, "stopped") }

/// This build carries the frozen bridge.
pub fn frozen() -> bool { !FROZEN_SHA256.is_empty() }

/// One way to start the bridge: an executable, or a Python command (bridge.py goes with `-c`).
#[derive(Clone, Debug, PartialEq)]
enum Way {
    Exe(PathBuf),
    Python(Vec<String>),
    /// Any command (tests: a process that ignores its input).
    #[cfg(test)]
    Cmd(Vec<String>),
}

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
/// its hash is not the one built in, and checked either way; every other file there (an older version) is deleted. Gives up
/// (`Interrupted`) between its steps once `stopped` says so.
fn install(dir: &Path, exe: &[u8], sha256: &str, stopped: &dyn Fn() -> bool) -> std::io::Result<PathBuf> {
    if stopped() { return Err(interrupted()) }
    let bin = dir.join(FROZEN_DIR);
    std::fs::create_dir_all(&bin)?;
    let name = format!("outnote-bridge-{OUTNOTE}-{}{}", &sha256[..16], std::env::consts::EXE_SUFFIX);
    let path = bin.join(&name);
    let current = sha256_file(&path).is_ok_and(|s| s == sha256);
    if stopped() { return Err(interrupted()) }
    if !current {
        let part = bin.join(format!("{name}.part"));
        let mut o = std::fs::OpenOptions::new();
        o.write(true).create(true).truncate(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o700); // executable, for this user only
        o.open(&part)?.write_all(exe)?;
        if stopped() { let _ = std::fs::remove_file(&part); return Err(interrupted()) }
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
fn ways(python: &str, dir: &Path, stopped: &dyn Fn() -> bool) -> std::io::Result<Vec<Way>> {
    if python.trim().is_empty() && frozen() { return Ok(vec![Way::Exe(install(dir, FROZEN, FROZEN_SHA256, stopped)?)]); }
    Ok(candidates(python).into_iter().map(Way::Python).collect())
}

fn spawn(way: &Way, dir: &Path, stopped: &dyn Fn() -> bool) -> std::io::Result<Child> {
    let mut c = match way {
        Way::Exe(p) => Command::new(p),
        Way::Python(py) => {
            let mut c = Command::new(&py[0]);
            // -E / -P: neither PYTHON* variables nor the folder add code (the frozen bridge reads neither).
            c.args(&py[1..]).args(["-E", "-P", "-X", "utf8", "-u", "-c", LOADER]);
            c
        }
        #[cfg(test)]
        Way::Cmd(cmd) => { let mut c = Command::new(&cmd[0]); c.args(&cmd[1..]); c }
    };
    // No shell, and no argument but the fixed ones above.
    c.current_dir(dir).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut r = c.spawn();
    // A virus scanner may hold a just-written executable for a moment (ERROR_SHARING_VIOLATION). Not tried again once stopped.
    for _ in 0..5 {
        if !(matches!(way, Way::Exe(_)) && r.as_ref().is_err_and(|e| e.raw_os_error() == Some(32))) { break }
        for _ in 0..8 {
            if stopped() { return Err(interrupted()) }
            std::thread::sleep(Duration::from_millis(50));
        }
        r = c.spawn();
    }
    r
}

/// Ends the bridge for good. The frozen bridge is two processes (a starter that unpacks it, then Python): both go.
fn kill(c: &mut Child) {
    kill_tree(c.id());
    let _ = c.kill();
    let _ = c.wait();
}

/// Ends process `pid` and what it started, by its id (the reading thread owns the `Child`).
fn kill_tree(pid: u32) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let root = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
        let _ = Command::new(Path::new(&root).join("System32").join("taskkill.exe")).args(["/F", "/T", "/PID", &pid.to_string()])
            .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).creation_flags(0x0800_0000).status();
    }
    #[cfg(unix)]
    {
        // The starter passes SIGTERM on to Python (SIGKILL it cannot); SIGKILL after a second.
        let signal = |s: &str| Command::new("kill").args([s, &pid.to_string()]).stderr(Stdio::null()).status().is_ok_and(|s| s.success());
        if signal("-TERM") {
            let end = Instant::now() + Duration::from_secs(1);
            while Instant::now() < end && signal("-0") { std::thread::sleep(Duration::from_millis(20)); }
            signal("-KILL");
        }
    }
}

#[derive(Default)]
struct State { child: Option<Child>, commands: Option<Sender<String>>, stopping: bool }
fn lock(s: &Mutex<State>) -> MutexGuard<'_, State> { s.lock().unwrap_or_else(|e| e.into_inner()) }

/// A running bridge (or the search for a Python).
pub struct Bridge {
    state: Arc<Mutex<State>>,
    reader: Option<JoinHandle<()>>,
    /// Ends (disconnects) when the reading thread does.
    done: Option<Receiver<()>>,
}

impl Bridge {
    /// Starts the bridge in `dir` with `first` as its first command; `on` gets what it says, on the reading thread.
    pub fn start(python: &str, dir: PathBuf, first: String, on: impl Fn(Event) + Send + 'static) -> Bridge {
        let python = python.to_string();
        Self::start_with(move |dir, stopped| ways(&python, dir, stopped), dir, first, on)
    }

    fn start_with(ways: impl FnOnce(&Path, &dyn Fn() -> bool) -> std::io::Result<Vec<Way>> + Send + 'static, dir: PathBuf, first: String,
        on: impl Fn(Event) + Send + 'static) -> Bridge {
        let state = Arc::new(Mutex::new(State::default()));
        let st = state.clone();
        let (done_tx, done) = channel::<()>();
        let reader = std::thread::spawn(move || {
            let _done = done_tx; // dropped when this thread ends, whatever way
            let stopped = || lock(&st).stopping;
            match ways(&dir, &stopped) {
                Ok(list) => run(&list, &dir, &first, &st, &on),
                Err(_) if stopped() => {}
                Err(_) => on(Event::Broken),
            }
        });
        Bridge { state, reader: Some(reader), done: Some(done) }
    }
    pub fn finished(&self) -> bool { self.reader.as_ref().is_none_or(JoinHandle::is_finished) }
    /// False: the bridge is not running.
    pub fn send(&self, command: &serde_json::Value) -> bool {
        lock(&self.state).commands.as_ref().is_some_and(|c| c.send(command.to_string()).is_ok())
    }
    /// Ends the bridge without waiting for it: its input closes (it ends by itself) and nothing it says is passed on any more.
    /// Set-up and the start give up between their steps. A thread kills it once if it has not ended after `GRACE`, then joins
    /// the reading thread; `destroy` waits for those threads ([`wait_ended`]).
    pub fn stop(&mut self) {
        {
            let mut s = lock(&self.state);
            s.stopping = true;
            s.commands = None; // the writer ends and closes the bridge's stdin
        }
        let (Some(reader), Some(done)) = (self.reader.take(), self.done.take()) else { return };
        let state = self.state.clone();
        let ender = std::thread::spawn(move || {
            if matches!(done.recv_timeout(GRACE), Err(RecvTimeoutError::Timeout)) {
                // Not ended by itself: killed once, by its id; the lock is not held meanwhile (the reader needs it to end).
                let pid = lock(&state).child.as_ref().map(Child::id);
                if let Some(pid) = pid { kill_tree(pid); }
            }
            let _ = reader.join();
        });
        let mut e = lock_ending();
        e.retain(|h| !h.is_finished());
        e.push(ender);
    }
}

fn lock_ending() -> MutexGuard<'static, Vec<JoinHandle<()>>> { ENDING.lock().unwrap_or_else(|e| e.into_inner()) }

/// Waits (at most `DESTROY_WAIT`) for the threads of stopped bridges: none may run once Webox unloads the library.
pub fn wait_ended() {
    let ending = std::mem::take(&mut *lock_ending());
    let end = Instant::now() + DESTROY_WAIT;
    for h in ending {
        while !h.is_finished() && Instant::now() < end { std::thread::sleep(Duration::from_millis(5)); }
        if h.is_finished() { let _ = h.join(); }
    }
}

/// `destroy`: the bridge is stopped and its threads are waited for, before Webox unloads the library.
impl Drop for crate::OutNote {
    fn drop(&mut self) {
        self.end();
        wait_ended();
    }
}
impl Drop for Bridge { fn drop(&mut self) { self.stop(); } }

/// The reading thread: tries the ways until one says hello, then passes on what the bridge says until it ends.
fn run(list: &[Way], dir: &Path, first: &str, state: &Mutex<State>, on: &dyn Fn(Event)) {
    let stopped = || lock(state).stopping;
    // Nothing is passed on once stopped: the plugin is off.
    let on = |e: Event| if !stopped() { on(e) };
    for way in list {
        if stopped() { return; }
        let Ok(mut child) = spawn(way, dir, &stopped) else { continue };
        let (Some(mut stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else { continue };
        let (tx, rx) = channel::<String>();
        let writer = {
            let mut s = lock(state);
            if s.stopping { drop(stdin); kill(&mut child); return; }
            if matches!(way, Way::Python(_)) { let _ = tx.send(source_line(BRIDGE)); }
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
        let src = source_line(&format!("import sys; sys.path.insert(0, {:?})\n{BRIDGE}", fake.to_string_lossy()));
        let cmd = || { let mut c = Command::new(&py[0]); c.args(&py[1..]).args(["-E", "-P", "-X", "utf8", "-u", "-c", LOADER]); c };
        sign_in(&cmd, &dir, Some(&src));
        talk(&mut cmd(), &dir, Some(&src));
    }

    /// What Teams posts by itself (tests/teams-events.json, made up): calls and meetings become system rows, recordings and
    /// transcripts a card with a link of their own, cards their text a part on each line, people joining and leaving and a new
    /// name system rows; apps and Teams itself are authors with the app picture. In the person's language, and live too.
    #[test]
    fn teams_events_are_shown_as_teams_shows_them() {
        let Some(py) = python() else { eprintln!("no Python 3.11+: skipped"); return };
        let here = Path::new(env!("CARGO_MANIFEST_DIR"));
        let harness = r#"
import json, sys
from types import SimpleNamespace
fake, bridge, events = sys.argv[1:]
sys.path.insert(0, fake)
ns = {"__name__": "outnote_bridge"}
with open(bridge, encoding="utf-8") as f:
    exec(compile(f.read(), "bridge.py", "exec"), ns)
with open(events, encoding="utf-8") as f:
    samples = json.load(f)
b = ns["Bridge"]()
b.me = "me"
print(json.dumps({s["name"]: b.convert(s["message"], s["chat"]) for s in samples}), flush=True)
b.strings({"Meeting started.": "Besprechung gestartet.", "Meeting ended · {duration}": "Besprechung beendet · {duration}", "{n} min": "{n} Min.", 7: "x"})
print(json.dumps([b.convert(s["message"], s["chat"]) for s in samples if s["name"] in ("meeting-started", "meeting-ended")]), flush=True)
b.strings(None)
chat = "19:meeting_abc@thread.v2"
b.loaded[chat] = 50
live = {"id": "l1", "messagetype": "Event/Call", "originalarrivaltime": "2026-12-01T16:00:00Z", "content": '<partlist type="started" alt=""></partlist>'}
b.on_live(SimpleNamespace(kind="other", chat_id=chat, raw={"resourceType": "NewMessage", "resource": live}), False)
b.on_live(SimpleNamespace(kind="other", chat_id=chat, raw={"resourceType": "ConversationUpdate", "resource": live}), False)
b.on_live(SimpleNamespace(kind="other", chat_id=chat, raw=None), False)
b.avatars, b.app_picture = True, b"\x89PNG app"
b.look_up("app:polly")
b.photos.shutdown(wait=True)
"#;
        let out = Command::new(&py[0]).args(&py[1..]).args(["-E", "-P", "-X", "utf8", "-u", "-c", harness])
            .args([here.join("tests/fake"), here.join("src/bridge.py"), here.join("tests/teams-events.json")]).stdin(Stdio::null()).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        let lines: Vec<serde_json::Value> = String::from_utf8(out.stdout).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
        let [got, de, live, avatar] = &lines[..] else { panic!("{lines:?}") };
        let (meet, at) = ("19:meeting_abc@thread.v2", 1796133420000i64);
        let row = |id: &str, author: &str, who: &str, kind: &str, text: &str, ms: i64| json!({ "id": id, "author": author, "author_id": who, "mine": false,
            "published_ms": ms, "text": text, "html": "", "edited": false, "system": kind });
        let teams = |id: &str, who: &str, text: &str, html: &str, ms: i64| json!({ "id": id, "author": "Microsoft Teams", "author_id": who, "mine": false,
            "published_ms": ms, "text": text, "html": html, "edited": false });
        let (graph, later) = (1796137200000i64, 1796133600000i64);
        // The meeting's recording (the case of "Onboarding WorkshopPlay"): its title, and "Play recording" as a link of its own.
        let video = "https://contoso-my.sharepoint.com/personal/anna/Documents/Recordings/Onboarding.mp4";
        assert_eq!(got["recording"], teams("r1", "app:teams", &format!("\u{1f3a5} Onboarding Workshop\n\u{25b6} Play recording: {video}"),
            &format!("<p>\u{1f3a5} <b>Onboarding Workshop</b></p><p><a href=\"{video}\">\u{25b6} Play recording</a></p>"), at));
        assert_eq!(got["recording-failed"], row("r2", "Microsoft Teams", "app:recorder", "call", "The recording failed.", at));
        assert_eq!(got["recording-started"], row("r3", "Microsoft Teams", "app:recorder", "call", "Recording started.", at));
        assert_eq!(got["transcript"]["html"], "<p>\u{1f4dd} <b>Onboarding Workshop</b></p><p><a href=\"https://teams.microsoft.com/l/meetingrecap?x=1\">Open transcript</a></p>");
        // Calls and meetings: started, ended with the longest part's length, missed; one of another kind is nothing.
        assert_eq!(got["meeting-started"], row("e1", "Anna Berg", "u1", "call", "Meeting started.", at));
        assert_eq!(got["meeting-ended"], row("e2", "Anna Berg", "u1", "call", "Meeting ended · 45 min", at));
        assert_eq!(got["call-ended-short"]["text"], "Call ended · 40 s");
        assert_eq!(got["call-missed"], row("e4", "Anna Berg", "u1", "missed_call", "Missed call.", at));
        assert_eq!(got["call-other"], json!(null));
        // Cards: each part a line of its own, only https links, never words run together; under the app's name or Teams'.
        assert_eq!(got["card"], json!({ "id": "k1", "author": "Polly", "author_id": "app:polly", "mine": false, "published_ms": at,
            "text": "Lunch poll\nPizza\n3 votes\nCloses: 12:00\nOpen poll: https://example.com/poll/1",
            "html": "<p>Lunch poll</p><p>Pizza</p><p>3 votes</p><p>Closes: 12:00</p><p><a href=\"https://example.com/poll/1\">Open poll</a></p>", "edited": false }));
        assert_eq!(got["graph-card"], teams("k2", "app:bot2", "Daily report\nBuild 42\npassed\nAll green\nDetails: https://example.com/build/42",
            "<p>Daily report</p><p>Build 42</p><p>passed</p><p>All green</p><p><a href=\"https://example.com/build/42\">Details</a></p>", later));
        // People and the chat's name.
        assert_eq!(got["added"], row("a1", "Microsoft Teams", "app:teams", "join", "Joined the chat: Ben Kurz, Cleo Lind", at));
        assert_eq!(got["removed"]["text"], "Someone left the chat.");
        assert_eq!(got["renamed"], row("a3", "Microsoft Teams", "app:teams", "rename", "The chat was renamed to \u{201c}Project & Plans\u{201d}.", at));
        assert_eq!(got["history"], json!(null));
        // The same from Graph's eventDetail.
        assert_eq!(got["graph-call-ended"], row("g1", "Microsoft Teams", "app:teams", "call", "Call ended · 1 h 5 min", graph));
        assert_eq!(got["graph-recording"]["html"], "<p>\u{1f3a5} <b>Weekly sync</b></p><p><a href=\"https://contoso-my.sharepoint.com/personal/anna/Documents/Recordings/Weekly.mp4\">\u{25b6} Play recording</a></p>");
        assert_eq!(got["graph-renamed"]["text"], "The chat was renamed to \u{201c}New name\u{201d}.");
        assert_eq!(got["graph-added"]["text"], "Joined the chat: Ben Kurz");
        assert_eq!(got["graph-unknown"], json!(null));
        // A person's message stays as it was.
        assert_eq!(got["plain"], json!({ "id": "p1", "author": "Anna Berg", "author_id": "u1", "mine": false, "published_ms": at, "text": "Hello there",
            "html": "<p>Hello <b>there</b></p>", "edited": false }));
        // In the person's language.
        assert_eq!((&de[0]["text"], &de[1]["text"]), (&json!("Besprechung gestartet."), &json!("Besprechung beendet · 45 Min.")));
        // Live: a meeting that starts (OutNote passes it on as it came) is a row in the open chat; nothing else is.
        assert_eq!(live["args"], json!({ "space": meet, "messages": [row("l1", "Microsoft Teams", "app:teams", "call", "Meeting started.", 1796140800000)] }));
        // An app's messages get the app picture.
        assert_eq!(avatar["args"], json!({ "person": "app:polly", "data": "iVBORyBhcHA=" }));
    }

    /// The same, frozen: the executable frozen/build.py --fake makes with the stand-in package in it.
    #[test]
    fn the_frozen_bridge_speaks_to_outnote_and_ends_with_its_input() {
        let Some(exe) = built("outnote-bridge-fake") else { return };
        let dir = temp("frozen");
        let path = install(&dir, &std::fs::read(&exe).unwrap(), &sha256_file(&exe).unwrap(), &|| false).unwrap();
        sign_in(&|| Command::new(&path), &dir, None);
        talk(&mut Command::new(&path), &dir, None);
    }

    /// The real frozen bridge, as built into this library: written out, checked, and its self-test passes (OutNote and the
    /// native modules load). It asks no one.
    #[test]
    fn the_built_in_bridge_runs() {
        if !frozen() { assert!(built("outnote-bridge").is_none()); return }
        let dir = temp("built-in");
        let Ok(list) = ways("", &dir, &|| false) else { panic!("not set up") };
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
        let p = install(&dir, exe, &sha, &|| false).unwrap();
        assert_eq!(p.file_name().unwrap().to_string_lossy(), format!("outnote-bridge-{OUTNOTE}-{}{}", &sha[..16], std::env::consts::EXE_SUFFIX));
        assert_eq!(std::fs::read(&p).unwrap(), exe);
        assert_eq!(std::fs::read_dir(&bin).unwrap().count(), 1);
        #[cfg(unix)]
        assert_eq!(std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(&p).unwrap().permissions()) & 0o777, 0o700);
        // Changed on disk: written again.
        std::fs::write(&p, "changed").unwrap();
        assert_eq!(std::fs::read(install(&dir, exe, &sha, &|| false).unwrap()).unwrap(), exe);
        // Bytes that do not match the hash are never left to run.
        assert!(install(&dir, b"other", &format!("{:x}", Sha256::digest(b"x")), &|| false).is_err());
        assert_eq!(std::fs::read_dir(&bin).unwrap().count(), 1);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// The tests that stop bridges run one at a time: `wait_ended` waits for every stopped bridge.
    static STOPPING: Mutex<()> = Mutex::new(());

    /// Starts a bridge on `list` and collects what it passes on.
    fn bridge_on(list: Vec<Way>, delay: Duration) -> (Bridge, std::sync::mpsc::Receiver<Event>) {
        let (tx, rx) = channel();
        let b = Bridge::start_with(move |_, _| { std::thread::sleep(delay); Ok(list) }, std::env::temp_dir(), "{}".into(), move |e| { let _ = tx.send(e); });
        (b, rx)
    }

    /// Set-up gives up between its steps once stopped: nothing is written, and a stopped start says nothing.
    #[test]
    fn stopped_during_set_up_nothing_is_written() {
        let _g = STOPPING.lock().unwrap_or_else(|e| e.into_inner());
        let dir = temp("install-stopped");
        let (exe, sha) = (b"new bridge".as_slice(), format!("{:x}", Sha256::digest(b"new bridge")));
        let e = install(&dir, exe, &sha, &|| true).unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::Interrupted);
        // Stopped after the check of the file there: not written.
        let calls = std::cell::Cell::new(0);
        let e = install(&dir, exe, &sha, &|| { calls.set(calls.get() + 1); calls.get() > 1 }).unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::Interrupted);
        assert_eq!(std::fs::read_dir(dir.join(FROZEN_DIR)).unwrap().count(), 0);
        // Through a bridge: stopped while its set-up runs, it returns at once and passes nothing on (no "Broken").
        let (tx, rx) = channel();
        let d = dir.clone();
        let mut b = Bridge::start_with(move |_, stopped| {
            std::thread::sleep(Duration::from_millis(200));
            install(&d, b"new bridge", &format!("{:x}", Sha256::digest(b"new bridge")), stopped).map(|p| vec![Way::Exe(p)])
        }, dir.clone(), "{}".into(), move |e| { let _ = tx.send(e); });
        let t = Instant::now();
        b.stop();
        assert!(t.elapsed() < Duration::from_millis(100), "stop waited {:?}", t.elapsed());
        wait_ended();
        assert!(t.elapsed() < Duration::from_secs(1));
        assert!(rx.try_recv().is_err());
        assert_eq!(std::fs::read_dir(dir.join(FROZEN_DIR)).map_or(0, |d| d.count()), 0);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A start held by a virus scanner (the executable cannot be opened) is not tried again once stopped.
    #[cfg(windows)]
    #[test]
    fn stopped_during_start_retries_it_gives_up() {
        use std::os::windows::fs::OpenOptionsExt;
        let _g = STOPPING.lock().unwrap_or_else(|e| e.into_inner());
        let dir = temp("retry");
        let exe = dir.join("held.exe");
        std::fs::write(&exe, b"MZ").unwrap();
        // Opened with no sharing: starting it fails with ERROR_SHARING_VIOLATION, as while a scanner reads it.
        let held = std::fs::OpenOptions::new().read(true).share_mode(0).open(&exe).unwrap();
        let (mut b, rx) = bridge_on(vec![Way::Exe(exe)], Duration::ZERO);
        std::thread::sleep(Duration::from_millis(150)); // in the retries (five of 400 ms)
        let t = Instant::now();
        b.stop();
        assert!(t.elapsed() < Duration::from_millis(100), "stop waited {:?}", t.elapsed());
        wait_ended();
        assert!(t.elapsed() < Duration::from_secs(1), "the retries went on: {:?}", t.elapsed());
        assert!(rx.try_recv().is_err(), "nothing passed on once stopped");
        drop(held);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A running bridge that does not end with its input: `stop` returns at once, it is killed once after `GRACE`, and the
    /// waiting in `destroy` ends then.
    #[test]
    fn stopped_while_running_it_returns_at_once_and_the_bridge_is_killed() {
        let _g = STOPPING.lock().unwrap_or_else(|e| e.into_inner());
        let cmd: Vec<String> = if cfg!(windows) { ["ping", "-n", "60", "127.0.0.1"].map(String::from).to_vec() }
            else { ["sh", "-c", "while :; do echo x; sleep 1; done"].map(String::from).to_vec() };
        let (mut b, rx) = bridge_on(vec![Way::Cmd(cmd)], Duration::ZERO);
        let end = Instant::now() + Duration::from_secs(10);
        while lock(&b.state).child.is_none() { assert!(Instant::now() < end, "not started"); std::thread::sleep(Duration::from_millis(10)); }
        let t = Instant::now();
        b.stop();
        assert!(t.elapsed() < Duration::from_millis(100), "stop waited {:?}", t.elapsed());
        assert!(b.finished() && !b.send(&json!({})));
        wait_ended();
        let took = t.elapsed();
        assert!(took >= GRACE && took < GRACE + Duration::from_secs(5), "{took:?}");
        assert!(rx.try_recv().is_err(), "nothing passed on once stopped");
    }

    /// `src`: the bridge's source for the loader (a Python), written first.
    fn open(cmd: &mut Command, dir: &Path, src: Option<&str>) -> (Child, std::process::ChildStdin, std::sync::mpsc::Receiver<serde_json::Value>) {
        let mut c = cmd.current_dir(dir).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        let (mut stdin, out, (tx, rx)) = (c.stdin.take().unwrap(), c.stdout.take().unwrap(), channel());
        if let Some(src) = src { writeln!(stdin, "{src}").unwrap(); }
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
        // Nor did it ask anything of a host, or with a sign-in, the stand-in OutNote does not serve (fetched.txt).
        if let Ok(l) = std::fs::read_to_string(dir.join("fetched.txt")) { panic!("the bridge fetched {}", l.trim()) }
    }
    fn ended(c: &mut Child) {
        let end = Instant::now() + Duration::from_secs(10);
        while c.try_wait().unwrap().is_none() { assert!(Instant::now() < end, "still running"); std::thread::sleep(Duration::from_millis(10)); }
    }

    /// The browser sign-in: Microsoft's page is opened (the stand-in `webbrowser` notes it), the pasted address finishes it and
    /// the token is saved; a refusal comes back with Microsoft's words.
    fn sign_in(cmd: &dyn Fn() -> Command, dir: &Path, src: Option<&str>) {
        let _ = std::fs::remove_file(dir.join("outnote-token"));
        let (mut c, mut stdin, rx) = open(&mut cmd(), dir, src);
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
        let (mut c, mut stdin, rx) = open(&mut cmd(), dir, src);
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
    fn talk(cmd: &mut Command, dir: &Path, src: Option<&str>) {
        std::fs::write(dir.join("outnote-token"), "fake").unwrap();
        let mut c = cmd.current_dir(dir).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        let mut stdin = c.stdin.take().unwrap();
        if let Some(src) = src { writeln!(stdin, "{src}").unwrap(); }
        let (tx, rx) = channel();
        let out = c.stdout.take().unwrap();
        let reader = std::thread::spawn(move || for l in BufReader::new(out).lines().map_while(Result::ok) { let _ = tx.send(serde_json::from_str::<serde_json::Value>(&l).unwrap()); });
        // Pictures of chats and people (`chats.avatar`) come from threads of their own, whenever they are ready: kept aside.
        let avatars = std::cell::RefCell::new(vec![]);
        let next = |want: &dyn Fn(&serde_json::Value) -> bool| loop {
            match rx.recv_timeout(Duration::from_secs(20)) {
                Ok(v) if want(&v) => return v,
                Ok(v) if v["method"] == "chats.avatar" => avatars.borrow_mut().push(v["args"].clone()),
                Ok(_) => {}, Err(RecvTimeoutError::Timeout) => panic!("the bridge said nothing more"), Err(e) => panic!("{e}"),
            }
        };
        let method = |m: &'static str| move |v: &serde_json::Value| v["method"] == m;
        assert_eq!(next(&|_| true)["event"], "hello");
        writeln!(stdin, "{}", json!({ "op": "start", "avatars": true })).unwrap();
        next(&|v| v["event"] == "signed_in");
        let l = next(&method("chats.spaces"));
        assert_eq!(l["args"], json!({ "label": "Teams", "spaces": [
            { "id": "c1", "title": "Anna Berg", "direct": true, "unread": true }, { "id": "c2", "title": "Project", "direct": false, "unread": false }] }));
        writeln!(stdin, "{}", json!({ "op": "opened", "space": "c1" })).unwrap();
        let m = next(&method("chats.messages"));
        assert_eq!((&m["args"]["space"], &m["args"]["replace"], &m["args"]["start"]), (&json!("c1"), &json!(true), &json!(true)));
        let got = &m["args"]["messages"];
        // Pictures as Teams has them: each one on Teams' services, a GIF and a picture shared as a file become attachments (the
        // one too large too: it fails when asked for); another file stays text.
        let p = &got[0];
        assert_eq!((&p["id"], &p["text"], &p["html"]), (&json!("8"), &json!("Look\n[file: notes.docx]"), &json!("<p>Look </p><p>[file: notes.docx]</p>")));
        let image = |id: &str, name: &str, w: u32, h: u32| json!({ "id": id, "kind": "image", "name": name, "width": w, "height": h });
        assert_eq!(p["attachments"], json!([image("p0", "Image", 300, 200), image("p1", "Image", 0, 0), image("p2", "Image", 0, 0), image("p3", "Image", 0, 0),
            image("p4", "Image", 0, 0), image("f0", "photo.jpg", 0, 0)]));
        assert_eq!(got.as_array().unwrap()[2..], json!([
            { "id": "2", "author": "Me", "author_id": "me", "text": "Hi\n[file: plan.pdf]", "html": "<p>Hi \u{1f600}</p><p>[file: plan.pdf]</p>", "mine": true, "published_ms": 1796126520000i64, "edited": true },
            { "id": "1", "author": "Anna Berg", "author_id": "u1", "text": "Hello & welcome", "html": "", "mine": false, "published_ms": 1796126460000i64, "edited": false }]).as_array().unwrap()[..]);
        // A reply with a picture and reactions: the reply's own text, the quote kept, the picture an attachment (one on another
        // host stays text and is never fetched), reactions from the chat service's emotions.
        let r = &got[1];
        assert_eq!((&r["id"], &r["text"], &r["reply_to"]), (&json!("4"), &json!("Nice"), &json!("2")));
        assert!(r["html"].as_str().unwrap().starts_with("<blockquote") && r["html"].as_str().unwrap().ends_with("<p>Nice x</p>") && !r["html"].as_str().unwrap().contains("asm.skype"), "{r}");
        assert_eq!(r["attachments"], json!([{ "id": "p0", "kind": "image", "name": "Image", "width": 200, "height": 100 }]));
        assert_eq!(r["reactions"], json!([{ "emoji": "\u{1f44d}", "count": 2, "mine": true }, { "emoji": "\u{1f389}", "count": 1, "mine": false }]));
        // Opened and on screen: marked read once.
        writeln!(stdin, "{}", json!({ "op": "read", "space": "c1", "id": "2" })).unwrap();
        assert_eq!(next(&method("chats.spaces"))["args"]["spaces"][0]["unread"], false);
        // Sent as typed, whatever characters are in it.
        writeln!(stdin, "{}", json!({ "op": "send", "space": "c1", "id": "s1", "text": "On my way; $(x) \"q\" ü" })).unwrap();
        assert_eq!(next(&|v| v["event"] == "sent"), json!({ "event": "sent", "id": "s1" }));
        assert_eq!(next(&method("chats.messages"))["args"]["messages"][0]["text"], "On my way; $(x) \"q\" ü");
        // A reply: Teams' reference to the message answered (the stand-in checks its shape), then the text.
        writeln!(stdin, "{}", json!({ "op": "reply", "space": "c1", "id": "s4", "parent": "1", "text": "Yes & no\nok" })).unwrap();
        assert_eq!(next(&|v| v["event"] == "sent"), json!({ "event": "sent", "id": "s4" }));
        let r = next(&method("chats.messages"));
        assert_eq!((&r["args"]["messages"][0]["reply_to"], &r["args"]["messages"][0]["mine"]), (&json!("1"), &json!(true)));
        // Edit: done, then the message as Teams has it now.
        writeln!(stdin, "{}", json!({ "op": "edit", "space": "c1", "id": "s5", "message": "2", "text": "Hi again" })).unwrap();
        assert_eq!(next(&|v| v["event"] == "sent"), json!({ "event": "sent", "id": "s5" }));
        let e = &next(&method("chats.messages"))["args"]["messages"][0];
        assert_eq!((&e["id"], &e["text"], &e["edited"]), (&json!("2"), &json!("Hi again"), &json!(true)));
        writeln!(stdin, "{}", json!({ "op": "edit", "space": "c1", "id": "s6", "message": "fail", "text": "x" })).unwrap();
        assert_eq!(next(&|v| v["event"] == "sent"), json!({ "event": "sent", "id": "s6", "text": "Microsoft Teams refused the request ({n}).", "n": 403 }));
        // Reactions: Teams' name for its classic ones, the emoji for others; the message comes back with them.
        writeln!(stdin, "{}", json!({ "op": "react", "space": "c1", "id": "s7", "message": "1", "emoji": "\u{1f44d}", "on": true })).unwrap();
        assert_eq!(next(&|v| v["event"] == "sent"), json!({ "event": "sent", "id": "s7" }));
        assert_eq!(next(&method("chats.messages"))["args"]["messages"][0]["reactions"], json!([{ "emoji": "\u{1f44d}", "count": 1, "mine": true }]));
        writeln!(stdin, "{}", json!({ "op": "react", "space": "c1", "id": "s8", "message": "1", "emoji": "\u{1f389}", "on": false })).unwrap();
        assert_eq!(next(&|v| v["event"] == "sent"), json!({ "event": "sent", "id": "s8" }));
        // Delete: shown as deleted.
        writeln!(stdin, "{}", json!({ "op": "delete", "space": "c1", "id": "s9", "message": "2" })).unwrap();
        assert_eq!(next(&|v| v["event"] == "sent"), json!({ "event": "sent", "id": "s9" }));
        let d = &next(&method("chats.messages"))["args"]["messages"][0];
        assert_eq!((&d["id"], &d["deleted"], &d["text"], &d["published_ms"]), (&json!("2"), &json!(true), &json!(""), &json!(1796126520000i64)));
        // A picture: fetched from Teams' object store with the chat service's token, handed over as base64; one never listed is not.
        writeln!(stdin, "{}", json!({ "op": "attachment", "space": "c1", "message": "4", "attachment": "p0" })).unwrap();
        let p = next(&method("chats.attachment"));
        assert_eq!(p["args"], json!({ "space": "c1", "message": "4", "attachment": "p0", "data": "iVBORyBwaWN0dXJl" }));
        writeln!(stdin, "{}", json!({ "op": "attachment", "space": "c1", "message": "4", "attachment": "p9" })).unwrap();
        assert_eq!(next(&method("chats.attachment"))["args"]["error"], "unknown");
        // Pasted (Graph hostedContents with the Graph sign-in; the media store with the chat service's token, also when only its
        // object is named), a GIF (no sign-in), a picture shared as a file (its download address, no sign-in); too large: failed.
        for (att, data) in [("p0", "iVBORyBwaWN0dXJl"), ("p1", "iVBORyBwaWN0dXJl"), ("p2", "iVBORyBwaWN0dXJl"), ("p3", "R0lGODlhIGdpZg=="), ("f0", "/9j/IHBob3Rv")] {
            writeln!(stdin, "{}", json!({ "op": "attachment", "space": "c1", "message": "8", "attachment": att })).unwrap();
            assert_eq!(next(&method("chats.attachment"))["args"], json!({ "space": "c1", "message": "8", "attachment": att, "data": data }), "{att}");
        }
        writeln!(stdin, "{}", json!({ "op": "attachment", "space": "c1", "message": "8", "attachment": "p4" })).unwrap();
        assert_eq!(next(&method("chats.attachment"))["args"], json!({ "space": "c1", "message": "8", "attachment": "p4", "error": "failed" }));
        // Profile pictures: Anna's Graph photo for her 1:1 chat and her messages, the group chat's own from the chat service.
        let end = Instant::now() + Duration::from_secs(20);
        while avatars.borrow().len() < 3 {
            assert!(Instant::now() < end, "{:?}", avatars.borrow());
            if let Ok(v) = rx.recv_timeout(Duration::from_millis(200)) { if v["method"] == "chats.avatar" { avatars.borrow_mut().push(v["args"].clone()) } }
        }
        let mut a = avatars.borrow().iter().map(|v| v.to_string()).collect::<Vec<_>>();
        a.sort();
        assert_eq!(a, [json!({ "data": "/9j/IHBob3Rv", "person": "u1" }), json!({ "data": "/9j/IHBob3Rv", "space": "c1" }), json!({ "data": "iVBORyBwaWN0dXJl", "space": "c2" })]
            .map(|v| v.to_string()));
        // Typing: mine goes to Teams; then Anna types and writes, with a mention: shown, and a notification.
        writeln!(stdin, "{}", json!({ "op": "typing", "space": "c1", "on": true })).unwrap();
        assert_eq!(next(&method("chats.typing"))["args"], json!({ "space": "c1", "person": "u1", "name": "Anna Berg", "on": true }));
        assert_eq!(next(&method("chats.notify"))["args"], json!({ "space": "c1", "text": "Hey Me", "author": "Anna Berg", "mention": true }));
        for m in ["chats.typing", "chats.attachment", "chats.notify", "chats.avatar"] { assert!(say(&json!({ "event": "call", "method": m, "args": {} }).to_string()).is_some(), "{m}"); }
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
