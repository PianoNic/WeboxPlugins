# Microsoft Teams in Webox: feasibility and work plan

Status: plan, 2026-12-07. Read-only research. Nothing here was tried against a Microsoft account.

Goal: the OutNote plugin (`plugins/outnote`) does what the official Teams client does, calls included. Today it shows
Teams 1:1, group and meeting chats: it reads them, sends plain text and receives new, edited and deleted messages live.

## Evidence base

| Source | What was read |
|---|---|
| OutNote 2.3.1 (`PianoNic/OutNote`, tag `v2.3.1`) | `_teams.py`, `_native.py`, `_live.py`, `_people.py`, `_files.py`, `_calendar.py`, `_mail.py`, `_stream.py`, `docs/clients.md` |
| This repository | `plugins/outnote/src/bridge.py`, `lib.rs`, `README.md` |
| Webox `origin/main` (6f0523e2) | `docs/plugins.md` (contract 1.7, "External chats", data API, actions), `docs/calling-gap.md`, `src/cloud/locus/*`, `src/cloud/media.rs`, `src/media/*`, `src/ui/call*`, `src/platform/webview/*`, `Cargo.toml` |
| purple-teams (`EionRobb/purple-teams`, GPL-3.0, commit 8673465, 2026-11-25) | `docs/CALLING.md`, `teams_calling.c`, `teams_trouter.c`, `teams_call_sdp.c`: a working reimplementation of Teams 1:1 calls (NGC) |
| Microsoft Learn | "Microsoft Teams call flows"; ACS "Teams identity" quickstart, authentication overview and use cases; ACS retirement guide (September 2026) |
| Other | dev.to write-up of a raw ICE/DTLS/SRTP client against Teams' media servers (Go, pion) |

purple-teams is GPL-3.0 and this repository is MIT. It may be read as protocol documentation; no code is copied from it.
Everything about Teams' internal endpoints is reverse-engineered by others and can change without notice.

Conventions, as in Webox's `docs/calling-gap.md`:

- **Status**: done, partial, missing.
- **Effort**: S up to 1 day, M a few days, L a week or more, XL several weeks.
- **Prio**: 1 used every day, 2 common, 3 rare or licence-gated.

---

## 1. What exists today

### 1.1 OutNote 2.3.1

OutNote signs in once with the OfficeHome client and keeps a FOCI family refresh token. A broker redeems it for
whichever first-party client a call needs. This happens without an app registration and without admin consent.

- **Graph**: `Office d3590ed6` has `Chat.ReadWrite`, `ChannelMessage.Send`, `Files.ReadWrite.All`, `Calendars.ReadWrite`,
  `People.Read.All` and `Mail.*`. `OfficeHome 4765445b` has `Presence.Read.All`.
- **Teams' own services**:
  - `api.spaces.skype.com` gives a skypetoken through `teams.microsoft.com/api/authsvc/v1.0/authz`. That answer also
    names the region's `chatService` and `unifiedPresence` hosts.
  - `presence.teams.microsoft.com` has a scope of its own.
- **Not reachable**:
  - The Teams web client `5e3ce6c0` is not in the family: it is an SPA client and its tokens are bound to the origin.
  - `OnlineMeetings.Read` is not carried by any FOCI client.

What it has, by area:

| Area | OutNote 2.3.1 | Path |
|---|---|---|
| Chat list | `chats()`, `unread_chats()`, `find_chat()` | Graph `me/chats`; chatsvc `conversations` (`_native_chats`) |
| Messages | `chat_messages()`, `chat_message()`, `stream("chats")` | chatsvc `conversations/{id}/messages`, Graph fallback |
| Send | `send_chat_message()` (HTML, @mentions, importance), `create_chat()`, `send_to()` | Graph |
| Edit, delete, undelete | `edit_chat_message()`, `delete_chat_message()`, `undelete_chat_message()` | Graph |
| Reactions | `react()`, `unreact()` (write only; reading needs chatsvc `properties.emotions`) | Graph `setReaction` |
| Read state | `mark_chat_read()`, `mark_chat_unread()` | Graph |
| Pins, hide, members, rename | yes | Graph |
| Teams, channels, threads | `teams()`, `channels()`, `channel_messages()`, `channel_message_replies()`, `send_channel_message()`, `reply_to_channel_message()` | Graph (throttles heavily; `ChannelMessage.Send` depends on the tenant) |
| Images in messages | `message_images()` (Graph hostedContents) | Graph. Not supported: chatsvc AMS URLs (`*.asm.skype.com`) |
| Files in messages | `message_files()`, `download_shared()`, `upload()` | Graph / OneDrive |
| Typing | `send_typing()`, `clear_typing()`; live `typing` / `stop_typing` | chatsvc `Control/Typing`, Trouter |
| Live events | `listen()`: messages, edits, deletions, typing, presence of watched people | Trouter (`go.trouter.teams.microsoft.com/v4/a`, registrar `TeamsCDLWebWorker_2.7`) |
| Presence | own: `presence()`; others: `presences()`, `teams_presence()`; live: `listen(presence=[...])` | Graph (OfficeHome); unified presence |
| Setting own presence | no | |
| People | `find_users()`, `user()`, `resolve_user()`, `people()`, `suggest_recipients()`, `contacts()`, own `photo()` | Graph |
| Other people's photos | no (`users/{id}/photo/$value` is one call away) | |
| Activity feed, mentions | `activity()` (`48:notifications`), `mentions()` (`48:mentions`) | chatsvc streams |
| Call history | `call_history()` (`48:calllogs`) | chatsvc stream |
| Meetings | `events()`, `today()` with `onlineMeeting.joinUrl`; `meeting_thread_id()`, `meeting_chat_messages()`; `transcripts()` (usually 403) | Graph calendar |
| Voicemail | indirectly: Teams voicemail is a mail item in the Exchange mailbox, which `emails()` / `download_attachment()` read | Graph mail |
| Calls (signalling, media) | no | |

