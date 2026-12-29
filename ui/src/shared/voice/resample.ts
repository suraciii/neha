// The linear PCM resampler lives with the dictation capture segment so both
// dictation and voice playback share one implementation without making the
// lightweight companion bar reach the voice-session segment.
export { resampleLinear } from "@/shared/dictation/resample";
