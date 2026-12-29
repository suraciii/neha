// The shared voice segment's public API: the HTTP-backed dictation controller,
// read-aloud synthesis and playback, live voice conversations with their
// loopback AEC, the shared resampler, and the page-wide audio channel registry.
export * from "./coordinator";
export * from "./dictation";
export * from "./loopbackAec";
export * from "./messages";
export * from "./microphones";
export * from "./pcmPlayer";
export * from "./resample";
export * from "./speech";
export * from "./streamingDictation";
export * from "./voiceConfig";
export * from "./voiceSession";