### 1.2 The bridge and plugin (this repository)

| Area | Status |
|---|---|
| Chat list (50), open, older pages (up to 500), send plain text, mark read | done |
| Live new, edited and deleted messages | done (`note.listen()`) |
| Files and pictures | shown as `[file: name]` and `[picture]` |
| Reactions, channels, threads, typing, presence, people, notifications, calls | missing |

### 1.3 The Webox plugin ABI (contract 1.7, `origin/main`)

What a plugin can do for another service today:

- **`chats.*`** (External chats):
  - Methods: `chats.spaces`, `chats.messages`, `chats.status`, `chats.sent`.
  - Events: `chats.opened`, `chats.read`, `chats.send`, `chats.older`.
  - Messages carry `id`, `author`, `author_id`, `text`, `html`, `mine`, `published_ms` and `edited`.
  - The docs say plainly: *"Calls, files, GIFs, reactions, threads, editing, forwarding, scheduled sending, link
    previews and desktop notifications do not exist there."*
- **Other parts a Teams plugin can use**:
  - `ui.toast` (shown as a desktop toast when the window is not in front)
  - `ui.dialog`, `ui.confirm`
  - `ui.view.*`: declarative views in the slots a layout offers
  - `plugin.data_dir`, `settings.*`, `i18n.*`, `clipboard.write`
  - `ui.dispatch`: its `call.*` actions only drive Webex calls.
- **Read-only**:
  - The data API (`data.*`) exposes Webex data only (`people`, `presence`, `calls`, `call_history`, `meetings`,
    `notifications`).
  - A plugin cannot add items to it.
- **Media hooks**: `camera.filter`, `camera.source` and `media.*` give a plugin camera pictures. There is no audio and no
  call hook.
- **Not available to plugins**:
  - providing calls, presence, people or notifications for an external service
  - opening a webview
  - attachments, reactions, typing or threads in external chats

### 1.4 Webox's own calling stack (reusable for Teams)

| Part | Where | Teams relevance |
|---|---|---|
| WebRTC peer connection: ICE, DTLS-SRTP, RTP (`webrtc` 0.14, pure Rust) | `src/cloud/media.rs`, `ice_socket.rs`, `sdp.rs` | Teams offers DTLS as well as SDES (below), so a DTLS answer may work. `webrtc-srtp` has `AeadAes256Gcm`, the profile Teams uses with SDES |
| Opus (`ropus`), AEC3/AGC2, denoise, jitter buffer, devices (`cpal`) | `src/media/{audio,mic,denoise,jitter}.rs` | Teams' web client offers Opus (PT 102), G.722, PCMU and PCMA |
| H.264 decode (OpenH264), camera capture and send, screen capture and H.264 encode | `src/media/{video,camera,share}` | Teams video is H.264 (PT 107, RTX PT 99) |
| Call UI: toast, call window, inline stage, roster, devices, stats | `src/ui/call_toast.rs`, `src/ui/call_win/*`, `src/ui/call/*` | Today bound to `cloud::locus::CallView`. A plugin's call needs a provider-neutral view |
| WebView2 / WebKitGTK / WKWebView | `src/platform/webview/*` | Used for the sign-in and the YouTube player. It could host Teams web or the ACS SDK |

---

## 2. Feature inventory: Teams compared with OutNote, Teams' endpoints and the Webox ABI

For each feature:

- **OutNote**: whether OutNote 2.3.1 has it.
- **Teams service**: the internal Teams service that does it.
- **ABI today**: whether Webox's plugin ABI can show it.
- **Missing**: the work left.

### A. Messaging

| # | Feature | OutNote 2.3.1 | Teams service | ABI today | Missing | Effort | Prio |
|---|---|---|---|---|---|---|---|
| A1 | 1:1 / group / meeting chats: list, read, send text | yes | chatsvc (`{region}.ng.msg.teams.microsoft.com/v1/users/ME/conversations`), Graph | yes (`chats.*`) | done in the plugin | – | 1 |
| A2 | Rich text and @mentions (send) | yes (`html`, `mentions`) | Graph / chatsvc `RichText/Html` | composer is plain text; HTML is shown | ABI: a mention picker fed by the plugin (`chats.people`), composer markdown to HTML | M | 1 |
| A3 | Edit and delete own messages | yes (Graph) | chatsvc `PUT .../messages/{id}` or Graph | no | ABI: `chats.edit`, `chats.delete` events; message menu for external chats | S plugin, M Webox | 1 |
| A4 | Reactions: show and set | set only | chatsvc `properties.emotions`; `PUT .../messages/{id}/properties?name=emotions` or Graph `setReaction` | no | OutNote: parse `emotions`. ABI: `reactions` on messages, `chats.react` event | M | 1 |
| A5 | Replies, quotes (chat "reply" = quoted block) | no (raw HTML has `<blockquote itemtype=...>`) | chatsvc HTML | HTML blockquote is drawn | plugin: keep the quote in `html`; ABI `chats.reply` with `parent` | S–M | 2 |
| A6 | Typing: show and send | yes, both | Trouter `Control/Typing`, chatsvc | no | ABI: `chats.typing` method and a `chats.typing` event from the composer | S | 2 |
| A7 | Read receipts ("Seen by") | no | chatsvc `threads/{id}/consumptionhorizons` | no | OutNote and ABI (`read_by` per message or space) | M | 2 |
| A8 | Unread counts and mark unread | flag only; `mark_chat_unread` | chatsvc / Graph | `unread` flag | ABI: a count and a "Mark unread" menu entry | S | 2 |
| A9 | Inline images (pasted, GIFs) | Graph hostedContents only | AMS `{region}-api.asm.skype.com/v1/objects/{id}/views/imgo` with skypetoken; Giphy cards | no (`[picture]`) | OutNote: AMS fetch. ABI: an image attachment with bytes or a `plugin-file:` handle the plugin serves | M | 1 |
| A10 | Files: show, download, send | download via Graph sharing links; `upload()` to OneDrive | `properties.files` (SharePoint / OneDrive links); sending = upload to the user's OneDrive "Microsoft Teams Chat Files" + share + message with `files` property | no (`[file: name]`) | ABI: attachments (name, size, open / save action through the plugin), `chats.attach` from the composer | L | 1 |
| A11 | Send GIFs, stickers, emoji picker | no | Giphy card / AMS image | no | ABI: Webox's GIF and emoji pickers for external chats | M | 2 |
| A12 | Adaptive cards, Loop components, polls | no | `properties.cards`, Loop (Fluid) | no | show a fallback text; full Loop is out of scope | S fallback | 3 |
| A13 | Create chat, add or remove people, rename, leave, hide, pin | yes (Graph) | Graph | no | ABI: `chats.new` dialog backed by `chats.people`, space menu entries (`space.menu` exists for Webex spaces only) | M | 2 |
| A14 | Chat search | no (Graph search API for chats is limited) | substrate search `substrate.office.com/search/api/v2/query`, or chatsvc filters | no | OutNote: substrate scope probe. ABI: global search fed by plugins | L | 2 |
| A15 | Message drafts, scheduled send, forward | no | Teams client side / `Forward` = new message | no | S each once A3 exists | S | 3 |

