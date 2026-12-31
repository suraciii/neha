# Voice input and read-aloud

Voice input turns a spoken recording into editable text at the caret of the
current composer. It works in a Chat, a Group thread, and a Board Task thread,
in a browser, in Neha Desktop, and in the Android app.

Voice input inserts text. It does not send a message, attach an audio file, or
create a separate conversation history. Read-aloud turns an existing Bot reply
into speech on demand. Real-time voice conversation in a one-to-one Chat is a
third, separate capability: you speak, the Bot answers aloud, and both sides
still appear as ordinary Messages.

## Dictate a message

1. Open the composer and select the microphone. When real-time voice is enabled
   in an idle, empty one-to-one Chat, it is labelled **Dictate** beside the
   dark **Talk** button. Otherwise, use the microphone icon. Its accessible
   name is **Dictate · Voice input**. While the composer is empty, hold
   `Cmd+D` on macOS or `Ctrl+D` on Windows and Linux to speak, and release it
   to stop and transcribe. A click on the microphone still toggles recording
   without holding.
2. Speak. The pill becomes an in-place recording strip with **Dictating**, a
   monochrome level meter, a timer, **Cancel dictation**, and **Finish
   dictation**. When the Space supports streaming dictation, the words
   recognized so far appear in faint ink while you are still recording; a
   silent take sends no audio and is discarded. A calm line above says
   **Dictation writes to your draft only. It does not send.**, so dictation
   stays distinct from the live conversation that sends what you say.
3. Select **Finish dictation** to stop recording. The strip reads
   **Transcribing…** (and the tidy status when tidy-up is on) while the
   recording is finished and tidied.
4. The transcript lands at the caret. Existing draft text, attachments,
   Group mentions, and the reply target stay in place. Edit it like any other
   draft, then send it as usual.

In the Chat and Group composer on a touch screen, press and hold the
microphone button to talk. Release to turn the recording into text. Slide up
to the cancel area and release to discard the recording, or slide further up
to the lock area to keep recording without holding. A short tap starts a
recording that stays on until **Finish dictation** is selected. Board Task
threads use the same tap-to-start and **Finish dictation** controls.

The microphone button appears only when the Space advertises voice input. It
stays available before any speech-to-text Model is configured, so selecting it
explains what is missing instead of hiding the feature.

## Recording failures and silence

- **Silence is never uploaded.** A recording whose level never rises above the
  background floor is discarded locally and shows
  "No speech was picked up. Try again a little closer to the microphone."
- **A failed upload keeps the recording in memory.** When the Space or the
  speech-to-text Provider fails, the composer shows a calm failure row with
  **Retry**. Retry sends the same recording again without asking you to speak
  again.
- **Leaving ends the recording.** Switching Chat, closing the view, hiding the
  Desktop window to its tray, or hiding the page cancels the recording, aborts
  the request, and discards any late answer.
- **The microphone prompt waits for you.** No browser or system permission
  prompt appears at startup. The first dictation asks for microphone access.
  If access is blocked, the composer says so and points to the browser or
  system permission settings.

## Choose a speech-to-text Model

The Space uses the acting User's usable speech-to-text Models. An
OpenAI-compatible Model transcribes a finished recording through
`POST {base_url}/audio/transcriptions`, while a streaming Model can transcribe
over its Provider's live session. The audio bytes leave the Space exactly as
recorded. The Space never transcodes them.

Models that serve speech-to-text are recognized from an explicit speech role
first: a role set by an Admin in **Settings → Models → model → Speech role**
wins, then the role a Provider's model metadata, model listing, or catalog
entry states. Models without an explicit role fall back to their name
(`whisper`, `transcribe`, `asr`, `sensevoice`, `stt`). Anthropic Messages
Providers never qualify because that protocol has no speech endpoint.

An endpoint that offers only speech Models (for example a local speech server
or a custom `whisper`/`tts` connection) can be added as a Provider with no
default chat Model. In the custom endpoint form choose **Speech-to-text** or
**Text-to-speech** for a manually entered Model, or pick only speech Models from
the endpoint's listing; the Provider is saved without a default chat Model. A
speech Model can never become the Space's default chat Model, and a Provider
that also offers chat Models still needs at least one tool-capable chat Model.

### Deepgram Nova streaming

Deepgram Nova-2 and Nova-3 Models stream over Deepgram's `/v1/listen`
WebSocket. They are streaming-only in Neha: the Space never sends them to
`/audio/transcriptions`, so they cannot serve an HTTP upload or the HTTP
fallback for another live Model. Add them as a custom Provider:

- **Base URL**: `https://api.deepgram.com` (a custom base URL that already ends
  in `/v1` is also accepted; the Space appends `/v1/listen`).
- **API key**: the Deepgram key (sent to Deepgram as
  `Authorization: Token <key>`).
