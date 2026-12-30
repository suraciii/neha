# Feature toggles and experimental features

Neha uses feature toggles for three purposes: hiding unfinished capabilities (`wip`), letting an Operator enable or disable operational surfaces (`ops`), and letting a User or Space opt in to experimental features (`labs`).

## Deployment configuration

An Operator configures deployment defaults in `config.toml` (`<root>/config.toml`, `<root>/host/config.toml`, or `<space_home>/config.toml`) under `[features]` or with environment variables.

```toml
[features]
channel_weixin = false
channel_telegram = false
```

Environment variables override `config.toml` for the same flag key:

```bash
NEHA_FEATURE_CHANNEL_WEIXIN=false
NEHA_FEATURE_CHANNEL_TELEGRAM=false
NEHA_FEATURE_VOICE_REALTIME=force_off
```

- `true` or `false` sets the deployment default (`1`/`0`/`yes`/`no`/`on`/`off` are also accepted).
- `force_off` locks a flag off at the Deployment boundary; no User or Space override can turn it back on.
- Unknown flag keys warn and are ignored when `NEHA_ENV=production` (the default), and fail startup when `NEHA_ENV=development`.

## Experimental features in Settings

Neha ships the following personal experimental features (off by default):

- `voice_realtime` — 1:1 real-time voice conversations in Chat (voice dictation and read-aloud stay always available).
- `voice_live_talker` — native full-duplex Talker engine for a real-time voice conversation when an OpenAI Realtime or DashScope Qwen-Omni-Realtime Model is available; otherwise the conversation uses the existing cascade engine.
- `local_app_control` — native desktop app inspection and control tools (`app_windows`, `app_observe`, `app_act`) on your paired Local Computer.
- `interactive_widgets` — inline interactive HTML, SVG, and chart views inside Chat (previously created views stay readable when turned off).

Neha ships the following Space experimental features (off by default):

- `bot_temp_chat_link` — 24-hour revocable text-only Temporary chat links for Bots on Hosted Deployments with a configured public origin.
- `webhook_triggers` — Webhook triggers for Automations: authenticated requests from external apps and scripts start a saved Automation. A Space Owner or Admin enables it for the Space in **Settings → Preferences → Experimental features**.

When a build ships user-facing experimental features, **Settings → Preferences** groups them by who they affect:

- **Personal experimental features** appear under **Experimental features** in **Settings → Preferences** when any are available. Each User toggles them for their own account.
- On a multi-member or Hosted Space, **Space experimental features** follow the personal group at the bottom of the same page. The Space Owner and Admins can toggle them for every Member in the Space; other Members see the current state read-only.
- In a single-person Local Space, both scopes fold into one **Experimental features** group in **Settings → Preferences**.
- When no experimental features are registered, the experimental-feature groups stay hidden.
- When an Operator locks a feature off with `force_off`, the toggle is disabled and states why.

## CLI management

Inspect active flags and manage experimental features from the CLI:

```bash
neha feature list
neha feature list --all --json
neha feature enable <key>
neha feature disable <key>
neha feature reset <key>
neha feature enable <key> --space
neha feature disable <key> --space
neha feature reset <key> --space
```

- `neha feature list` shows experimental (`labs`) flags; add `--all` to also show operational (`ops`) flags and enabled unfinished (`wip`) flags.
- `enable`, `disable`, and `reset` write persistent overrides for `labs` flags. Add `--space` for Space-scoped flags (Space Owner or Admin required).
- `reset` clears a saved override and returns the flag to its deployment default.
