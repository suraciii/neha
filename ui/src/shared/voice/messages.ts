import type { MessageKey } from "@/shared/i18n";
import type { DictationFailure } from "./dictation";

// The calm copy each dictation failure names, shared by the Chat and Board
// composers so both explain the same state the same way.

// A retained take waiting beside its Retry button.
export function dictationFailureMessageKey(failure: DictationFailure): MessageKey {
  switch (failure.kind) {
    case "network":
      return "chatActions.dictation.failed.network";
    case "rate-limited":
      return "chatActions.dictation.failed.rateLimited";
    case "upstream":
      return "chatActions.dictation.failed.upstream";
    case "rejected":
      return failure.retryable
        ? "chatActions.dictation.failed.rejected"
        : "chatActions.dictation.failed.rejectedFinal";
    case "empty":
      return "chatActions.dictation.failed.empty";
    case "recording":
      return "chatActions.dictation.failed.recording";
    default:
      return "chatActions.dictation.failed.upstream";
  }
}

// A pre-recording refusal or empty state shown as a quiet status notice.
export function dictationNoticeMessageKey(failure: DictationFailure): MessageKey {
  switch (failure.kind) {
    case "no-model":
      return "chatActions.dictation.noModel";
    case "silent":
      return "chatActions.dictation.silent";
    case "unsupported":
      return "chatActions.dictation.unsupported";
    case "permission":
      return "chatActions.dictation.permission";
    case "recording":
      return "chatActions.dictation.recordingFailed";
    case "empty":
      return "chatActions.dictation.failed.empty";
    default:
      return "chatActions.dictation.checkFailed";
  }
}