### B. Teams and channels

| # | Feature | OutNote 2.3.1 | Teams service | ABI today | Missing | Effort | Prio |
|---|---|---|---|---|---|---|---|
| B1 | Joined teams, channel list | yes (Graph) | Graph, or chatsvc conversations with `productThreadType` `TopicThread` / `Space` (dropped by `chat_from_native` today) | flat list only | ABI: a team grouping (`chats.spaces` gains `team` / `team_title`) | M | 1 |
| B2 | Channel posts and replies (threads) | read via Graph; send needs `ChannelMessage.Send` | chatsvc: channel = conversation, reply chain = `;messageid=` | no threads | ABI: thread view for external spaces (`parent` on messages, `chats.thread_opened`). OutNote: chatsvc channel reads (Graph throttles) | L | 1 |
| B3 | Channel files tab, wiki, apps tabs | `channel_files()` | Graph / SharePoint | no | content tab for external spaces | M | 3 |
| B4 | Shared and private channels, team management | partial (Graph) | Graph | no | later | L | 3 |

### C. Presence, people, notifications

| # | Feature | OutNote 2.3.1 | Teams service | ABI today | Missing | Effort | Prio |
|---|---|---|---|---|---|---|---|
| C1 | Others' presence, live | yes (`listen(presence=...)`, `teams_presence`) | unified presence `presence.teams.microsoft.com/v1/presence/getpresence`, Trouter pubsub | no | ABI: `people.provide` with `presence` per external person; avatars in external chats show it | M | 1 |
| C2 | Own presence: show, set (Available, Busy, DND, BRB, Away, Offline), status message, "until" | read only | unified presence `/v1/me/forceavailability/`, `/v1/me/endpoints/` (publishing an endpoint is what makes the user look online), `/v1/me/publishnoteasync` | no | OutNote: endpoint publish plus forced availability. ABI: a second status for the plugin's service in the status menu | M | 1 |
| C3 | People search, profile card, photo | search yes; photo own only | Graph `users`, `users/{id}/photo`, `me/people` | no (`people.search` reads Webex only) | ABI: `people.search` provider and profile card for external people | M | 1 |
| C4 | Desktop notifications for new messages | Trouter events present | Trouter | `ui.toast` (text only, prefixed with the plugin name, no click target) | ABI: `notify` with title, body, avatar and a click that opens the external space; follows Webox's DND and per-space mute | S–M | 1 |
| C5 | Activity feed (mentions, reactions, replies) | yes (`activity()`, `mentions()`) | chatsvc `48:notifications` | no | ABI: an activity page or a plugin view in a slot | M | 2 |
| C6 | Org chart, contacts groups, favourites | partial | Graph | no | later | M | 3 |

### D. Meetings and calls

| # | Feature | OutNote 2.3.1 | Teams service | ABI today | Missing | Effort | Prio |
|---|---|---|---|---|---|---|---|
| D1 | Meetings list (calendar with Teams links) | yes (`events()`, `joinUrl`) | Graph calendar | no (meetings page is Webex only) | ABI: plugin-provided meetings in the meetings page, "Join" handled by the plugin | S–M | 1 |
| D2 | Meeting chat | yes (`meeting_chat_messages`, chats of type `meeting`) | chatsvc | yes (as a chat) | done | – | 1 |
| D3 | Incoming 1:1 VoIP call: ring, answer, decline | no | Trouter `callNotification` on an NGC endpoint (`NextGenCalling`, template `DesktopNgc_2.3:SkypeNgc`, path `<surl>NGCallManagerWin`), control links on `api.flightproxy.teams.microsoft.com/api/v2/ep/cc-*.cc.skype.com/...` | no | see section 3 | L | 1 |
| D4 | Outgoing 1:1 VoIP call | no | `POST api.flightproxy.(teams.microsoft\|skype).com/api/v2/cpconv` with an SDP offer | no | see section 3 | L | 1 |
| D5 | Mute, hold, devices, volume, DTMF | no | `updateEndpointState`, hold = renegotiation `sendonly` | no | section 3, 4 | M | 1 |
| D6 | Video in 1:1 calls | no | H.264 m=video, renegotiation to add or remove it | no | section 3 | L | 2 |
| D7 | Screen share: receive and send | no | in calls and meetings, VBSS (a video stream `a=x-source:applicationsharing-video`, port 3481) | no | needs a capture first | XL | 2 |
| D8 | Group calls, join a meeting | no | conversation `join` with the meeting's thread id, roster updates over Trouter, the meeting's media processor (multi-stream video subscription, usually over a data channel) | no | XL natively; S through options A or C | XL | 1 |
| D9 | Call history | yes (`call_history()`) | chatsvc `48:calllogs` | no (Webex `call_history` only) | ABI: plugin-provided call records in the calls page | S–M | 2 |
| D10 | Voicemail | via mail (Exchange voicemail items with a WMA / MP3 attachment) | Graph mail | no (voicemail page is Webex Calling) | ABI: plugin voicemail items; playback through Webex's player | M | 3 (needs Teams Phone) |
| D11 | PSTN calls (dial a number) | no | the same `cpconv` with a `4:+<E.164>` participant; needs a Teams Phone licence and a calling plan or Direct Routing | no | after D4 | M | 3 |
| D12 | Transfer, park, forward, simultaneous ring, delegation | no | call controller | no | later, only with real traces | L | 3 |
| D13 | Meeting extras: raise hand, reactions, captions, lobby, recording, breakout rooms | no | conversation / meeting services | no | through option A or C only | XL | 3 |

