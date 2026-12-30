# Voice input

## Sub-features

- `dictation-entry`: The composer's monochrome microphone button appears in every Chat, Group thread, and Board Task thread when the Space advertises `voice_input`. Only when **Talk** is available in an idle, empty one-to-one Chat with `voice_realtime` enabled does the microphone also show **Dictate**; every composer's microphone keeps the accessible name **Dictate · Voice input** and the tooltip **Dictate and edit before sending**. In an empty composer, holding `Cmd+D` (macOS) or `Ctrl+D` (Windows/Linux) starts the flow and releasing it stops and transcribes (key repeat does not restart it; a click or tap on the microphone still toggles). In Neha Desktop's focused Companion Bar, holding and releasing the same shortcut starts and finishes in-bar dictation; its microphone button keeps its click toggle. The desktop companion audio allowlist accepts `audio/aac` in addition to the other browser recording types. A saved `neha.voice.mic` input is used when present; if the device disappears, the recorder retries the default input and clears the stale choice. When more than one authorized microphone is detected, the same preference is editable in the voice Dock's Microphone menu and Settings → Models → Voice models. An older Space that does not advertise the capability hides the button and ignores the shortcut.
- `dictation-flow`: Selecting the microphone checks `GET /api/voice/config` before touching the microphone. Starting a dictation claims the shared audio channel first, stopping read-aloud, an inline audio file player, or a live voice conversation; starting any of those cancels the dictation in progress. The pill becomes an in-place recording strip with **Dictating**, **Cancel dictation**, a monochrome level meter and timer, and **Finish dictation**; a calm line above says **Dictation writes to your draft only. It does not send.** Finishing shows **Transcribing…**, posts the original recording bytes to `POST /api/voice/transcribe`, and inserts the transcript at the caret without clearing the draft, attachments, Group mentions, or reply target. In the Chat and Group composer on a touch screen, holding the microphone speaks until release, sliding up enters the cancel area, sliding further locks the recording, and a quick tap toggles a longer recording. The Board Task thread uses the same tap-to-toggle, finish, retry, and restore controls.
- `dictation-polish`: With **Tidy spoken dictation automatically** on in **Settings → Preferences** (the default), the Space tidies the transcript through its lightweight assist path, correcting filler words, self-corrections, and visible Bot/Board names. When the text changed, the composer shows **Polished · Not sent** and **Restore original**; selecting it (or `Cmd+Z` / `Ctrl+Z` immediately after insertion) restores the raw transcript. A failed, timed-out, or implausible tidy-up returns the raw transcript with no interruption.
- `dictation-context`: For a Chat dictation request, the Space reads up to the last six plain Messages (about three turns) through the normal Message read boundary and extracts a bounded list (at most 30 terms, within about 400 characters) of quoted terms, ASCII identifiers/file-name fragments, and visible Bot/Board names, newest first. Stopwords, pure numbers, credentials, URLs/emails, Cards, attachments, and older turns are skipped; a failed read degrades to no terms. The same list becomes the speech-to-text multipart `prompt` and a `Context terms` line in the tidy-up prompt. A Chat with no usable recent text sends no prompt. Only the Realtime STT channel sends no prompt; the HTTP upload, the socket's HTTP/WAV fallback, and the tidy pass all use this context.
- `dictation-streaming`: While recording, the controller opens same-origin `GET /api/voice/dictate` (WebSocket) when available and sends `VoiceDictateClientFrame::Start` with the selected STT override, Chat and polish flag (no language hint is sent on Start; language remains a standalone HTTP transcription POST hint), then 16 kHz mono Int16LE PCM as binary frames. PCM is buffered locally until the recorder's analyser proves the take is not silent; a silent take never sends PCM and ends with Cancel/Empty. The server answers `Ready{stt,streaming}`, zero or more `Partial{text}`, then exactly one of `Final{text,raw_text,polished}`, `Empty`, or `Error{code,message,recoverable}`. `Final` segments that arrive while the take is still recording are kept and previewed through `Partial`, and the closing `Final` returns their join, so a long take does not lose earlier words. Partials render in weak/muted ink in the recording strip and clear on Finish/Empty/Error/Cancel; Final uses the existing caret insertion, tidy/Restore original, and never sends the message. If the socket is unavailable, closes before a Final, or returns a recoverable Error before a Final, the client keeps recording and its retained MediaRecorder Blob falls back to `POST /api/voice/transcribe` once on Finish; the 130-second socket utterance cap is such a recoverable Error, so a longer take is sent through POST rather than lost. An unrecoverable Error (for example a provider failure after Finish, or a real parameter/format invalid_argument) discards the pending Blob and shows the failure without a POST Retry or automatic upload. Cancel, hide, Chat switch, unmount, and Finish-after-cancel close the socket and ignore late frames. The Realtime STT channel is manual (no server VAD) and has no prompt channel; the socket's HTTP/WAV fallback, the standalone POST, and the tidy pass use the recent-turn context terms. One successful take writes one transcribe ledger row; Empty/Cancel/error write none.
- `dictation-recovery`: A silent take is discarded locally and sends no request. A failed upload keeps its Blob in memory and shows a calm failure row with **Retry**; Retry sends the same Blob without re-recording. Switching Chat or Group, closing the view, hiding the page (`visibilitychange`), or hiding Neha Desktop to its tray (`neha:window-hidden` dispatched by the shell) cancels recording, aborts the request, and drops late answers.
- `dictation-model-metadata`: Speech Models are recognized from an explicit role before name fallback: a custom Model's `speech` override (set in the custom endpoint form's Model role or **Settings → Models → model → Speech role**), a Provider listing/catalog speech type, then the historical name classifier. The role and its source (`custom`, `catalog`, `discovered`, `name`, `legacy`) are persisted in `field_sources.speech` so hydration and replay agree without a SQL migration; old records without it keep name fallback. A speech Model cannot call tools or become the Space default. A speech-only Provider (custom manual declarations or a listing whose selected Models are all speech) connects with no default Model and no tools; a Provider that offers any chat Model still needs a tool-capable default. The voice config and all dictation/read-aloud/conversation candidates read `ModelView.speech`, not a second name classifier. Anthropic Messages Providers still never qualify. The operator host model projection still falls back to name+protocol for Deployment models without stored speech metadata.
- `dictation-model-setup`: With no usable speech-to-text Model, selecting the microphone sends no microphone request and shows "No speech-to-text Model is connected yet. Add one in Settings → Models." with **Open model settings**. In **Settings → Models → Voice models**, choose Auto or a specific speech-to-text Model; streaming-only Models such as Deepgram Nova and Flux carry a **Streaming only** tag, and the section shows the read-only **Live voice** Model when a native realtime Model is available. Verify the choice stays on this device and does not change read-aloud. **Settings → Preferences** holds the tidy-up switch. The server resolves Auto as Personal then Space then Deployment speech-to-text Models and refuses overrides the acting User cannot use.
- `dictation-billing`: `POST /api/voice/transcribe` and the `GET /api/voice/dictate` WebSocket share the same admission: each call follows the usual quota and credit rules (an audio-priced call reserves a full hour of audio, never the browser hint), one transcription request in flight per Account is allowed (HTTP 429 / `rate_limited`), the body/utterance is bounded (25 MiB; 130 s of PCM on the socket), only webm/mp4/ogg/wav/mp3/aac Content-Types are accepted on HTTP, and one `transcribe` usage ledger row is written per successful upstream answer (token usage plus audio duration: the Provider-reported duration when present, otherwise the clamped browser-measured duration; a failed upstream call writes no row).

