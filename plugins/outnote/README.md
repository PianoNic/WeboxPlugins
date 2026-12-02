# OutNote

Your Microsoft Teams chats in Webox: 1:1, group and meeting chats in the space list under **External chats**, with new
messages as they arrive. It uses [OutNote](https://github.com/PianoNic/OutNote), which needs no app registration and no
administrator.

Needs a Webox with the host methods `chats.*` and `plugin.data_dir` (docs/plugins.md in the Webox repository, "External
chats"). On an older Webox the plugin says so in a toast and does nothing.

## Set up

1. Install Python 3.11 or newer and OutNote 2.3.1:

   ```sh
   py -3 -m pip install outnote==2.3.1        # Windows
   python3 -m pip install outnote==2.3.1      # Linux (in a virtual environment; then set "Python" to its python)
   ```

2. Open **Settings > Plugins > OutNote > Settings** and press **Sign in**.
3. Microsoft's page opens in the browser. Enter the code Webox shows and sign in there.

The plugin installs nothing itself and never asks for a password.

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
| Sign in | | shows the code and opens Microsoft's sign-in page |
| Sign out | | stops OutNote and deletes the saved sign-in from this computer |
| Python | empty = the system's (`py -3`, `python` / `python3`) | the Python that has OutNote, as a full path |
| Copy the install command | | |

## Security

- OutNote runs as a child process (`src/bridge.py`), started only while signed in or signing in, spoken to over stdin and
  stdout. No shell; neither texts nor tokens are on a command line. It ends when the plugin is switched off or Webox ends.
- The sign-in is a refresh token in OutNote's own file, `plugin-files/dev.webox.plugins.outnote/outnote-token` in Webox's
  configuration folder. It is a credential for your Microsoft 365 account. It is never logged; signing out and uninstalling
  the plugin delete it.
- Teams text goes between Teams and Webox's window only: not to Webex, not to other plugins, not to a file.