---

## 3. Calling

### 3.1 What a Teams 1:1 call looks like

This is put together from Microsoft's "Teams call flows" page and purple-teams. purple-teams placed and took real calls,
with audio and video, against a personal (Teams for Life) account. It has not tried work or school accounts, but it
carries their endpoint registration.

1. **Identity.** The skypetoken from `teams.microsoft.com/api/authsvc/v1.0/authz` is the one OutNote already gets.
   Calling requests carry `X-Skypetoken`, plus `X-Microsoft-Skype-Client` (a client identity string; the backend answers
   400 without one), `X-Microsoft-Skype-Chain-Id` and `X-Microsoft-Skype-Message-Id`.
2. **Registration.** The Trouter session that OutNote's `listen()` opens is registered once more at
   `teams.microsoft.com/registrar/prod/V2/registrations` as a calling endpoint. Without that, nothing rings here.
   - Work and school: appId `NextGenCalling`, templateKey `DesktopNgc_2.3:SkypeNgc`, path `<surl>NGCallManagerWin`.
   - Personal: `SkypeSpacesWeb` / `TFLSkypeSpacesWeb_2.0` with transport context `TFL`, registered twice (`<epid>` and
     `<epid>-gg`).
   - Trouter replies must echo `MS-CV` + `.0`, `trouter-request` and `trouter-client: {"cd":<ms>}`. Otherwise frames are
     sent again and roster updates stop.
3. **Incoming call.**
   - A `callNotification` arrives over Trouter (gzip bodies are flagged by `X-Microsoft-Skype-Content-Encoding`). It
     carries:
     - the offer (`mediaContent.blob`, content type `application/sdp-ngc-1.0` or `-0.5`)
     - the relay (`links.udpTransport`)
     - control links (`attach`, `progress`, `reject`, ...) on `api.flightproxy.teams.microsoft.com/api/v2/ep/cc-<region>.cc.skype.com/...`
   - While it rings:
     - The client POSTs `attach` with a `join` of the conversation. Its answer has the acceptance link and the
       conversation's `leave` link.
     - It then POSTs `progress` (ringing).
     - Attaching early is what stops the ring when the call is answered on another device.
   - To answer:
     - two POSTs to `<conversation>/updateEndpointState`
     - a POST to the acceptance link: `callAcceptance` with the SDP answer and `acceptedCallModalities`
     - a PUT to `updateEndpointMetadata`
4. **Outgoing call.**
   - `POST https://api.flightproxy.skype.com/api/v2/cpconv` (work accounts: the `teams.microsoft.com` flightproxy) with
     the offer.
   - The callee's answer comes back on our `callAgent` `mediaAnswer` link.
   - Backend URLs that name a host directly are reached through `api.flightproxy.../api/v2/cp/<host>/...`.
5. **During the call.**
   - Renegotiation offers (adding video, hold, a new media leg) come on the `mediaRenegotiation` link and are answered at
     `mediaNegotiation.links.mediaAnswer`.
   - Our own renegotiation (camera on or off) keeps the ICE credentials and the key. Its `negotiationTag` is
     `<participantId>;v_<n>`.
6. **End.**
   - Hang-up POSTs the conversation's `leave` link (answered 204).
   - `callEnd` carries the cause. An answer on another device is code 487 with the phrase "Call cancelled as it was
     accepted by another fork."

**Media**:

- **ICE**: full ICE with host, server-reflexive and relay candidates. The relay is Microsoft's "Transport Relay"
  (`world.relay.skype.com:3478` answers STUN; ports UDP 3478–3481, TCP 443 as fallback).
- **Keying**: offers carry SDES `a=crypto ... AEAD_AES_256_GCM` and a DTLS fingerprint. purple-teams answers with SDES.
  Browsers can only answer with DTLS, so the web client must, and the dev.to write-up saw Teams' server take
  `a=setup:active`.
- **Codecs**:
  - The web client offers Opus PT 102, G.722, PCMU and PCMA. The desktop client also has SILK and SATIN, which no open
    implementation needs.
  - Video is H.264 PT 107 with RTX PT 99, with `nack`, `nack pli`, `goog-remb` and `transport-cc` feedback.
  - Teams uses `a=x-ssrc-range`, `a=x-source:main-video` and `a=x-mediabw:` attributes. An `m=x-data` line is declined
    with port 0.
- **Observed quirks**:
  - Video packets above about 1200 bytes were lost in Teams' relays.
  - A receiver must send a PLI about every 2 seconds, or Teams' server stops video after about 11 seconds.
  - The SFU answers audio first and adds video in a second offer.
- **TURN credentials**: what the web client uses (a token service for the relay) has not been captured publicly.
  purple-teams gets by with STUN only and the call's own relay link.

Group calls and meetings use a media processor in the cloud. Joining is a conversation `join` with the meeting's thread
id; the roster arrives as `rosterUpdate` over Trouter. Video in meetings is multi-stream: the client subscribes to
streams, and nobody has published how. That is why native meetings are XL.

