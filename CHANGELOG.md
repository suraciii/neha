# Changelog

All notable user-facing changes, upgrade notes, and breaking changes are documented in this file and on the [GitHub Releases](https://github.com/suraciii/neha/releases) page.

Neha uses calendar versioning (`YYYY.M.N` for Stable releases and `YYYY.M.N-beta.K` for Beta previews). Always back up your Space before upgrading; see [Upgrade a Space](docs/upgrading.md).

## Unreleased

### Added

- Offline Bot template sharing and import (`.neha-bot`) with credential scanning and preview before import.
- Encrypted Direct Access for Android and Desktop clients, including optional self-hosted P2P relay support.
- Telegram chat channel support alongside WeChat (ClawBot), with inline approval buttons and one-to-one Chat isolation.
- UnifiedPush native push notifications for the Android app.
- Optional experimental features in Settings (`voice_realtime` for 1:1 real-time voice conversations and `local_app_control` for native desktop app inspection and control).
- Apple Silicon (`arm64`) macOS desktop release package (`Neha-<version>-mac-arm64.dmg`) and signed release manifests (`manifest.json` + `manifest.json.sig`) supporting `neha downloads sync` and verified Local Computer updates.

### Changed

- Streamlined user-facing product documentation to focus on published releases, remove transient development notes, and add automated documentation hygiene checks.