- **Model**: `nova-3` (or a `nova-2` name) declared with the explicit
  **Speech-to-text** role (the `transcribe` metadata from the speech-role
  setup above).

Name-based classification also recognizes `nova-2*`, `nova-3*`, `deepgram` +
`nova`, and dated or vendor-prefixed forms, so a manually declared Nova Model
keeps working through a protocol or metadata refresh. Deepgram Flux is a
separate streaming protocol (below), not a Nova transcriber. No catalog
overlay or fixed pricing ships for Deepgram;
configure the Model's pricing if the Space enforces monthly spending limits.
Hold-to-talk and dictation send a manual commit (`Finalize`) with endpointing
disabled, while Hands-free uses Deepgram server-side VAD and endpointing.
Deepgram finalizes long speech in `is_final` segments; Neha accumulates those
segments and emits one utterance final when `speech_final`, an `UtteranceEnd`
marker, or a `Finalize` response (`from_finalize`) arrives. A speech end with
no recognized words still finalizes as an empty transcript, so the utterance
is released instead of waiting for the fallback timeout. The protocol paths are
covered by fake-WebSocket tests; a real Deepgram API key is required to verify
live TLS/authentication, VAD, `Finalize`, and transcripts, and is not verified
here.

### Deepgram Flux streaming

Deepgram Flux Models (`flux-general-en`, `flux-general-multi`, and their
versioned forms) stream over Deepgram's `/v2/listen` WebSocket. Configure them
through the same custom speech-only Provider as Nova:

- **Base URL**: `https://api.deepgram.com`.
- **API key**: the Deepgram key (sent as `Authorization: Token <key>`).
- **Model**: `flux-general-en` or `flux-general-multi` declared with the
  explicit **Speech-to-text** role.

Flux is conversational speech-to-text with built-in turn detection. Flux TTS
voices (`flux-<voice>-<lang>` without `general`) are not speech-to-text Models
and are not supported. Flux is streaming-only in Neha: the Space never sends it
to `/audio/transcriptions`, so it has no HTTP upload fallback and is not a
native Realtime dialog Model. No catalog overlay or fixed pricing ships;
configure the Model's pricing if the Space enforces monthly spending limits.

Hands-free uses Flux's built-in turn detection; Automatic, Semantic and Server
preferences all resolve to server-side turn detection, while an explicit
**Off** keeps the local gate. Hold-to-talk and dictation send `ForceEndTurn`
after audio to commit manually and close with `CloseStream`; Flux has no
`Finalize` or JSON `KeepAlive` control, so an idle Flux connection is kept open
with WebSocket Ping frames. A `ForceEndTurn` that arrives with no active turn
is answered by a `FORCE_END_TURN_NO_ACTIVE_TURN` warning rather than an
`EndOfTurn`; Neha treats that warning as an empty final so a noisy or
very-short push-to-talk utterance is released immediately instead of timing
out. A finalized segment that arrives before a manual turn closes is kept and
joined with the closing transcript, so a long dictation does not lose earlier
words. `EagerEndOfTurn` and `TurnResumed` are only predictions and never end
an utterance; only `EndOfTurn` produces the final transcript, and an empty
`EndOfTurn` releases the utterance as an empty final.
The protocol paths are covered by fake-WebSocket tests; a real Deepgram API
key is required to verify live TLS/authentication, Flux turn detection,
`ForceEndTurn`, and transcripts, and is not verified here.

### Automatic selection

By default the Space chooses a Model for each dictation in this order:

1. a Personal speech-to-text Model of the acting User;
2. a Space speech-to-text Model;
3. a Deployment hosted speech-to-text Model.

Within one scope, preferred OpenAI-compatible speech Models lead: for example
OpenAI `gpt-4o-transcribe`, `gpt-4o-mini-transcribe`, Groq
`whisper-large-v3-turbo` or `whisper-large-v3`, DashScope `qwen3-asr-flash`, and
SiliconFlow `FunAudioLLM/SenseVoiceSmall`. Remaining Models follow in name
order. Disabled Providers and Models, other Users' Personal Models, and
Anthropic Messages Providers are skipped.

### Override on this device

Open **Settings → Models → Voice models**. Choose a Model for dictation and
another for read-aloud, or leave either choice on Auto. Check the Provider
name when several connections offer the same Model. Streaming-only
speech-to-text Models such as Deepgram Nova and Flux carry a **Streaming only**
tag; they serve live dictation and conversations only, so a finished recording
needs a separate HTTP-capable Model. When a native live voice Model is
available, the section also shows the **Live voice** Model the Space selects
automatically; that row is read-only.

The override is stored in this browser or app profile on this device, like the
language, theme, and time zone preferences. It does not change another device's
choice. If a Model is unavailable, check that both the Model and its Provider
are enabled.

