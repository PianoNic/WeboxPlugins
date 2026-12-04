# Advanced Player

YouTube links in chats play in Webox's own video player instead of YouTube's: the same controls as shared videos (play and
pause, seek, time, volume, full screen, keys), in the look of the current theme, plus a quality menu, **Download** and
**Open on YouTube**. A right click on a YouTube link or link card offers **Download video** too.

The videos come from an [ArgonFetch](https://github.com/PianoNic/ArgonFetch) server, by default the one its developers host
(`https://app.argonfetch.dev`). Webox does the playing; this plugin only talks to the server.

## What is sent where

- Nothing happens before you press play or download on a video. Webox never asks the server in advance.
- The server gets the video's plain address (`https://www.youtube.com/watch?v=<id>`) and nothing else: no Webex data, no
  sign-in, no name, none of the other parameters of the posted link.
- Webox then fetches the file from the server (https only, public servers only, checked again after every redirect) and
  deletes it when the player closes. A download is written straight to the file you chose, never held in memory, and a
  file cut short or cancelled is removed.

## Settings

| Setting | Default | Meaning |
|---|---|---|
| Use the server | on | off: videos play in YouTube's own player and there is no download |
| Server address | `https://app.argonfetch.dev` | an `https://` address of an ArgonFetch server; empty turns it off |

When the server is off, cannot be reached, refuses a video or answers late, Webox plays the video in YouTube's own player
and says why.

## API used

From the ArgonFetch repository (`docs/api.md`, `docs/public/openapi.json`, `src/ArgonFetch.API/Controllers/FetchController.cs`,
`StreamController.cs`): `GET /api/Fetch/GetResource?url=<link>` answers the renditions with a `key` each;
`GET /api/Stream/Combined/<key>` (picture and sound muxed into MP4) and `GET /api/Stream/Media/<key>` (`?format=mp3` for a
converted MP3) deliver them. There is no authentication. Keys expire an hour after the resolve. Errors are RFC 7807
problem details (400, 404, 415 with a reason such as DRM, 502, 503 while the server updates itself).

The player plays the MP4 renditions up to 1080p with the M4A (AAC) sound track, because every platform decodes those.

## Needs

A Webox with the host methods `video.play` / `video.source` (player) and `ui.confirm` 2, `ui.save_file`, `ui.progress`
(download). On an older Webox the plugin says so once and does nothing else, and videos play as before.
