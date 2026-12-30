# Read-aloud

## Sub-features

- `read-aloud-entry`: In a Chat or Group thread, a Bot reply's action bar offers **Read aloud** beside **Copy**. The control appears only when the Space advertises `voice_speech`; an older Space hides it. On compact screens it lives in the message action menu. It is not offered on User messages or in the Board Task dialog.
- `read-aloud-flow`: Selecting **Read aloud** shows **Loading audio…**, then **Stop reading** while the reply streams from `POST /api/voice/speech`. The Space requests 24 kHz 16-bit mono PCM from the synthesis Provider (`/audio/speech` for OpenAI-compatible Models, `/tts/bytes` with `Cartesia-Version` and Bearer auth for Cartesia) and streams the bytes back with `x-voice-audio-format: pcm`; the browser plays them through the same-origin `AudioWorklet` in `ui/public/pcm-player.worklet.js`, resampling the 24 kHz PCM to the `AudioContext`'s actual rate when the browser refused 24 kHz so a 44.1/48 kHz context keeps the reply's tempo. Starting read-aloud silences an inline audio file player, a live voice conversation, and a dictation in progress through the shared audio-channel coordinator. Selecting **Read aloud** on another reply stops the first one; **Stop reading** ends immediately. Leaving the Chat, hiding the page, hiding Neha Desktop to its tray (`neha:window-hidden`), or unmounting stops playback. A failure shows a calm inline status under the reply and leaves the button ready to try again.
- `read-aloud-mp3-fallback`: When the browser cannot use an `AudioWorklet` (or the Space falls back because the Provider rejects PCM), the client requests `format: "mp3"`; the Space returns `audio/mpeg` and a plain `<audio>` element plays the response from a `blob:` URL, which is revoked on stop/end/failure.
- `read-aloud-summary`: Replies up to 600 characters without a code block or table are spoken after Markdown stripping. Longer replies and replies containing fenced code or a Markdown table are first rewritten into a short spoken script by the lightweight assist path (`AssistKind::VoiceSpeech`); code, tables, links, and Markdown syntax stay out. An unavailable, timed-out, quota-refused, or invalid assist reply falls back to a Markdown-stripped script. The Message and its Record are untouched. The assist call is billed under the existing `review` call kind.
- `read-aloud-model-setup`: In **Settings → Models → Voice models**, choose a synthesis Model for read-aloud and preview a short sample. Auto resolves Personal → Space → Deployment synthesis Models and prefers `gpt-4o-mini-tts`, `tts-1`, `tts-1-hd`, `cosyvoice-v2`, `cosyvoice-v1`, `kokoro`, `fish-speech-1.5`, `speech-02-hd`; a built-in Cartesia speech-only Provider offers the fixed `sonic-3.6-2026-08-27` Model and connects without a chat default. The voice config names each TTS Model speech API (`openai` or `cartesia`); the client picks voices from that API, never from the name. Cartesia offers curated Skylar (default `db6b0ed5-d5d3-463d-ae85-518a07d3c2b4`), Daniel, Jacqueline, Gemma, Archie, and a custom voice id. Old OpenAI voice names on a device fall back to Skylar on Cartesia and are not sent. With no usable synthesis Model, selecting **Read aloud** shows "No speech synthesis Model is connected yet. Add one in Settings → Models." with **Open model settings**; the Space refuses the call before contacting any Provider. A Bot's settings offer **Voice** (Default, common OpenAI-compatible voice ids, or **Custom voice…** for a Provider-specific id); omitted voice sends `alloy` only for OpenAI's TTS family (`tts-1`, `tts-1-hd`, `gpt-4o-mini-tts`) and stays off the wire for other synthesis Providers. Any member who can open a shared Bot's settings can choose it on their own device; it is stored on this device only and does not change `bot_update` or the Bot's Record.
- `read-aloud-billing`: `POST /api/voice/speech` takes JSON `{ text, bot_id?, message_id?, provider?, model?, voice?, format? }` with a 1 MiB body limit and a 4096-character text cap, admits through the usual quota/credit checks, refuses a second in-flight synthesis request per Account with HTTP 429 (independently of dictation), and validates any Provider/Model override and any `bot_id` visibility. On the Provider's 2xx response it writes one `speech` usage ledger row (acting User, plus Bot attribution when given), billing the spoken text's characters at `tts_per_million_chars` (built-in OpenAI entries: `tts-1` $15/M, `tts-1-hd` $30/M, `gpt-4o-mini-tts` equivalent $16/M; Cartesia: a conservative $65/M characters estimate of credits, admin-overridable). The row is written before the first audio byte so a disconnect cannot lose it; the in-flight reservation is released before streaming. A rejected or failed Provider call writes no row. Old clients without `voice_speech` read `speech` rows as `review` through the `usage_summary.by_origin` capability projection.

## How to get to it (user POV)