The cascade engine uses the same two choices on this device: the speech-to-text
Model chosen for dictation listens, and the synthesis Model chosen for
read-aloud speaks. The native engine uses the Realtime Model shown under
**Live voice** for both directions instead.

The Space validates every override. A dictation request names the Provider and
Model it wants; the Space refuses a Model the acting User cannot use.

When streaming dictation is available, the composer keeps a same-origin
dictation socket open while you speak and shows the provider's partial words
only after local speech is detected, so a silent take never uploads audio. If
that socket is unavailable, the Space refuses it, or a recoverable failure
happens before the final transcript, the original recording falls back to the
existing upload path once; a finished transcript is never uploaded twice.
Deepgram Nova and Flux Models are streaming-only, so they never receive that
upload: a failed live session can only fall back to a separate HTTP-capable
transcription Model in scope, and otherwise reports `stt_failed`. The
realtime speech channel does not carry the context prompt; the fallback upload
and the tidy pass still do.

The Space also sends the speech-to-text Model a short prompt of up to 30 terms
drawn from the last three turns of the Chat being written to, and gives the same
terms to the tidy-up pass. Names, quoted terms, file and project identifiers
you have just been discussing therefore have a better chance of being spelled
correctly. Only recent plain Message text is used; older turns, Cards,
attachments, and Vault contents are left out, and a Chat with no usable recent
text sends no prompt.

### Tidy spoken dictation

**Settings → Preferences** has **Tidy spoken dictation automatically**, on by
default. When it is on, the Space passes the transcript through the existing
lightweight assist call before inserting it:

- filler words and false starts are removed;
- self-corrections are applied;
- clearly intended names of Bots and Boards the acting User can see are
  corrected;
- the reply is capped in length and must be a reasonable rewrite.

Tidying is best effort. An absent assist Model, a timeout, a quota refusal, or
a reply that does not pass validation leaves the raw transcript in place. The
assist call uses the same Model resolution, quota admission, and usage ledger
as Auto review and is billed under the `review` call kind.

When tidying changes the transcript, the composer shows **Polished · Not sent**
and **Restore original** above the pill. Select **Restore original**, or press
`Cmd+Z` on macOS or `Ctrl+Z` on Windows and Linux immediately after
insertion, to replace the tidied text with the raw transcript. The offer lasts
until the draft changes in another way, a new dictation starts, or the message
is sent.

## Read a reply aloud

Bot replies in a Chat or Group thread have a **Read aloud** button beside the
copy action. Selecting it turns the reply into speech:

1. The button shows **Loading audio…** while the Space asks the speech
   synthesis Model for audio.
2. When the first audio arrives, it becomes **Stop reading** and plays
   through the browser's audio engine. The same reply can be stopped at any
   time with **Stop reading**.
3. Selecting **Read aloud** on another reply stops the first reply and plays
   the new one. Only one reply plays at a time.
4. Leaving the Chat, hiding the page, or hiding Neha Desktop to its tray stops
   playback. A calm status line under the reply explains a failure; the
   **Read aloud** button remains available for another attempt.

Inline audio files, read-aloud, a live voice conversation, and dictation share
one audio channel: starting one stops the others, and a dictation in progress
is cancelled if another one starts.

The Space asks the Provider for 24 kHz 16-bit mono PCM and streams the audio
back without storing it as a file. When the browser cannot use an
`AudioWorklet`, the client asks for MP3 instead and plays it through a normal
audio element. The stream is never saved to the Record and no audio file is
attached to the Message.

### Long replies and code

A reply is spoken as written when it is short and has no code block or table.
A reply longer than 600 characters, or one containing a fenced code block or a
Markdown table, is first rewritten into a short spoken script by the existing
lightweight assist call: conclusions and key points stay, while code, tables,
links, and Markdown syntax are left out. If the assist call is unavailable,
times out, or replies with an unusable answer, the Space falls back to a
lightweight Markdown-stripped version of the reply. Only the text sent to the
speech synthesis Model changes; the Message and its Record are untouched.

### Choose a speech synthesis Model

The read-aloud choice under **Settings → Models → Voice models** lists
synthesis Models. OpenAI-compatible Models serve
`POST {base_url}/audio/speech`; Cartesia Models such as the built-in
`sonic-3.6-2026-08-27` serve `POST {base_url}/tts/bytes`. Like speech-to-text,
models use their explicit speech role first (model metadata, listing type,
catalog entry, or the **Speech role** setting) and fall back to the name (`tts`,
`speech`, `cosyvoice`, `kokoro`, `fish-speech`, `speech-02`, `sonic`).
Anthropic Messages Providers never qualify.

Cartesia is offered as a built-in speech-only Provider with its fixed snapshot
Model; connecting it needs an API key and creates no chat default. Read-aloud
and the per-sentence speech path of a live voice conversation use Cartesia's
HTTP bytes endpoint; the Cartesia WebSocket context protocol is not used.
Cartesia usage is billed per spoken character at a conservative built-in rate
(USD 65 per million characters, matching Cartesia's Pro overage list price at
the time of writing) as an estimate of its credits; override the Model price in
**Settings → Models** if your Cartesia plan differs.