## How to get to it (user POV)

- Sign in to a Local Space and connect an OpenAI-compatible Provider whose `/v1/models` lists a speech-to-text Model such as `whisper-1` or `gpt-4o-transcribe` (or declare one on a custom endpoint). A catalog Provider that lists speech models works the same way.
- Open a Chat, Group thread, or Board Task thread. The microphone button sits in the composer beside the send control with the accessible name **Dictate · Voice input**; in an idle, empty one-to-one Chat it also shows the visible label **Dictate**.
- Without any speech-to-text Model (for example a text-only Provider, or an Anthropic Messages Provider), selecting the microphone shows the no-model notice and **Open model settings**; verify no `getUserMedia`/microphone prompt and no `/api/voice/transcribe` request happen.
- Record a real or fake-device tone and select **Finish dictation**. The transcript lands at the caret; with polishing, the status line shows **Polished · Not sent** and **Restore original**.
- On a phone viewport (390×844), the same flow works in the composer; touch-and-hold shows the slide-to-cancel / slide-to-lock hints.
- For failures, toggle the fake upstream to return HTTP 500 for `/v1/audio/transcriptions`, finish a recording, confirm the failure row with **Retry**, restore the upstream, and select **Retry**: the same Blob is sent without starting `getUserMedia` again.

## Driving it with control-neha

