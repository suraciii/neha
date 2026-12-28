// The shared dictation segment's public API: browser-local microphone capture,
// caret insertion, and the device-level voice preferences that dictation and
// read-aloud share. Nothing here reaches the Space over HTTP or WebSocket.
export * from "./format";
export * from "./insert";
export * from "./preferences";
export * from "./recorder";