Auto chooses in this order:

1. a Personal synthesis Model of the acting User;
2. a Space synthesis Model;
3. a Deployment hosted synthesis Model.

Within one scope, `gpt-4o-mini-tts`, `tts-1`, `tts-1-hd`, `cosyvoice-v2`,
`cosyvoice-v1`, `kokoro`, `fish-speech-1.5`, and `speech-02-hd` lead, in that
order; remaining Models follow in name order. The chosen synthesis override
is also stored on this device only and falls back to Auto when it is no longer
available. The **Preview** button in the same section plays a short sample
through the same player.

### Voice for a Bot

Open a Bot's settings in a Chat and choose **Voice** beside its Model.
The default follows the speech synthesis Model's own default; OpenAI's TTS
family uses `alloy` because that endpoint requires a voice, and Cartesia uses
**Skylar** (`db6b0ed5-d5d3-463d-ae85-518a07d3c2b4`) unless you choose Daniel,
Jacqueline, Gemma, Archie, or **Custom voice…** with a Cartesia voice id. The
list follows the selected synthesis Model's speech API. A saved OpenAI voice
on this device is not sent to Cartesia and is replaced by Skylar; a saved
Cartesia voice is not sent to OpenAI. This choice is stored on this device
only, so another browser or a shared Bot member can choose a different voice.
It does not change the Bot's Record or its Model. Any member who can open the
Bot's settings can choose a voice on their own device.

## Talk to a Bot

Real-time voice conversation is an experimental feature (`voice_realtime`, off
by default). Turn on **Voice conversation** under **Settings →
Experimental features** (or run `neha feature enable
voice_realtime`) first. Once enabled, it is available in one-to-one Chats when
the Space advertises it. It is not offered in Groups or Board Task threads.

