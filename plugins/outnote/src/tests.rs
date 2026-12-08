use super::*;

#[test]
fn every_text_has_a_german_one() {
    let s = OutNote::default().settings().unwrap().to_json();
    // The texts the plugin and the bridge show: the quoted ones that start with a capital and end in a full stop.
    let shown = |src: &'static str| src.lines().filter(|l| !l.trim_start().starts_with(['/', '#', '.']) && !l.contains("\"\"\""))
        .flat_map(|l| l.split('"')).filter(|x| x.contains(' ') && x.ends_with('.') && x.starts_with(|c: char| c.is_uppercase() || c.is_ascii_digit()) && !x.contains('('))
        .collect::<Vec<_>>();
    let mut more = shown(include_str!("bridge.py"));
    assert!(more.len() >= 7, "{more:?}");
    // What the bridge writes into chats itself: every `tr("...")`.
    let written: Vec<&str> = include_str!("bridge.py").split("tr(\"").skip(1).filter_map(|x| x.split_once("\")").map(|y| y.0)).collect();
    assert!(written.len() >= 20 && written.contains(&"Play recording"), "{written:?}");
    more.extend(written);
    more.extend(shown(include_str!("lib.rs")));
    more.extend(["OutNote", "Teams chats", "Sign in to Microsoft Teams", "Opening Microsoft's sign-in page in your browser…", "Microsoft says:",
        "1. Sign in on Microsoft's page in your browser. If it did not open, open this address: {uri}",
        "3. Copy the whole address from the address bar and paste it into \"Address after sign-in\" on this plugin's settings page.", "Microsoft Teams refused the request ({n}).",
        "Python 3.11 or newer with OutNote {v} was not found. Install it with: {cmd}"]);
    assert_eq!(i18n::untranslated(&s, &more), Vec::<String>::new());
}

#[test]
fn the_bridge_may_only_say_what_it_is_for() {
    assert_eq!(say(r#"{"event":"hello"}"#), Some(Event::Hello));
    assert_eq!(say(r#"{"event":"call","method":"chats.spaces","args":{"a":1}}"#), Some(Event::Call { method: "chats.spaces".into(), args: json!({ "a": 1 }) }));
    for no in [r#"{"event":"call","method":"space.send","args":{}}"#, r#"{"event":"call","method":"ui.dispatch","args":{}}"#, r#"{"event":"x"}"#, "{}", "not json", ""] { assert_eq!(say(no), None, "{no}"); }
    assert_eq!(say(r#"{"event":"sent","id":"s1"}"#), Some(Event::Sent { id: "s1".into(), error: String::new() }));
    // The sign-in dialog links to Microsoft's sign-in page only.
    assert_eq!(say(r#"{"event":"browser","uri":"https://login.microsoftonline.com/organizations/oauth2/v2.0/authorize?x=1"}"#),
        Some(Event::Browser { uri: "https://login.microsoftonline.com/organizations/oauth2/v2.0/authorize?x=1".into() }));
    for no in [r#"{"event":"browser","uri":"https://evil.example/"}"#, r#"{"event":"browser","uri":"https://login.microsoftonline.com.evil.example/"}"#] { assert_eq!(say(no), None, "{no}"); }
    assert_eq!(say(r#"{"event":"status","text":"Microsoft Teams refused the request ({n}).","n":403,"error":true}"#),
        Some(Event::Status { text: "Microsoft Teams refused the request (403).".into(), error: true }));
}

#[test]
fn the_pins_agree() {
    let b = include_str!("bridge.py");
    assert!(b.contains(&format!("VERSION = \"{OUTNOTE}\"")) && b.contains(&format!("TOKEN_FILE = \"{TOKEN_FILE}\"")));
    assert!(install_command().ends_with("-m pip install outnote==2.3.1"));
}

#[test]
fn off_or_not_signed_in_nothing_runs() {
    let mut p = OutNote::default();
    assert_eq!(p.settings_action("signin").as_deref(), Some("Please turn the plugin on first."));
    assert_eq!(p.on_event("chats.send", r#"{"space":"c","id":"s1","text":"x"}"#), None);
    assert!(p.bridge.is_none());
    p.stop();
}

#[test]
fn webox_gets_the_name_heading_and_icon() {
    let p = provider();
    assert_eq!((p["name"].as_str(), p["section"].as_str()), (Some("Microsoft Teams"), Some("Teams chats")));
    // What Webox checks an icon for: small, SVG, nothing that loads or runs, only references inside the file (its masks).
    let svg = p["icon_svg"].as_str().unwrap();
    assert!(svg.len() < 2048 && svg.starts_with("<svg") && !["<script", "href", "<image", "<metadata", "c2pa"].iter().any(|b| svg.contains(b)));
    assert!(svg.split("url(").skip(1).all(|r| r.starts_with('#')) && svg.matches("<mask ").count() == 2, "{svg}");
    // A square view box, as Webox's navigation icons have.
    assert!(svg.contains(r#"viewBox="3 4 38 38""#));
    // One colour on a transparent background (Webox draws it as a mask in its navigation's icon colour): white shapes, black
    // only for what the masks cut out.
    let colours: Vec<&str> = svg.split('"').filter(|x| x.starts_with('#')).collect();
    assert!(!colours.is_empty() && colours.iter().all(|c| *c == "#fff" || *c == "#000"), "{svg}");
    let outside_masks = svg.split("</defs>").nth(1).unwrap();
    assert!(!outside_masks.contains("#000") && !svg.to_lowercase().contains("5b5fc7"), "{svg}");
}

#[test]
fn apps_have_a_picture_webox_takes() {
    // `chats.avatar`: a PNG of at most 1 MB.
    assert!(APP_PICTURE.starts_with(b"\x89PNG\r\n\x1a\n") && APP_PICTURE.len() < 16 << 10);
}