### 3.2 Azure Communication Services as a Teams user ("Custom Teams Endpoint")

Microsoft's supported way for a third-party app to make Teams calls as a Teams user:

- **SDKs**:
  - `TeamsCallAgent` (`createTeamsCallAgent`, `startCall`, `join(meetingLink)`, `incomingCall`) exists in the JavaScript
    SDK.
  - The Windows SDK `Azure.Communication.Calling.WindowsClient` (WinRT, for WinUI 3 or UWP, so callable from Rust only
    through WinRT bindings) has it too, as do Android and iOS. The .NET server SDK does not.
  - There is no Linux or macOS desktop SDK. The JS SDK in a webview is the only cross-platform route.
- **What it does**:
  - 1:1 VoIP calls to Teams users (with the chat thread id)
  - ringing with Teams' other endpoints for incoming calls
  - joining meetings by link
  - PSTN with a Teams Phone licence
  - video and screen share
- **What it costs in setup** (the blocker):
  - An Entra **app registration** with the delegated permissions
    `https://auth.msft.communication.azure.com/Teams.ManageCalls` and `Teams.ManageChats`, consented by the user or, in
    most school and company tenants, by an **admin**.
  - An **ACS resource** in an Azure subscription. The Entra token is exchanged for an ACS token with that resource's
    key (HMAC) or RBAC, server side. Shipping the key in a desktop app hands everyone the resource.
  - Per-minute ACS billing for the resource owner.
  - OutNote's whole point is to avoid all of this. Whether any FOCI client can mint a
    `auth.msft.communication.azure.com` token is unknown. Even if one can, the exchange still needs someone's ACS
    resource.
- **Lifetime**:
  - In September 2026 Microsoft announced the retirement of standalone ACS on 2028-09-30.
  - The Calling SDK gets a breaking change (a new major SDK) and stays supported only with "Teams-aligned" scenarios
    (Teams Meeting Interoperability, Teams Phone Extensibility).
  - Whether Teams-identity calling counts is not stated. Treat it as a moving target.

### 3.3 Options for Teams calls in Webox

#### Option A: ACS Calling Web SDK in a hidden WebView2 page, Webox's own call UI

- **How it works**:
  - A small local page loads the ACS Calling JS SDK in a WebView with a non-persistent profile.
  - The plugin (OutNote) gets the Entra token for `auth.msft.communication.azure.com`. The user's own token service
    (their ACS resource) exchanges it.
  - The page drives `TeamsCallAgent`. A JS bridge (`chrome.webview.postMessage`) carries call state, roster and mute to
    Webox's call UI and actions back to the page.
  - Audio and video run inside Chromium's WebRTC (getUserMedia). Webox's AEC, devices and Smart Audio are not used.
    Video can be shown by making the WebView the stage, or by copying frames out (expensive).
- **Effort**: M for 1:1 audio with incoming ring. L with video and meetings. Webox must allow permission prompts
  (microphone and camera) in its WebView.
- **Risk**: low on the protocol (supported SDK); high on setup:
  - It needs an app registration, admin consent in most tenants, an Azure subscription and billing.
  - ACS's own retirement and SDK break in 2028.
  - About 150–250 MB of RAM for the WebView while it is loaded.
- **ToS and account risk**: lowest. It is Microsoft's documented path. A tenant admin sees a named app.
- **Minimal proof**: a stand-alone HTML page and a person with their own Azure subscription and app registration.
  `createTeamsCallAgent`, then `startCall` to themselves on a second device. No Webox change is needed for the proof. It
  only shows whether the token chain works for that user's tenant.

#### Option B: native Teams signalling (plugin) plus Webox's media engine

- **How it works**:
  - The OutNote bridge gains NGC signalling: endpoint registration, `callNotification`, attach, progress, accept,
    `cpconv`, renegotiation and leave. All of it is HTTPS plus the Trouter socket it already runs, with the skypetoken it
    already has.
  - The media runs in Webox: its WebRTC stack, Opus, AEC, devices, H.264 and call UI. It runs through a new ABI where
    the plugin passes the remote SDP and gets Webox's local SDP back.
  - Keying: DTLS-SRTP first, which is the code path Webox already runs for Webex. If Teams' NGC refuses a DTLS answer
    from a non-browser endpoint, SDES with AEAD_AES_256_GCM is the fallback. That needs ICE plus `webrtc-srtp` used
    directly instead of `RTCPeerConnection`, as purple-teams does with libnice and GStreamer.
- **Effort**:
  - 1:1 audio, both directions: L (about 2–3 weeks), split into the batches below.
  - 1:1 video: L.
  - Group calls and meetings: XL with an unknown end; the media processor's multi-stream protocol is unpublished.
- **Risk**: high and ongoing:
  - Undocumented endpoints and SDP dialect; they change when Microsoft ships web client updates.
  - It must send a client identity string like the web client's.
  - Tenant policies (calling policy, Conditional Access) may refuse it.
  - Only purple-teams has shown it works, and only on personal accounts.
- **ToS and account risk**:
  - Moderate. It is an unofficial client on undocumented APIs, as OutNote's Trouter and chatsvc use already is.
  - It looks like Microsoft's own first-party client to the tenant, which a strict admin may object to.
  - Signing in is unchanged (FOCI), so no new consent prompt and no new sign-in log entries beyond OutNote's.
  - Abuse detection on the call controller is unknown. Keep the request rate at web-client levels and never retry in
    loops.
- **Resource cost**: lowest. It is the same engine as Webex calls, with no browser.
- **Minimal proof**: a Rust test binary that is not shipped and not run automatically. It reads a recorded, scrubbed
  `callNotification` from a file, builds Webox's answer SDP, and checks it against purple-teams' documented shape. This
  step needs no account. The first live proof is manual: a colleague calls the user's account. A user cannot call
  himself, so this needs a second person, or Teams' "Make a test call" bot once the user has read its id from the web
  client's traffic.