```bash
STATE=/tmp/neha-voice-state.json
node .agents/skills/verify-neha/control-neha.mjs launch \
  --state "$STATE" --binary <built neha> --ui ui/dist
node .agents/skills/verify-neha/control-neha.mjs setup-owner --state "$STATE"
# Then point the Owner session's browser at a fake OpenAI-compatible upstream
# that serves /v1/models, /v1/chat/completions (SSE), and
# /v1/audio/transcriptions (JSON with text and optional usage).
node .agents/skills/verify-neha/control-neha.mjs teardown --state "$STATE"
```

The fake upstream for PR 1 verification lives at
`/data/workspaces/neha-project-context/work/voice-pr1-verify/fake-upstream.mjs`
and its Playwright driver at `verify.mjs` in the same folder. Chromium needs
`--use-fake-device-for-media-stream --use-fake-ui-for-media-stream` and, for a
deterministic tone or silence, `--use-file-for-fake-audio-capture=<wav>` with
`--enable-features=WebRtcAllowUseFileForFakeAudioCapture`; grant the
`microphone` permission on the Space origin.
Voice V2 dictation assets live under
`/data/workspaces/neha-project-context/work/` in `voice-v2-pr1-verify/`,
`voice-v2-pr2d1-verify/`, `voice-v2-pr2d2-verify/`, `voice-v2-pr2e1-verify/`,
`voice-v2-pr4a-verify/`, `voice-v2-pr4c2-verify/`, `voice-v2-pr4c3-verify/`,
and the post-merge audit follow-up in `voice-v2-audit-verify/`; their evidence
is under `/data/workspaces/neha-project-context/evidence/2026-12-*-voice-v2-*/`.

Relevant focused checks:

```bash
pnpm --dir ui exec vitest run src/shared/dictation src/shared/voice src/pages/chat/ui/chat/Composer.dictation.test.tsx src/pages/settings/ui/settings/VoiceModelsFold.test.tsx src/pages/settings/ui/settings/PreferencesSection.test.tsx
cargo test --locked -p neha-model-client --lib speech::
cargo test --locked -p neha-space --all-features --test it server::voice
just desktop-check
```

## Gotchas

- The server never transcodes audio: the browser's container (typically
  `audio/webm;codecs=opus` in Chromium, `audio/mp4` in Safari) is forwarded to
  the Provider's `/audio/transcriptions` multipart endpoint.
- `AudioContext` must be created and resumed synchronously inside the click or
  pointer gesture, before any `await`, or Chromium autoplay / Android WebView
  keeps it suspended and the level analyser reads silence.
- The `media-src 'self' blob:` CSP entry is required for any blob-backed audio
  preview; SPA navigation and Strict CSP must stay free of errors.
- The chosen voice Model override and the polish switch are device-local
  preferences (`localStorage`); a second browser uses Auto unless it chooses
  its own override.
- Neha Desktop grants `media` (audio only) just for saved/active Space
  origins; Console, launcher, picker, unknown origins, video capture, and every
  non-media permission stay denied. macOS asks for microphone access through
  `systemPreferences.askForMediaAccess`.
- `neha:window-hidden` reaches live Space views when the Desktop window closes
  to its tray, when macOS/app-level Hide fires (`window.on("hide")`), and when
  a Space view is detached by switching Space, launcher, or root; the Web
  client's own hiding uses `visibilitychange`.