On Neha Desktop for macOS and Windows, the Quick Ask companion bar can start and control a hands-free voice conversation without showing the main window: its **Voice** button becomes a compact strip with the Bot, the Space that owns the call, its phase, **Mute**/**Unmute**, and **Hang up**. Keep the main window hidden; the Space keeps audio and power awake while the call is active. The bar returns to its start button when the call ends, and hanging up leaves the task and any waiting card untouched. See [Desktop](desktop.md).

The optional native engine (`voice_live_talker`, also off by default) uses an
OpenAI `gpt-realtime` Model over the OpenAI Realtime WebSocket or a
DashScope Qwen-Omni-Realtime Model (`qwen3.5-omni-flash-realtime` and other
`qwen*omni*realtime` names) over its `/api-ws/v1/realtime` WebSocket, with the
Space relaying audio and tools. Qwen sessions use raw 16 kHz input and the
Model's default voice `Tina`; the OpenAI voice preference is never sent to
Qwen. Turn on **Faster voice mode** under the same Experimental features list
(it requires **Voice conversation**) to allow it. The Space picks the native
engine only when both features are on, a
usable Realtime Model and its key and pricing exist, and the deployment allows
a WebSocket to that Provider; otherwise, or if the Provider fails during setup,
the conversation continues on the cascade engine without asking you to start
again. The Model's endpoint is its Provider's base URL with the Qwen workspace
path `/api-ws/v1/realtime?model=...` (for example
`wss://{workspace}.{region}.maas.aliyuncs.com/api-ws/v1/realtime?model=...`
for workspace-scoped Alibaba Model Studio endpoints). Turning **Faster voice mode** off during a call keeps the
call and switches to cascade; turning **Voice conversation** off
still ends the call. The native engine is Hands-free only. During a native call
you can ask about the Bot's current Screen, take control of it, give control
back, or stop the current work by voice. The Quick Ask companion bar can mute
or hang up the call while it is live, and the tray menu can hang it up. Screen
questions require the Bot owner's account, an online Computer with a Screen,
and either an open Watch for that Bot or an active Run;
the Screens are not captured in cold start. A screen capture is sent to the
Realtime Model for that one answer and is not written to the Chat or Blob
store. Local consent and Ask rules are respected, and a pending approval,
credential request, Control request, or Question blocks Screen inspection.
Taking control pauses the Bot's Screen actions without hanging up or muting the
voice call: the Dock says you are controlling the Screen and offers **I'm done**
(or say "I'm done"/"resume the screen"). Approval and credential cards still
have to be answered on their cards. Saying "stop this" stops the Bot's current
main work in the Chat, not quiet background work or Subagents. It records ordinary small talk as
your Message plus the Bot's completed reply, and delegates work to the Bot's
normal Run through the `delegate_to_bot` tool; a reply that you interrupt is not
written with words you did not hear, so a completely interrupted small-talk
turn records only your Message. Approvals, credential requests, and Control
requests are still answered only on their card. The Dock shows a quiet **Live
voice** label while the native engine is active. Native usage is recorded as
speech usage with the Bot attribution and is priced from the Realtime Model's
audio/text and image rates when it has them; this release does not yet
distinguish native live usage from read-aloud in the usage report. A Realtime
Model without an image rate can still run a voice conversation, but it is not
offered Screen inspection. Screen inspection and image input are OpenAI-only;
a Qwen-Omni session offers only `delegate_to_bot` and `pause_or_stop_work`,
never sends an image, and has no `conversation.item.truncate`: when the listener
interrupts, the Talker still cancels the response and marks the unplayed text
truncated, so words the listener did not hear are not recorded. The Qwen
protocol paths are covered by fake-WebSocket tests; a real Qwen API key and
workspace-scoped endpoint are required for live handshake, VAD, tool, usage,
and barge-in acceptance and are not verified here.

1. Open a Chat, leave the composer empty, and select the dark **Talk** button at
   the right of the composer (accessible name **Talk · Start a voice
   conversation, sends when you finish speaking**). The composer is replaced by
   the Voice Dock while the conversation is open. The Model picker, **Dictate**,
   attachments, and the send control return when you switch back to typing.
2. Wait for the Dock to name the Bot as listening, for example
   **Scout is listening**. Speak in **Hands-free** mode, or switch the mode
   control to **Hold to talk** and press and hold its own **Hold to talk**
   control while you speak. In **Hold to talk** mode the mode control keeps the
   **Hands-free** label to switch back, so the hold control is the only
   **Hold to talk** button.
3. While you speak, a quiet single-line preview of the unfinished transcript
   appears above the Dock and clears when the utterance is sent. The
   transcript is sent as your Message. The Bot's reply is synthesized while it
   arrives and appears in the Chat as an ordinary Message; it is spoken
   sentence by sentence. Its messages, approvals, Questions, and Runs are the
   same records you see when typing.
4. Select **Hang up** or **Switch to keyboard** to end voice and return to
   typing. Neither stops work or answers a pending card. To stop the task,
   select **Stop** in the Dock while the Bot is thinking or working, or
   **Stop** above the composer. Switching Chat or Bot or leaving the view also
   releases the microphone and stops playback. Hiding the tab or window does
   not end an active voice conversation: the call keeps listening and speaking
   in the background while its connection is alive, and **Hang up** is the way
   to end it. Read-aloud and dictation still stop when the page is hidden.

The Dock shows **Connecting…**, **Scout is listening**, **Scout is thinking**,
**Scout is speaking**, **Scout is working in the background**, **Ready to talk**
while **Hold to talk** waits, **Muted**, or **Voice conversation ended**. In
**Hands-free** listening it adds **Sent when you finish speaking**. While the
Bot thinks, speaks, or works, it adds **Speak to add to or redirect this task;
use Stop to end it.** While the Bot is thinking or working, the Dock also
offers **Stop** to stop the current work.
**Muted** adds **You can still hear replies**. A long tool that runs for more
than a moment is announced as **Scout is working in the background**, and the
Bot says a short spoken note that it is still working. During speech, starting
to talk (or pressing the hold-to-talk control) stops the Bot's speech; the
active task keeps running, and what you say next is added to it as a steering
follow-up. If you say nothing, the Dock returns to listening while the task
keeps running; later replies from that task are still read aloud. To stop the
work itself, use **Stop** in the Dock or above the composer; hanging up only
releases the conversation. A long-running tool also gets one short spoken note
per user message that the Bot is still on it.

While the live conversation owns the composer, the single Chat's jobline keeps
**Stop** and turns active work into a short **View process** entry for the Run
details instead of repeating the Dock's thinking or waiting words. Composer
notices about queued or waiting messages stay hidden until you hang up or
switch back to the keyboard.

The Dock stays on **Scout is speaking** until the browser has finished playing the
reply, even when the Space has already sent every sentence. After you finish an
utterance, the next one can begin once its transcript has arrived (or the
attempt failed or timed out), so speaking again quickly does not lose the
words still being transcribed. An utterance that produces no words simply
returns the Dock to listening. Only the Chat's spoken reply is read aloud;
quiet background checks and Subagent work stay silent.
When more than one main-lane reply runs at once, they are read one after
another; a reply that finishes while another Run waits on screen is still
read.

When a Run waits for an Approval, a credential, or a Control request, the Dock shows
**Voice input paused** with a short hint naming the card (**Approve or decline
on the card**, **Fill in the credential on the card**, or **Take control on the
card**) and keeps only **Switch to keyboard** and **Hang up**. When the wait
appears, the Bot also speaks one short sentence naming what it needs and the
card's summary. It never
reviews or resolves that card for you; answer it with the button or form on the
card. **View card** brings off-screen actions into view and focuses the card
itself. If several cards of that kind are waiting, use the Chat's waiting
control to review them instead. Approval and credential decisions are never
accepted by voice.

A Question is different. When it is the Chat's only pending wait, its options
can be answered aloud, and the Dock shows **Your turn** with **Answer aloud, or
choose on the card** (or **Unmute to answer aloud, or choose on the card**
while muted). When another wait is also waiting, the Dock says **Only a sole
question can be answered aloud. Use the card.** and disables hold-to-talk;
answer on the card instead. While an Approval, credential, or Control request is
waiting, interrupting only stops the Bot's speech, not the waiting Run.
Opening or reconnecting the conversation while a card is already waiting shows
that wait immediately and still sends no new spoken Message until the screen
answers it.

**Hands-free and upstream voice activity.** When the speech-to-text Model supports
provider-side turn detection (OpenAI Realtime transcription, DashScope Qwen3-ASR
Realtime, Deepgram Nova, Deepgram Flux), Hands-free streams continuously and
the Provider decides when an utterance starts and ends, so a short pause does
not cut a sentence off. Deepgram Nova uses its server VAD and endpointing
events; Deepgram Flux uses its built-in turn detection and treats only
`EndOfTurn` as final (eager predictions never end a turn). Neither has a
semantic VAD mode, so Automatic and Semantic both resolve to server VAD. The
Space keeps one realtime transcription session open and starts a new utterance
when the Provider hears speech. Speech it hears while the Bot is answering stops
the Bot's speech; the task keeps running and what you say next steers it. On a
browser without echo cancellation, Hands-free pauses sending audio while the Bot
speaks, so use **Hold to talk** there. Push-to-talk, HTTP-only speech-to-text
Models, and a failed realtime session keep the local gate and the existing
start/finish frames; a failed realtime session falls back without ending the
conversation.

**Streaming speech synthesis.** For a CosyVoice Model, the Space opens one synthesis
session when a spoken reply starts and keeps it for that reply: later sentences
arrive on the same connection, and a step pause (for example while a tool runs)
finishes the current synthesis task while keeping the connection for the next
sentence. The first sentence can be split earlier, at a comma or other
punctuation after a few characters; later sentences are merged more generously,
so the reply starts sooner while subsequent sentences arrive together. If the
synthesis session fails before producing audio for the current sentence, that
sentence and the rest of the reply use the speech endpoint once; a failure after
audio began ends that sentence without retrying it. Barge-in closes the
synthesis session. Each accepted sentence still writes its own `speech` ledger
row.

When an HTTP speech synthesis request for PCM is refused with a client error
(4xx other than authorization or rate limiting), the Space retries that sentence
once as MP3 if the browser can decode it. A current browser decodes each MP3
sentence in order before queueing it, and the same reply reuses the MP3 format
for later HTTP sentences without another failed PCM attempt; an older browser
that has not reported MP3 support never receives MP3. CosyVoice replies are
always PCM; an MP3 fallback sentence inside a CosyVoice reply is decoded in
order like an HTTP reply's.

If a long reply produces more than about 1 MiB of audio that has not started
playing yet, the Space keeps the prefix that is already in order, skips the tail
sentences, and speaks one short localized notice (**The details are in the
chat.**) after the prefix instead of silently
dropping part of the reply. The Chat message still holds the full text.

When more than one microphone is available and the browser has granted
microphone access, the Dock adds a **Microphone** menu and **Settings → Models
→ Voice models** adds a **Microphone** block. The chosen input is remembered on
this device for both voice conversations and dictation; choosing another input
during a call switches capture without ending the conversation. The default
follows the system input.

In Neha Desktop, a live voice call is reflected in the menu-bar/tray menu: the
tray names the Bot when it knows it and adds **Hang up voice** (or the localized
equivalent) to the menu. Hanging up from the tray uses the same companion
command as **Switch to keyboard** and **Hang up** in the Dock: it ends the call
without stopping the Bot's work or answering a pending card. With no call
active, the tray menu is unchanged. While a call is live, the Quick Ask
companion bar shows the Bot, the Space that owns the call, the call phase,
**Mute**/**Unmute**, and **Hang up**; it reads the same live voice snapshot as
the tray and keeps its existing start-voice and dictation availability when no
call is active. The call stays visible and controllable from the bar and the
tray after you switch to another Space, and starting a call in another Space
first ends the one already running, so at most one call is live at a time.

