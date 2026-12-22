# neha-p2p-ffi

UniFFI 0.33 bindings for Neha's self-hosted P2P transport. The Android shell
calls the synchronous functions in this crate to pair a device with a Space and
serve that Space through a loopback HTTP bridge. The transport is provided by
[`neha-p2p`](../neha-p2p): relay protocol v3 and X25519MLKEM768 are required,
and no public n0 relay or n0 DNS/address-lookup service is used.

## Kotlin API

The generated Kotlin package is `ai.neha.android.p2p`. The Android app commits a
copy at
`apps/android/android/app/src/main/java/ai/neha/android/p2p/neha_p2p_ffi.kt`;
the generated reference copy remains under `android/kotlin/` in this crate.

The Java shell should call the stable JVM facade
`ai.neha.android.p2p.DirectNative` rather than depend on generated names:

| JVM static method | Generated Kotlin function | Purpose |
| --- | --- | --- |
| `pair(String, String, String, String)` | `pairConnectCode` | Pair with a Space and return JSON; `relayToken` is nullable in Kotlin |
| `start(String, String)` | `startBridge` | Start one bridge and return JSON |
| `stop()` | `stopBridge` | Stop the process-wide bridge |
| `applyGrant(String, String)` | `applyRelayGrant` | Hand a renewed relay grant to the running bridge |
| `status()` | `bridgeStatus` | Return bridge status JSON |
| `forget(String)` | `forgetPeer` | Stop a matching bridge and delete its identity file |

These methods block. Call them from a background thread or executor; pairing
has a 30-second budget. Generated failures are `FfiException` subclasses.

On Android, call `ai.neha.android.p2p.P2pContext.initialize(context)` once with
the application context **before any `DirectNative` call**. The shell may call
it repeatedly; initialization is idempotent. This is required because iroh's
`netdev` and `n0-dns-resolver` dependencies use `ndk-context`, which otherwise
aborts with `android context was not initialized` on the first networking call.

## JSON contract

Targets and results are JSON text; the other arguments are plain strings.
Unknown object fields are ignored for forward compatibility.

### `pair(code, deviceName, identityPath, relayToken)`

- `code`: a bare `neha-connect/1:` client code or a mixed QR URL whose `#p2p=`
  fragment contains one. Remote Local Computer codes are rejected.
- `deviceName`: trimmed to 1–256 Unicode characters.
- `identityPath`: an absolute or relative file path in the app-private storage
  area. The file is created on first use.
- `relayToken`: optional static relay credential. A bootstrap ticket carried by
  the connect code takes precedence. Empty or whitespace-only means absent.

Success:

```json
{
  "token": "host-session-token",
  "account": {"id": "account-id", "display_name": "Owner"},
  "direct": {
    "endpoint_id": "base64url-space-key",
    "hints": ["192.168.1.20:4000"],
    "relay_url": "https://relay.example.com",
    "ca_sha256": "64-lowercase-or-uppercase-hex-digits",
    "qad_port": 443,
    "relay_token": "neha-grant/1:...",
    "cookie_name": "neha_session",
    "space_id": "space-id",
    "space_address": "space-address",
    "space_name": "Space"
  },
  "computer": null
}
```

`direct` is validated and passed through verbatim. `endpoint_id` is required;
every other field is optional. Hints must be numeric `ip:port` addresses.
`relay_url` must be an HTTPS origin, and `ca_sha256`, `qad_port`, and
`relay_token` are accepted only with a relay URL. The shell owns persistence of
`direct`, `token`, and the account metadata.

### `start(targetJson, identityPath)`

`targetJson` is the saved `direct` object. Starting a bridge replaces any
existing process-wide bridge. Success:

```json
{
  "url": "http://neha-peer-<slug16>.localhost:<port>",
  "gate_cookie": "_neha_bridge_gate=<secret>; Path=/; HttpOnly; SameSite=Strict",
  "peer_origin": "https://<slug16>.p2p.neha.invalid"
}
```

The shell sets `gate_cookie` on the exact bridge origin with `CookieManager`
before loading `url`. Requests without the gate cookie receive HTTP 403 before
any tunnel opens. The gate value changes on every start.

### `applyGrant(targetJson, relayToken)`

A Space behind a signed-ticket relay hands a paired device a `neha-grant/1:`
grant that lasts 30 days. Inside its last ten days the shell asks the Space
for a new one through the running bridge (`POST /api/host/direct/renew-grant`
with the gate cookie and the paired session; the answer is
`{"relay_token":"neha-grant/1:...","expires_at":<unix_secs>}`, or `204` when
the relay does not use signed tickets), saves it into its record, and hands
it here. `targetJson` is the saved `direct` object and `relayToken` the
renewed grant it carries; the two must agree, so the record the shell saved
and the grant the bridge dials with are one fact. The endpoint keeps its
connections and addresses; its next relay (re)connection presents the new
token, so the bridge survives the old grant's expiry without a restart.
Success:

```json
{"updated": true}
```