#### Option C: Teams web in a WebView2 window

- **How it works**:
  - Calls and meetings open `teams.microsoft.com/v2` in a Webox-owned WebView window with its own persistent profile
    folder in the plugin's data folder.
  - Deep links (`teams.microsoft.com/l/call/0/0?users=<upn>`, the meeting `joinUrl`) start a call or a join.
  - The user signs in once in that window. This is the Teams web sign-in, separate from OutNote's token, because Teams
    web is an SPA client outside the FOCI family.
  - Everything works because it is Microsoft's client: meetings, screen share, PSTN, voicemail, transfer, lobby,
    captions.
  - Webox's own call UI is not used. The window is Teams' UI.
- **Effort**: S–M. Webox needs a `webview.open` method for plugins (allowed hosts, a profile per plugin, media
  permissions, closing it). Incoming calls ring only while the window is loaded. OutNote's Trouter can still show a
  Webox toast ("Answer in Teams") by reading `callNotification` frames. That works only if it registers a calling
  endpoint (Option B, step 1), and then Teams counts it as a ringing device, so the toast must not appear without the
  window ready to answer.
- **Risk**: low. Teams web supports Edge (Chromium), which WebView2 is.
- **ToS and account risk**: lowest of all. It is the official client in an official engine.
- **Resource cost**: high, about 400–800 MB of RAM while open. Against Webox's goal of using less than Webex, open it
  only for a call or meeting and close it after.
- **Minimal proof**: open the meeting `joinUrl` in Webox's existing WebView2 code path from a debug build, with the user
  signing in by hand.

#### Recommendation

1. **Ship C first, as the "everything else" escape hatch.**
   - It costs little, it is safe for the account, and it covers meetings (D8, the most used call type in schools and
     companies), screen share, PSTN and voicemail at once.
   - It also gives a real Teams call next to Webox for comparison while B is being built.
2. **Build B for 1:1 calls as the native goal.**
   - Only B gives the Webox experience: its call UI, devices, AEC, low RAM and no second sign-in.
   - purple-teams has shown that 1:1 NGC calls work against Teams' backend and published the message shapes.
   - Webox already owns every media part (ICE, SRTP including AES-256-GCM, Opus, H.264, devices, call UI).
   - Do it behind a setting marked experimental. Stop it if the work-account registration is refused.
   - Group calls and meetings stay on C until someone documents the media processor protocol.
3. **Do not build A.**
   - It is the only fully documented path, but it needs per-user Azure resources and an app registration with admin
     consent, which OutNote exists to avoid.
   - Microsoft is retiring standalone ACS and breaking the Calling SDK in 2028.
   - Keep it written down in case a tenant offers such an app officially. The Webox side is the same ABI as B's call UI
     plus C's webview.

---

## 4. ABI additions Webox needs

All additions are named methods and events (contract 1.6 style): no table change, versioned by name, checked with
`host.has`. External ids keep the `external:` prefix and the guarantee that nothing reaches Webex (`src/cloud/external.rs`).

### 4.1 External chats, extended (`chats.*` version 2)

- Messages gain the following fields:
  - `parent` (thread), `quote`
  - `reactions: [{emoji, count, mine, people?}]`
  - `attachments: [{id, name, size?, kind: image|file|gif, width?, height?}]`
  - `mentions_me`
  - `read_by: [person ids]`
  - `system` (a system line)
- `chats.spaces` items gain:
  - `team` / `team_title` (grouping for channels)
  - `unread_count`, `muted`, `avatar` (a person id from `people.provide`)
  - `kind`: `direct` / `group` / `channel` / `meeting`
- New events, each only to the plugin that owns the chat:
  - `chats.edit {space, id, text}`, `chats.delete {space, id}`
  - `chats.react {space, id, emoji, on}`
  - `chats.reply {space, parent, id, text}`
  - `chats.typing {space}` (throttled by Webox to one per 5 s)
  - `chats.attach {space, id, path, name}`: a file chosen by the person, path given once
  - `chats.attachment_open {space, message, attachment, save_to?}`
  - `chats.thread_opened {space, parent}`
  - `chats.mark_unread {space}`
  - `chats.new {people: [...], topic?}`
- New methods:
  - `chats.typing {space, people: [...]}`: show "X is typing"
  - `chats.attachment_data {space, message, attachment, bytes_b64 | path}`: an image or file the plugin fetched, kept in
    Webox's cache
  - `chats.notify {space, id, title, text, avatar?}`: a desktop notification that follows Webox's DND and per-space mute
    and opens the space when clicked
- Webox UI: the message menu, reaction picker, emoji and GIF pickers, attach button and thread pane turn on for external
  chats according to a `features` list the plugin sends in `chats.spaces`. Webox draws a control only when the plugin
  says it can do that action.

### 4.2 People and presence (`people.*` for providers)

- `people.provide {people: [{id, name, email?, title?, department?, photo?, presence?: {state, text?, until?}}], replace?}`
  adds external people into Webox's people cache. Ids are `external:<plugin>:<id>`. `photo` is image bytes or a path in
  the plugin's data folder; never a URL Webox would fetch with credentials.
- `people.presence {updates: [{id, state, text?, until?}]}` sends live updates. `state` is one of Webox's presence
  states, mapped from Teams' `availability` / `activity`.
- Events:
  - `people.search_external {query, id}`: answered with `people.results {id, people}`, merged into Webox's search, the
    people picker and new-chat dialog.
  - `people.profile_opened {id}`: the profile card asks for details.
- Own status:
  - `status.provide {label, states: [...], current}` adds a second status row ("Teams: Available") to the status menu.
  - `status.set {state, text?, until?}` is the event when the person picks one.

### 4.3 Calls from a plugin (`calls.*`)

This is the biggest addition. Webox owns the media and the UI. The plugin owns the signalling.

