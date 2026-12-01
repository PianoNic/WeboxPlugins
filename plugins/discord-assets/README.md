# Discord Assets Importer

Imports Discord's gg sans font and the icons the [Discord theme](../../themes/discord) uses. They are downloaded from
Discord's public web client onto your computer. Webox and this plugin don't include them, and they never end up in a
repository.

**Settings > Plugins > Discord Assets Importer > Settings:**

| Button | What it does |
|---|---|
| Import Discord assets | Downloads the files and saves them in the Discord theme's user-assets folder. Then Webox loads the theme again. Run it again after Discord changes its look. |
| Remove imported assets | Deletes the imported files. The theme then uses Webox's own font and icons. |

## What the import does

1. A plain GET of `https://discord.com/app`: no account, no cookies, no other headers. It reads which script and style
   files the page loads.
2. It reads the style files until it has found the `@font-face` rules of gg sans, weights 400, 500, 600 and 700 (upright).
   It downloads those four WOFF2 files and converts them to TrueType in Rust with
   [wuff](https://crates.io/crates/wuff) (MIT; its Brotli decoder is `brotli-decompressor`, BSD-3-Clause / MIT).
3. It reads the scripts, starting with the main bundle, until it has found the 23 icons. Icons are found by the export
   name of their component (`MicrophoneIcon`), or, if a name changed, by a signature of their shapes. Hashed file names
   are never relied on. The icons are written as plain one-colour SVGs: shapes in Discord's transparent secondary
   colour are left out.
4. Only when everything is there does it write the files, through temporary files, into the folder Webox gives it
   (`themes.user_assets_dir`). Then it asks Webox to reload the theme (`themes.reload`).

Every request goes to `https://discord.com/` over https, without redirects. Each request has timeouts and a size cap,
and the whole import stops at 160 MB. Usually it takes about two seconds and reads about 15 MB. Nothing is sent
anywhere else, and nothing from the downloaded files is run: they are only read as text.

If Discord changes its web client so that something can't be found, the plugin says what is missing ("Couldn't find
the gg sans font, weight 500: Discord changed its web client, so the importer needs an update") and changes nothing.
If only some icons are missing, it imports the rest and names the missing ones; Webox's own icons stay in their place.

Needs Webox 0.3.21 or newer (`themes.user_assets_dir`, `themes.reload`).

## Tests

`cargo test -p collabhost_discord_assets` runs against made-up client files. This repository holds no Discord data, and
the test font is a single square made for the test. `cargo test -p collabhost_discord_assets -- --ignored --nocapture`
imports from the real discord.com (into `DISCORD_ASSETS_OUT` if set) and checks every icon's signature.