In the Neha Android app, a live voice call starts a microphone foreground service
with an ongoing call notification and a **Hang up** action on it. The
service keeps the WebView's capture and connection running when the app is
backgrounded or the screen is locked, and the notification action hangs up
silently, without opening the app, through the same close path as the in-app
Hang up. The WebView is given only a write-only, origin-limited voice signal
channel; it receives no native file, system, or token capability. If Android
refuses the foreground service (for example, a background-start restriction or
a denied microphone permission), the call stays in the foreground and
background continuation is not guaranteed. Android 13+ also requires
notification permission for the call notification and its Hang up action to be
visible, and starting a call does not ask for it; without the permission the
service still keeps the call alive and the in-app Hang up still ends it. Allow
it in Android's app settings, or turn on notifications for a Space.

**Echo and microphones.** Hands-free conversation asks the browser for echo
cancellation and gates capture locally; on browsers that cannot provide a
loopback echo reference the Dock still works, but echo from the Bot's own
speech can come back through the microphone. On those browsers the Dock adds
**No echo cancellation in this browser. Use headphones, or switch to Hold to
talk.**, and the Space drops a finished transcript that only repeats a
sentence the Bot just spoke: no Message is written and no Run starts.
Hands-free capture does not open while the reply is still playing in the
browser. Headphones are the reliable choice on those browsers, and **Hold to
talk** always works. A very quiet room or a low microphone level is treated as
silence and not sent. The microphone permission prompt appears when you open
the conversation, not at startup. The Dock offers **Mute microphone** (shown
with the microphone-off glyph; it mutes capture, not playback), **Switch to
keyboard**, a control that switches between **Hands-free** and **Hold to
talk**, and **Hang up**. When the conversation ends in failure, the Dock keeps
**Switch to keyboard** and **Hang up**, offers **Try again** for connection or
microphone failures, and **Open model settings** when a speech Model is
missing.