- **Methods** (plugin to Webox):
  - `calls.incoming {id, from: person id, name, video, space?}`: Webox shows its incoming-call toast and rings, with the
    same DND, ringtone, "Answer on computer" and decline behaviour as Webex calls.
  - `calls.state {id, state: connecting|ringing|connected|reconnecting|ended, cause?, roster?: [...]}`.
  - `calls.remote_sdp {id, sdp, kind: offer|answer, keying: dtls|sdes}`: Webox's media engine takes the far side's SDP.
  - `calls.remote_candidate {id, candidate}`.
- **Events** (Webox to the plugin):
  - `calls.answer {id, video}`, `calls.decline {id}`, `calls.hang_up {id}`
  - `calls.start {person | space, video}`: from the call buttons of an external chat, a profile card or the calls page
  - `calls.local_sdp {id, sdp, kind}`, `calls.local_candidate {id, candidate}`
  - `calls.mute {id, on}`, `calls.hold {id, on}`, `calls.video {id, on}`, `calls.dtmf {id, tones}`: the plugin tells its
    service, and Webox already did the local part.
- **The media engine** in a mode where Webox does not talk to Locus.
  - The SDP dialect hooks are plugin-provided: `calls.sdp_profile {id, codecs: [...], rtcp_fb: [...], extra_attrs: [...],
    bundle: bool, max_packet: 1200, pli_interval_ms: 2000}`, so Teams' `a=x-*` lines and PT numbers fit without
    Teams-specific code in Webox.
  - SDES keying (AES-256-GCM) is an engine option next to DTLS.
- **Call UI**: `CallView` becomes provider-neutral, so the call window, inline stage, roster, devices, mute and deafen,
  stats and themes' `call_stage@1` / `call_roster@1` work unchanged. The UI state keys (`call.active`, `call.state`,
  `call.space`, `call.name`) cover plugin calls too. `ui.dispatch` `call.*` actions route to the call's owner.
- **Rules**: one call at a time across Webex and plugins. A Webex call refuses to start while a plugin call runs, and
  the other way round. Ending one never touches the other. Mute and deafen (`voice.mute`) are Webox-wide.
- **History and voicemail**:
  - `calls.history {records: [{id, peer, direction, started_ms, duration_s, missed}]}` adds records to the calls page.
  - `voicemail.items {items: [{id, from, received_ms, duration_s, transcript?, unread}]}` lists voicemail.
  - The `voicemail.play {id}` event is answered with `media` bytes or a path.

### 4.4 Webview for plugins (`webview.*`, for option C)

- `webview.open {id, url, title, allowed_hosts: [...], profile: "<name>", media: bool, size?}` opens a Webox-owned
  window:
  - WebView2 / WebKitGTK / WKWebView
  - a persistent profile in the plugin's data folder
  - navigation limited to `allowed_hosts` (other links open in the system browser)
  - microphone, camera and screen-capture permission only if `media`, and then asked once per site through Webox's own
    prompt
- `webview.close {id}`; events `webview.closed {id}` and `webview.navigated {id, url}`.
- No script injection and no reading the page: a plugin cannot use it to scrape a session.
- Closing the plugin closes its windows.

### 4.5 Meetings (`meetings.*`)

- `meetings.provide {meetings: [{id, title, start_ms, end_ms, organizer?, join: true}]}` adds Teams meetings to Webox's
  meetings page and the "Join" reminders.
- The `meetings.join {id}` event goes to the plugin, which opens option C, or B once meetings are native.

---

## 5. Batch plan

Each batch can ship on its own: a plugin release (`chore: OutNote x.y.z`) and, where needed, a Webox release first. A
Webox change always comes with `host.has` checks in the plugin, so an older Webox keeps today's behaviour.

**Test rules, every batch**:

1. No test, CI job or script signs in to Microsoft or uses the user's account.
2. Plugin tests run against `tests/fake` (the stand-in OutNote the bridge test already uses). It gains fake chatsvc,
   Trouter and calling data as JSON fixtures written by hand from the published shapes, never recorded from the user's
   account unless the user scrubs and commits them himself.
3. Webox tests use local loopback only: two media engines in one process, a local fake signalling peer.
4. Each batch ends with a short manual checklist the user runs with his own Microsoft account. Results are reported in
   the PR, and the batch is released for that test, as with Webex calling.

### Batch 1: what OutNote already has (plugin only, no Webox change)

- Reactions shown as text under the message (`👍 2`). This needs a small OutNote change: parse `properties.emotions` in
  `message_from_native`, upstream in PianoNic/OutNote.
- Quotes kept as HTML blockquotes.
- Meeting chats marked as such in the title.
- Activity feed and @mentions as a "Teams activity" pseudo-chat (read-only), from `activity()`.
- Call history as a "Teams calls" pseudo-chat (read-only), from `call_history()`.
- Desktop notification for a new message in a chat that is not open, through `ui.toast` (text only), with a setting to
  turn it off.
- Typing shown in `chats.status` ("Anna is typing…").
- **Tests**: bridge unit tests with fixture messages (emotions, blockquote, activity items); `cargo test` on the fake
  bridge.
- **Manual**: the user sends a reaction and a reply from his phone and checks they show.
- **Effort**: S–M.

### Batch 2: external chats v2 in Webox (Webox, then plugin)

- `chats.*` v2 from section 4.1: edit and delete, reactions, typing, attachments (images first), mark unread, unread
  counts, `chats.notify`, `features`.
- The plugin implements it:
  - edit and delete through Graph
  - reactions through Graph `setReaction`
  - typing through `send_typing`
  - images through Graph hostedContents, then AMS (a new OutNote method)
  - file links through `download_shared`
- **Tests**:
  - Webox unit tests for every new field and limit, in the style of `method_tests.rs`. They check the external-chat
    isolation: nothing reaches `Client::req`, other plugins and the data API.
  - Bridge tests for each new command against the fake.
- **Manual**: edit, delete, react, send a picture, receive a picture and a file, both ways with a colleague.
- **Effort**: L, split into PRs per feature.