- Connect an OpenAI-compatible Provider whose `/v1/models` lists a synthesis Model such as `tts-1`, `gpt-4o-mini-tts`, or `cosyvoice-v2` (or declare one on a custom endpoint). A Space with a text-only Provider still shows **Read aloud** on Bot replies and explains how to add a synthesis Model when it is selected.
- Open a Chat, send a message, and wait for a Bot reply. Hover the reply and select **Read aloud**. The button changes to **Stop reading** and the reply streams; select **Read aloud** on another Bot reply and confirm the first stops; select **Stop reading** to end.
- Send a request that yields a long reply containing code or a table; selecting **Read aloud** should send a spoken summary to the Provider instead of the raw Markdown. With the fake assist failing, the Provider receives Markdown-stripped prose.
- Force `AudioWorklet` unavailable in the browser: the client requests `format: "mp3"`, the Provider receives `response_format: "mp3"`, and playback still works.

## Driving it with control-neha

```bash
STATE=/tmp/neha-voice-readable-state.json
node .agents/skills/verify-neha/control-neha.mjs launch \
  --state "$STATE" --binary <built neha> --ui ui/dist
node .agents/skills/verify-neha/control-neha.mjs setup-owner --state "$STATE"
# Point the Owner's browser at a fake OpenAI-compatible upstream that serves
# /v1/models (with tts-1), /v1/chat/completions (SSE), and /v1/audio/speech
# (chunked PCM or MP3, plus failure modes).
node .agents/skills/verify-neha/control-neha.mjs teardown --state "$STATE"
```

The PR 2 verification assets live in
`/data/workspaces/neha-project-context/work/voice-pr2-verify/`
(`fake-upstream.mjs` and `verify.mjs`); evidence is in
`/data/workspaces/neha-project-context/evidence/2026-12-21-voice-pr2/`.
Voice V2 read-aloud assets live under
`/data/workspaces/neha-project-context/work/` in `voice-v2-pr1-verify/`,
`voice-v2-pr2c1-verify/`, `voice-v2-pr2c2-verify/`, `voice-v2-pr4a-verify/`,
`voice-v2-pr4c1-verify/`, and the post-merge audit follow-up in
`voice-v2-audit-verify/`; their evidence is under
`/data/workspaces/neha-project-context/evidence/2026-12-*-voice-v2-*/`.
Chromium is launched headless with `--autoplay-policy=document-user-activation-required`;
the MP3 fallback scenario disables `AudioWorkletNode` before page scripts run.
No microphone permission or fake media device is needed for read-aloud checks.

Relevant focused checks:

```bash
pnpm --dir ui exec vitest run src/shared/dictation src/shared/voice src/pcm-player.worklet.test.ts src/shared/http/client/client.voice.test.ts src/shared/api/ws/ws.subscribe.test.ts src/pages/chat/ui/chat/MessageActions.test.tsx src/pages/settings/ui/settings/VoiceModelsFold.test.tsx
cargo test --locked -p neha-model-client --lib speech::
cargo test --locked -p neha-space --all-features --test it server::voice
just ui-check
just ci
```

## Gotchas

- `AudioContext` must be created and resumed synchronously in the click handler before any `await`, or Chromium autoplay / Android WebView keeps it suspended. The client falls back to MP3 when `AudioContext` or `AudioWorklet` is unavailable.
- The PCM path uses a MessagePort queue, not `SharedArrayBuffer`; Space responses do not send COOP/COEP headers and the rest of the app must not need them. The worklet is served from the same origin (`ui/public/pcm-player.worklet.js`) under the existing `worker-src 'self'` and `media-src 'self' blob:` CSP entries. When the AudioContext's sample rate differs from 24 kHz (some browsers ignore the requested rate), the player resamples linearly to the context rate before posting samples; the voice conversation uses the same shared resampler.
- `POST /api/voice/speech` has its own 1 MiB body limit because the Space's global default is 64 KiB; the text is also capped at 4096 characters. `voice` is optional: OpenAI's TTS family receives `alloy` when it is omitted, while other synthesis Providers keep their own default; an explicit custom id is passed through. The Space streams the Provider's reply without transcoding.
- TTS billing is character-based (`tts_per_million_chars`); `gpt-4o-mini-tts` uses an effective per-character estimate of its token pricing. The synthesis call is recorded when the Provider accepts the text, not when playback ends.
- The speech synthesis override (`neha.voice.speech.tts`) and per-Bot reading voice (`neha.voice.speech.botVoice`) are device-local preferences; Bot voice is not part of `bot_update` or Schema. The HTTP voice shapes (`VoiceConfig`, `VoiceSpeechRequest`, `VoiceTranscribeResult`, and the session frames) are generated from `neha-space-api::voice` into `ui/src/generated/voice.ts`; `@/shared/http` re-exports them, and `@/shared/api` exposes them through its wire re-export.
- The `speech` call kind is additive; old clients without `voice_speech` read it as `review` in `usage_summary.by_origin`. An old Space binary reading new `speech` ledger rows is the same additive-enum rollback limitation documented for `transcribe`.