Your choice of **Default voice conversation mode** is stored on this device
under **Voice** in **Settings → Preferences**. It does not change the Bot or
the Space.

**Limits.** Voice conversation needs a same-origin WebSocket, a speech-to-text
Model, and a speech synthesis Model. Without a speech-to-text Model the Dock
opens and explains what to add without asking for the microphone. Without a
speech synthesis Model the Dock also explains what to add and closes before
listening, so the microphone never opens and no reply can be spoken. Real-time
transcription and speech endpoints follow the Provider's current
Realtime/CosyVoice protocol and may need updating when a Provider changes it.
Deepgram Nova and Flux are streaming speech-to-text Models only; they are not
native Realtime dialog Models, and a live-only transcription Model needs a
separate HTTP-capable transcription Model if a recording upload fallback is
required. Flux TTS voices are not supported.
A CosyVoice v3.5 Model has no system voice, so choose a **Voice** for the Bot
in its settings (or pass an explicit `voice` when opening the conversation
through the API) before a conversation can use it; v1, v2, and v3
system-voice Models work with their default voice. The conversation uses the
speech-to-text and synthesis choices saved on this device and the Bot's
**Voice**; the `/api/voice/session` query also accepts `stt_provider`,
`stt_model`, `tts_provider`, `tts_model`, `voice`, `language`, `locale`
(the short spoken working and card notes use the `locale` language), and `vad`
(`semantic_vad`, `server_vad`, or `off`; the API can pin server VAD when a
realtime Model rejects the default semantic VAD).
Live conversation is not part of spaces that do not advertise the capability.

## What is stored, and what is billed

- The Space does not keep the audio, the raw transcript, or a voice message.
  Only the text you edit and send becomes part of the Chat or Task Thread.
- Read-aloud sends the reply text, or its spoken summary, to the synthesis
  Provider and streams the returned audio to the browser. The generated audio
  is not stored as a File, Page, or Message. The Space logs the Model, character
  count, audio format, and optional Bot/Message identifiers, never the reply
  text or audio bytes.
- A voice conversation also stores no audio. The transcript becomes an ordinary
  User Message, and the Bot's reply is an ordinary Bot Message; the Space keeps
  those Messages like any others.
- The Space does not log audio bytes or transcript text.
- One recording may be at most 25 MiB. Accepted media types are `audio/webm`,
  `audio/mp4` (including `audio/m4a` and `audio/x-m4a`), `audio/ogg`,
  `audio/wav`, `audio/mpeg`, and `audio/aac`.
- One Account may have one transcription request in flight at a time. A second
  concurrent request is refused with HTTP 429.
- One Account may have only one speech synthesis request preparing at a time,
  independently of dictation. A second request while the first still waits for
  its Provider's answer is refused with HTTP 429; once audio is streaming, the
  lock is released and another reply can start.
- Each successful transcription writes one usage ledger row with call kind `transcribe`,
  attributed to the acting User. Token-based Providers record the tokens and
  the configured token rates. When a Provider reports audio duration in its
  `usage`, cost comes from the Model's audio-minute rate
  (`audio_input_per_minute`, when configured). A Provider that reports no
  duration is billed from the browser-measured duration, clamped to one hour.
  The in-flight quota reservation uses a conservative one-hour audio upper
  bound regardless of the browser's hint. An unpriced Model still records the
  call with zero cost.