### Batch 3: people and presence (Webox, then plugin)

- `people.provide`, `people.presence`, external people in search and the new-chat dialog, profile cards, avatars with
  presence in external chats.
- The plugin uses `listen(presence=...)` for everyone in the listed chats, `find_users()` for search, and
  `users/{id}/photo` (a new OutNote method).
- Own status: `status.provide` with Teams' forced availability and endpoint publishing (new OutNote methods), default
  off.
- **Tests**: Webox unit tests (mapping, isolation, cache limits); bridge tests with fixture presence frames.
- **Manual**: the user's colleague changes status; the user sets "Busy" in Webox and checks it on his phone.
- **Effort**: M–L.

### Batch 4: channels and threads

- `chats.spaces` with `team` grouping and `kind: channel`.
- Thread view for external chats (`parent`, `chats.thread_opened`, `chats.reply`).
- The plugin reads channels through chatsvc (reply chains), not Graph, because Graph throttles.
- **Tests**: Webox UI state tests for the thread pane; bridge fixture tests.
- **Manual**: read and reply in a class or team channel.
- **Effort**: L.

### Batch 5: Teams web window for meetings and calls (option C)

- `webview.*` in Webox (section 4.4), `meetings.provide` (4.5) and call buttons in external chats that open the Teams
  web deep link.
- The plugin lists today's meetings from `events()` and joins them by opening the `joinUrl`.
- **Tests**:
  - Webox: allowed-host filtering, profile path, permission prompt and close-on-disable. Run against a local file page,
    not a Microsoft URL.
  - Bridge: meeting list conversion from fixture events.
- **Manual**: the user joins one real meeting and places one call through the window, and reports RAM use against the
  official Teams client.
- **Effort**: M.

### Batch 6: plugin calls in Webox (Webox only)

- `calls.*` ABI (4.3), provider-neutral `CallView`, an engine mode without Locus, SDP profile hooks, SDES AES-256-GCM
  keying next to DTLS.
- **Tests**:
  - Loopback: two engines in one process place a call through a fake plugin, with DTLS and with SDES-GCM. Audio must
    arrive both ways over ICE. This follows purple-teams' `test_pmedia_loopback` idea, written fresh.
  - UI state tests show that toast, call window and actions behave the same for a plugin call.
  - A test that a Webex call and a plugin call cannot overlap.
- **Manual**: none with Teams yet. A Webex call regression check.
- **Effort**: L.

### Batch 7: Teams 1:1 audio calls (plugin; experimental setting, default off)

1. Register the calling endpoint on the existing Trouter session (work and school: `NextGenCalling`; personal:
   `SkypeSpacesWeb`), with the reply headers Trouter needs.
2. Incoming: `callNotification` → `calls.incoming`; attach and progress; answer (`updateEndpointState`, acceptance with
   Webox's SDP); decline; leave; `callEnd` causes, including "accepted by another fork".
3. Outgoing: `cpconv` with Webox's offer, the answer from the `mediaAnswer` link.
4. Mute (`updateEndpointState`), hold (renegotiation), DTMF if the backend takes it.

- **Tests**:
  - Bridge tests with hand-written `callNotification`, acceptance, renegotiation and `callEnd` fixtures following
    purple-teams' published shapes. Every request the bridge would send is captured by the fake and compared with the
    expected method, URL template and JSON shape. Nothing goes on the network.
  - Secret scrubbing tests: no skypetoken, key or ICE password in logs.
- **Manual**, done by the user:
  1. A colleague calls him: rings in Webox and on his phone, answered in Webox, audio both ways, hang up.
  2. The same call answered on the phone: Webox stops ringing.
  3. He calls the colleague from Webox.
  4. Mute.
  5. If anything is refused, he sends the call log (scrubbed by design).
- **Exit**: if the work or school tenant refuses the endpoint registration or the DTLS answer, try SDES. If that is
  refused too, stop B and document why. Option C stays.
- **Effort**: L.

### Batch 8: Teams 1:1 video and screen share receive

- The far side's video (H.264 PT 107, PLI every 2 s, packets of at most 1200 bytes); our camera through renegotiation;
  receiving a share (VBSS) if captured traces show its shape.
- **Tests**: loopback video between two engines with the Teams SDP profile; SDP golden tests.
- **Manual**: a video call with a colleague; the colleague shares a screen.
- **Effort**: L.

### Batch 9: call history, voicemail, PSTN (licence-gated)

- `calls.history` from `call_history()`; `voicemail.items` from the mailbox's voicemail items; PSTN dialling through
  `cpconv` with a `4:` participant.
- PSTN and voicemail only matter for users with Teams Phone.
- **Tests**: fixture-based conversion tests.
- **Manual**: only if the user's account has Teams Phone.
- **Effort**: M.

### Later, only with new evidence

- Native group calls and meetings (D8, D13).
- Transfer, park and delegation (D12).
- Chat search through substrate (A14).
- Loop components (A12).

Each needs a captured trace of the web client first. The user records it in his own browser if he chooses to; nothing
is recorded automatically.

---

## 6. Open questions

1. Does Teams' NGC take a **DTLS** answer from a non-browser endpoint on a work or school account, or only SDES? This
   decides whether Webox's existing `RTCPeerConnection` path can be reused as is.
2. Which **TURN credential** service does the web client use, and does the FOCI skypetoken get access to it? Without
   TURN, calls from restrictive networks fail (purple-teams uses STUN only).
3. Does registering a `NextGenCalling` endpoint from a FOCI-token session trigger anything visible to a tenant admin
   (a new "device", a sign-in log entry)? The user can check his own account's sign-in activity page after Batch 7.
4. Can any FOCI client mint `https://auth.msft.communication.azure.com/Teams.ManageCalls`? This only matters if option A
   is reconsidered, and it still needs an ACS resource.
5. The id of Teams' "Make a test call" bot, for a manual call test that needs no second person.
