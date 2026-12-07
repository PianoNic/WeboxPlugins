# OutNote

Your Microsoft Teams chats in Webox: 1:1, group and meeting chats, with new messages as they arrive. It uses
[OutNote](https://github.com/PianoNic/OutNote), which needs no app registration and no administrator.

By default they get a space of their own: a Teams icon in Webox's navigation (the rail, or the server bar in the Discord-like
themes) with a dot for unread chats, which opens a list of only your Teams chats. Switch off **Show in its own space** on the
plugin's page in Settings > Plugins to list them with the Webex spaces under **Teams chats** instead.

Needs Webox 0.7 or later, with the host methods `chats.*` and `plugin.data_dir` (docs/plugins.md in the Webox repository,
"External chats"). On an older Webox the plugin says so in a toast and does nothing.

## Set up

1. Open **Settings > Plugins > OutNote > Settings** and press **Sign in**.
2. Microsoft's sign-in page opens in your default browser. Sign in there as usual (single sign-on, Windows Hello and a
   compliant device count, because it is your own browser).
3. The browser ends on an empty Microsoft page. Copy its whole address from the address bar and paste it into **Address
   after sign-in** on the plugin's settings page. The address holds a one-time code that only this sign-in can use (PKCE),
   not your password; the plugin passes it on once and clears the field.

This is OutNote's browser sign-in (`interactive="always"`, Microsoft's native-client redirect). The device code sign-in is
not used: Conditional Access often blocks it. If Microsoft refuses the sign-in, the plugin shows Microsoft's own message
(for example an `AADSTS` code).

There is nothing to install: OutNote 2.3.1, its dependencies and Python are built into the plugin (see "Building"). The plugin
never asks for a password.

## What it does

- Lists the 50 most recent chats, reads a chat when you open it (older messages when you scroll up, at most 500), sends plain
  text, and marks a chat read when its newest message is on screen. With read receipts switched off in Webox it marks nothing.
- New, edited and deleted messages arrive live (`note.listen()`, the push connection Teams itself uses, undocumented).
- Files and pictures show as `[file: name]` and `[picture]`. Reactions, channels, calls, presence and notifications are not
  there.
- When Teams limits requests (429), nothing more is asked before the time it names.

## Settings

| Setting | Default | |
|---|---|---|
| Sign in | | opens Microsoft's sign-in page in your browser and shows the steps |
| Address after sign-in | | where the address of the empty Microsoft page goes; used once, then cleared |
| Sign out | | stops OutNote and deletes the saved sign-in from this computer |
| Use my own Python (Advanced) | empty = the built-in OutNote | only to try another OutNote: the full path of a Python 3.11 or newer that has OutNote 2.3.1 |

## Security

- OutNote runs as a child process (`src/bridge.py`), started only while signed in or signing in, spoken to over stdin and
  stdout. No shell; neither texts nor tokens are on a command line. It ends when the plugin is switched off or Webox ends
  (its input closes; after two seconds it is killed, both of its processes).
- The built-in OutNote is one executable inside the plugin library. On first use it is written to
  `plugin-files/dev.webox.plugins.outnote/bridge/outnote-bridge-<OutNote version>-<SHA-256 prefix>[.exe]` (executable for
  your user only on Linux). Its SHA-256 is checked against the one built into the plugin before every start; a file that
  does not match is written again, and older versions in that folder are deleted. The plugin's own hash in the repository
  index (and the index signature) covers the embedded executable. Python variables (`PYTHONPATH` and the like) and the
  working folder add no code to it.
- The sign-in is a refresh token in OutNote's own file, `plugin-files/dev.webox.plugins.outnote/outnote-token` in Webox's
  configuration folder. It is a credential for your Microsoft 365 account. It is never logged; signing out and uninstalling
  the plugin delete it.
- Teams text goes between Teams and Webox's window only: not to Webex, not to other plugins, not to a file.

## Building

CI (`.github/workflows/build.yml`) freezes `src/bridge.py`, OutNote 2.3.1 and its dependencies with
[PyInstaller](https://pyinstaller.org) into one executable per platform (`frozen/`), then builds the plugin, whose `build.rs`
embeds it. Everything comes from `frozen/requirements.txt`, a lock file with SHA-256 hashes (`pip --require-hashes
--only-binary :all:`; regenerate it with the command in `frozen/requirements.in`). The executable is not packed (no UPX).

```sh
cd plugins/outnote/frozen
python -m pip install --require-hashes --only-binary :all: --no-deps -r requirements.txt   # Python 3.12, a virtual environment
python build.py --fake      # dist/outnote-bridge[.exe], its self-test, and the test build dist/outnote-bridge-fake[.exe]
cd ../../.. && cargo build --release -p collabhost_outnote
```

`dist/outnote-bridge --version` loads OutNote and its native modules and prints the versions; it contacts no one. The test
build has the stand-in OutNote of `tests/fake` in it, and `cargo test` runs the bridge test against it. Without
`frozen/dist`, `cargo build` still works (with a warning): that plugin has no built-in OutNote and needs a Python 3.11+ with
OutNote 2.3.1 (`py -3 -m pip install outnote==2.3.1`), found as `py -3` / `python` / `python3` or set in "Use my own Python".
