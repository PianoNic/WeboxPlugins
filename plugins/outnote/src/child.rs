//! The OutNote bridge (bridge.py) as a child process: started with the first Python that has the pinned OutNote, spoken to in
//! JSON lines, ended in `stop` (its stdin closes; it is killed when it does not end by itself).
//!
//! Threads: one reads what the bridge says (and tries the Pythons), one writes the commands; `stop` joins both.
use crate::{say, Event};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

const BRIDGE: &str = include_str!("bridge.py");
/// A line longer than this is not read on (the bridge is stopped).
const LINE_MAX: u64 = 64 << 20;
/// How long the bridge may take to end by itself.
const GRACE: Duration = Duration::from_secs(2);

/// The Pythons to try: the configured one, else what the system calls Python.
fn candidates(setting: &str) -> Vec<Vec<String>> {
    if !setting.trim().is_empty() { return vec![vec![setting.trim().into()]]; }
    let l: &[&[&str]] = if cfg!(windows) { &[&["py", "-3"], &["python"]] } else { &[&["python3"], &["python"]] };
    l.iter().map(|c| c.iter().map(|s| s.to_string()).collect()).collect()
}

fn spawn(python: &[String], dir: &Path) -> std::io::Result<Child> {
    let mut c = Command::new(&python[0]);
    // -E / -P: neither PYTHON* variables nor the folder add code; arguments go as they are (no shell).
    c.args(&python[1..]).args(["-E", "-P", "-X", "utf8", "-u", "-c", BRIDGE]).current_dir(dir)
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    c.spawn()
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
        let (st, list) = (state.clone(), candidates(python));
        let reader = std::thread::spawn(move || run(&list, &dir, &first, &st, &on));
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
                if let Some(c) = &mut lock(&self.state).child { let _ = c.kill(); }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = reader.join();
    }
}
impl Drop for Bridge { fn drop(&mut self) { self.stop(); } }

/// The reading thread: tries the Pythons until one has OutNote, then passes on what the bridge says until it ends.
fn run(list: &[Vec<String>], dir: &Path, first: &str, state: &Mutex<State>, on: &dyn Fn(Event)) {
    for python in list {
        let Ok(mut child) = spawn(python, dir) else { continue };
        let (Some(mut stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else { continue };
        let (tx, rx) = channel::<String>();
        let writer = {
            let mut s = lock(state);
            if s.stopping { drop(stdin); let _ = child.kill(); let _ = child.wait(); return; }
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
        if let Some(mut c) = child { let _ = c.kill(); let _ = c.wait(); }
        let _ = writer.join();
        if found { on(Event::Ended); return; }
        if lock(state).stopping { return; }
    }
    on(Event::NoPython);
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

    /// The bridge against a stand-in `outnote` package (tests/fake): chats, messages, live, sending, errors, and its end.
    #[test]
    fn the_bridge_speaks_to_outnote_and_ends_with_its_input() {
        let Some(py) = python() else { eprintln!("no Python 3.11+: skipped"); return };
        let dir = std::env::temp_dir().join(format!("outnote-bridge-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("outnote-token"), "fake").unwrap();
        // The fake package goes in front through a wrapper of its own: -E and -P keep every other way shut.
        let fake = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fake");
        let src = format!("import sys; sys.path.insert(0, {:?})\n{BRIDGE}", fake.to_string_lossy());
        let mut c = Command::new(&py[0]).args(&py[1..]).args(["-E", "-P", "-X", "utf8", "-u", "-c", &src]).current_dir(&dir)
            .stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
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
        let _ = std::fs::remove_dir_all(dir);
    }
}
