# OutNote

Your Microsoft Teams chats in Webox: 1:1, group and meeting chats, with new messages as they arrive. It uses
[OutNote](https://github.com/PianoNic/OutNote), which needs no app registration and no administrator.

By default they get a space of their own: a Teams icon in Webox's navigation (the rail, or the server bar in the Discord-like
themes; a one-colour Teams-style silhouette, cut with SVG masks, that Webox draws in the colour of its other navigation icons) with a dot for unread chats, which opens a list of only your Teams chats. Switch off **Show in its own space** on the
plugin's page in Settings > Plugins to list them with the Webex spaces under **Teams chats** instead.

Needs Webox 0.10.0 or newer: `chats.provider` (drawn as a mask), external chats version 2 (`chats.reply`, `chats.edit`,
`chats.delete`, `chats.react`, `chats.typing`, `chats.attachment`, `chats.notify`), `chats.avatar`, system rows
(`chats.messages` version 2) and `plugin.data_dir` (docs/plugins.md in the Webox repository, "External chats"). On a Webox without external chats the plugin says so in a toast and does nothing.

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
- New, edited and deleted messages arrive live (`note.listen()`, the push connection Teams itself uses, undocumented). A
  deleted message shows as "This message was deleted.", as in Teams.
- Your own messages: **Edit message** (the menu, the pencil, or the up arrow in an empty message box) and **Delete message**,
  through Graph (`edit_chat_message`, `delete_chat_message`).
- **Reply**: sent as Teams' own clients do (a reference to the message answered); replies show the quote of what they answer.
- **Reactions**: shown under each message with their counts (read from the chat service's `emotions`, which OutNote does not
  parse itself), set and taken back with the quick reactions, the picker or a click on a chip (Graph `setReaction` /
  `unsetReaction`; Teams' classic six by their names, any other emoji as itself).
- **Typing**: "Anna is typing…" while someone types (live), and Teams shows yours (`send_typing` / `clear_typing`).
- **Pictures** show inline: pasted ones, GIFs from Teams' GIF tab, and pictures shared as files. The bridge fetches them the
  way Teams' own clients do, and hands Webox the bytes:
  - a pasted picture from Graph (`/chats/{id}/messages/{id}/hostedContents/{id}/$value`) with the Graph sign-in, or from the
    chat service's media store (`*.asm.skype.com`, `*.asyncgw.teams.microsoft.com`, `/v1/objects/{id}/views/imgo`) with the
    chat service's token (`Authorization: skype_token …`, from Teams' sign-in `authz`), also when a message names only the
    object (`itemid`);
  - a GIF from Giphy or Tenor (exact hosts), and Teams' own static pictures, with no sign-in at all;
  - a picture shared as a file (OneDrive / SharePoint): Graph's drive item behind the link (`/shares/u!…/driveItem`) gives a
    short-lived download address at SharePoint or OneDrive, fetched with no sign-in.

  At most 16 MB each, only PNG, JPEG, GIF and WebP, no redirects followed. A picture anywhere else stays its alt text or
  `[picture]` and is never fetched, so your sign-in never goes anywhere else. Other files show as `[file: name]`.
- **Profile pictures** instead of initials: a person's Teams photo (Graph `/users/{id}/photos/64x64/$value`) for 1:1 chats
  and on their messages, a group chat's own picture from the chat service (`threadProperties.picture`), each looked up at
  most every 6 hours.
- **What Teams posts by itself** shows as Teams shows it, from the chat service's own messages (`Event/Call`,
  `RichText/Media_CallRecording`, `RichText/Media_Card`, `ThreadActivity/*`) or Graph's `eventDetail`:
  - calls and meetings that start, end (with their length: "Meeting ended · 45 min") or are missed, people who join or
    leave, and a new chat name are system rows (an icon and one line, as Webox's own);
  - a recording or transcript is a small card: its title, and **Play recording** / **Open transcript** as a link of its own
    that opens in your browser (a recording that failed or is still being made is a system row);
  - cards of bots and apps (adaptive, hero and thumbnail cards) show their text, a part on each line, and their links.

  Messages of an app or of Teams itself carry the app's name (or "Microsoft Teams") and an app picture instead of a person's.
- **Desktop notifications** for new messages from others, as for Webex messages: Do not disturb, quiet hours and Webox's
  notification settings apply, nothing shows for the chat you have open, and a click opens the chat. A switch in the
  settings turns them off.
- Channels, calls and presence are not there yet (see docs/teams-gap.md).
- When Teams limits requests (429), nothing more is asked before the time it names.

## Settings

| Setting | Default | |
|---|---|---|
| Sign in | | opens Microsoft's sign-in page in your browser and shows the steps |
| Address after sign-in | | where the address of the empty Microsoft page goes; used once, then cleared |
| Sign out | | stops OutNote and deletes the saved sign-in from this computer |
| Desktop notifications | on | a notification for each new Teams message from someone else |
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
- Teams text goes between Teams and Webox's window only: not to Webex, not to other plugins, not to a file. Webox never
  fetches anything from Microsoft itself: pictures are bytes the bridge hands over.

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