`{"updated":false,"reason":"no_bridge"}` means no bridge runs, and
`"another_space"` that the running bridge serves another Space; the saved
record is still updated for the next start. Only a token that parses as a
grant is accepted, and only when it is the grant the target carries
(`InvalidArgument` otherwise); a target without a relay is refused
(`InvalidTarget`).

### `stop()`, `status()`, and `forget(identityPath)`

`stop` is idempotent. Status is `{"running":false}` or
`{"running":true,"url":"...","peer_origin":"..."}`.

`forget` stops the running bridge only when it uses the supplied identity path,
then removes that identity file if present. It returns status plus
`identity_path` and `identity_deleted`; an absent file is not an error. The
saved direct target and session token remain under shell control.

## Security and ownership

- The identity key file is created with mode `0600` on Android/Unix and never
  leaves the device. Use app-private storage.
- This library writes only the identity file. It never writes the Host session
  token, relay token, pairing response, or bridge gate cookie to disk.
- Errors and `DirectTarget` debug output redact relay tokens and CA pins.
  Pairing refusal messages are bounded and passed through for display.
- The local gate cookie is a fresh capability for each bridge start. The shell
  must treat it as a secret and must not log or persist it.
- Relay credentials are optional for pure-LAN Spaces. A relay peer grant issued
  by the Space expires after 30 days; the shell renews it through the Space
  before then and applies the renewed one with `applyGrant`. Without a renewal
  the user must pair again after expiry.

## Build and regenerate bindings

Prerequisites: Rust stable with `aarch64-linux-android` and
`x86_64-linux-android`, `cargo-ndk` 4.x, Android SDK/NDK, JDK 21 or newer, Node
24+, and pnpm. The project's Gradle wrapper is 9.8.2 with AGP 9.4.1; AGP's
built-in Kotlin support compiles the generated source, so no separate
`org.jetbrains.kotlin.android` plugin is applied.

From the repository root:

```sh
export ANDROID_HOME=/path/to/android-sdk
export ANDROID_NDK_HOME=/path/to/android-sdk/ndk/28.2.13676358
export CARGO_TARGET_DIR=/path/outside/the/repository/target-m3-ffi
rustup target add --toolchain stable-x86_64-unknown-linux-gnu \
  aarch64-linux-android x86_64-linux-android
cargo install cargo-ndk --locked

just android-ffi
just android-check
just android-apk
```

`just android-ffi` builds the size-optimized `android-ffi` profile, copies
`libneha_p2p_ffi.so` into
`apps/android/android/app/src/main/jniLibs/{arm64-v8a,x86_64}/`, and fails if
the arm64 library exceeds 10 MB (10,000,000 bytes). `jniLibs` is gitignored;
`just android-apk` depends on this recipe. `just android-check` intentionally
does not need Rust, the NDK, or the native libraries, so CI can run the JVM
tests alone.

To regenerate Kotlin after changing the Rust API, use the bindgen binary built
from the same UniFFI version as the library:

```sh
cargo build --locked -p neha-p2p-ffi --features bindgen
cargo run --locked -p neha-p2p-ffi --features bindgen --bin uniffi-bindgen -- \
  generate \
  "$CARGO_TARGET_DIR/debug/libneha_p2p_ffi.so" \
  --language kotlin \
  --no-format \
  --out-dir crates/neha-p2p-ffi/android/kotlin
cp crates/neha-p2p-ffi/android/kotlin/ai/neha/android/p2p/neha_p2p_ffi.kt \
  apps/android/android/app/src/main/java/ai/neha/android/p2p/neha_p2p_ffi.kt
```

## Known limitations

- All calls are synchronous and blocking; never invoke them on the Android main
  thread.
- There is one bridge per process. Starting another bridge replaces the current
  one, and lifecycle/background policy belongs to the shell.
- The library does not persist direct targets, reconnect automatically, or run
  a background service. The shell owns saved Spaces and process lifecycle.
- A 30-day relay grant is renewed by the shell, which asks the Space through
  the running bridge and applies the answer with `applyGrant`; this library
  never carries the paired session and so never asks the Space itself.
- The Android shell currently passes no static relay token. A static-`token`
  relay is therefore not supported on Android in this milestone.
- The local bridge serves one ordinary HTTP/1.1 request per local connection
  (`connection: close`) so every request is gated and rewritten; only a real
  WebSocket upgrade that receives `101 Switching Protocols` becomes a raw
  tunnel. Browsers that reuse a connection simply open a new one.
- Only `arm64-v8a` and `x86_64` native libraries are built and packaged.
- The size-optimized profile uses `panic = "abort"`: expected failures cross
  UniFFI as errors, but an unexpected Rust panic terminates the process.
- Android requires `P2pContext.initialize(context)` before networking. The JNI
  initializer is the crate's only locally allowed unsafe code: it obtains the
  live JavaVM, creates one process-lifetime JNI global reference, and calls
  `ndk_context::initialize_android_context` exactly once under a `OnceLock`.