- Each accepted synthesis writes one usage ledger row with call kind `speech`,
  attributed to the acting User and, when the request names the Bot whose reply
  is being read, to that Bot. Cost comes from the speech synthesis Model's
  character rate (`tts_per_million_chars`, in micro-USD per million input
  characters) charged on the spoken text; the built-in OpenAI entries use
  $15 per million characters for `tts-1`, $30 for `tts-1-hd`, and an effective
  $16 per million characters for `gpt-4o-mini-tts`. A summary assist call is
  billed separately under the `review` call kind. A synthesis is billed when
  the Provider accepts the text, before the audio streams; disconnecting stops
  playback but keeps that ledger row.
- A voice conversation writes the same `transcribe` and `speech` usage rows as
  dictation and read-aloud. Each turn's speech-to-text call is recorded when
  the utterance ends; a continuous hands-free transcription stream holds one
  quota reservation for a lookahead of streamed audio, renews it about every
  minute while audio is sent, and records any streamed audio no finished
  utterance row covered when the stream closes or fails. Each sentence the
  synthesis Provider accepts is recorded as its own `speech` row, attributed
  to the acting User and the Bot. No extra record is written for the
  conversation itself.
- Provider admission follows the usual rules: a Personal Model is not metered
  against Space limits; a Space Model passes Space monthly limits and is
  refused when the acting User's limit is exhausted or the Model is unpriced
  under a finite limit; a Deployment Model passes Account Credit checks.
- Quota refusals appear as a calm failure row. No ledger row is written when
  admission refuses a transcription, or when the synthesis Provider rejects the
  request.

## Troubleshooting

| What you see | What it means | What to do |
| --- | --- | --- |
| "No speech-to-text Model is connected yet. Add one in Settings → Models." | No usable speech-to-text Model is in scope. | Connect an OpenAI-compatible Provider with a `whisper` or `transcribe` Model, or declare that Model on a custom Provider. |
| "The microphone is blocked." | The browser, Desktop, or operating system refused microphone access. | Allow microphone access for the Neha origin, or in the system privacy settings for Neha Desktop. |
| "No speech was picked up." | The recording stayed below the silence floor or was too short. | Move closer to the microphone and dictate again. |
| "Transcription did not go through. Your recording is kept, so Retry sends it again." | The speech-to-text Provider failed or could not be reached. | Fix or restore the Provider, then select **Retry**; no re-recording is needed. |
| "The transcription was not accepted. Your recording is kept, so Retry sends it again." | The Provider refused the request, for example because its key is missing or the Model is unavailable. | Update the Provider in **Settings → Models**, then select **Retry**. |
| "The speech-to-text service is busy. Your recording is kept, so try again shortly." | The Provider rate-limited the request. | Wait a moment, then select **Retry**. |
| "No words were recognized. Your recording is kept, so you can Retry or record again." | The Provider returned an empty transcript. | Select **Retry** with the same recording or cancel and record again. |
| "No speech synthesis Model is connected yet. Add one in Settings → Models." | No usable synthesis Model is in scope. | Connect an OpenAI-compatible Provider with a `tts` or `speech` Model, or declare that Model on a custom Provider. |
| "The speech service did not respond. Try again." | The synthesis Provider failed or could not be reached. | Check the Provider in **Settings → Models**, then select **Read aloud** again. |
| "The speech service is busy. Try again shortly." | The synthesis Provider or Space rate-limited the request. | Wait a moment, then select **Read aloud** again. |
| "Could not read this aloud. Try again." | The Provider refused the request, or the response could not be played. | Check the synthesis Model, then select **Read aloud** again. |
| "This browser cannot play streamed speech." | The browser could not play either the PCM stream or the MP3 fallback. | Update the browser or use Neha Desktop. |
| "No speech-to-text Model is connected yet. Add one in Settings → Models." (in the Voice Dock) | A voice conversation needs a speech-to-text Model before it can open the microphone. | Connect an OpenAI-compatible Provider with a `whisper` or `transcribe` Model, or declare one on a custom Provider. |
| "No speech Model is connected yet. Add one in Settings → Models." (in the Voice Dock) | The conversation needs a speech synthesis Model; it does not open without one. | Connect a synthesis Model in **Settings → Models**, then open the conversation again. |
| "The voice conversation could not continue. Try again in a moment." | The voice connection ended or the Space could not keep the session. | Open the conversation again; check the Provider and the Space connection. |
| "The voice service is busy. Try again shortly." | The voice connection or its speech service is rate-limited. | Wait a moment, then open the conversation again. |
| "The microphone is blocked. Allow microphone access in the browser or system settings." | The browser or system refused microphone access when the Dock asked. | Allow microphone access for the Neha origin, then open the conversation again. |
| "This browser or page cannot run a voice conversation." | This browser lacks the audio or WebSocket support the Dock needs. | Use a current browser or Neha Desktop. |
