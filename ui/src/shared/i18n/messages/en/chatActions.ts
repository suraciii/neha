// English copy for the Computer Grant surfaces and the Composer's dictation.
const chatActions = {
  // A Computer action outside the Bot's Home Computer names its machine before
  // the tool it used.
  "chatActions.action.computer": "{computer} · ",
  // The Run details reader labels one Action's target machine.
  // An Approval card names the machine its action would run on, and its kind.
  "chatActions.approval.computer": "Runs on {computer} · {kind}",
  "chatActions.approval.computerName": "Runs on {computer}",
  // A lasting answer covers one machine, so the button says which.
  "chatActions.approval.alwaysAllowOn": "Always allow on {computer}",
  "chatActions.approval.alwaysAllowReadOn": "Always allow reading on {computer}",
  // A Cross-Computer Pivot asks to leave the machine the Run reads from, so the
  // card says plainly why it asks and takes one answer.
  "chatActions.approval.reason.crossComputerPivot":
    "This run read external or cloud content, and now asks to act on {computer}. Allow only if you trust this request.",
  "chatActions.approval.reason.crossComputerPivot.generic":
    "This run read external or cloud content, and now asks to act on your computer. Allow only if you trust this request.",
  // A dropped folder cannot ride along as an attachment: a browser page never
  // learns a folder's path, so the composer asks for the desktop app or a
  // pasted path instead.
  "chatActions.composer.dropFolderHint":
    "To reference a folder, drag it into the Neha desktop app or paste its path.",
  "chatActions.composer.dropFileHint":
    "To reference a file by local path, drag it into the Neha desktop app or paste its path.",

  // Voice dictation in the Chat and Board composers. The microphone, the
  // in-place recording strip, and its calm failure rows speak this one set.
  "chatActions.dictation.start": "Dictate · Voice input",
  "chatActions.dictation.startTitle": "Dictate and edit before sending",
  "chatActions.dictation.cancel": "Cancel dictation",
  "chatActions.dictation.done": "Finish dictation",
  "chatActions.dictation.recording": "Dictating",
  "chatActions.dictation.transcribing": "Transcribing…",
  "chatActions.dictation.preparing": "Preparing…",
  "chatActions.dictation.locked": "Locked",
  "chatActions.dictation.holdHint": "Hold to talk. Slide up to cancel, or further up to lock.",
  "chatActions.dictation.releaseCancel": "Release to cancel",
  "chatActions.dictation.releaseLock": "Release to lock recording",
  "chatActions.dictation.lockedHint": "Recording is locked. Tap Done to finish.",
  "chatActions.dictation.retry": "Retry",
  "chatActions.dictation.openModels": "Open model settings",
  "chatActions.dictation.noModel":
    "No speech-to-text Model is connected yet. Add one in Settings → Models.",
  "chatActions.dictation.silent":
    "No speech was picked up. Try again a little closer to the microphone.",
  "chatActions.dictation.unsupported": "This browser or page cannot record audio.",
  "chatActions.dictation.permission":
    "The microphone is blocked. Allow microphone access in the browser or system settings.",
  "chatActions.dictation.recordingFailed": "Recording did not start. Try again.",
  "chatActions.dictation.checkFailed":
    "Could not read the voice settings right now. Try again in a moment.",
  "chatActions.dictation.draftOnly": "Dictation writes to your draft only. It does not send.",
  "chatActions.dictation.polished": "Polished · Not sent",
  "chatActions.dictation.restore": "Restore original",
  "chatActions.dictation.failed.network":
    "The connection dropped. Your recording is kept, so Retry sends it again.",
  "chatActions.dictation.failed.rateLimited":
    "The speech-to-text service is busy. Your recording is kept, so try again shortly.",
  "chatActions.dictation.failed.upstream":
    "Transcription did not go through. Your recording is kept, so Retry sends it again.",
  "chatActions.dictation.failed.rejected":
    "The transcription was not accepted. Your recording is kept, so Retry sends it again.",
  "chatActions.dictation.failed.rejectedFinal":
    "The transcription was not accepted. Please record again.",
  "chatActions.dictation.failed.empty":
    "No words were recognized. Your recording is kept, so you can Retry or record again.",
  "chatActions.dictation.failed.recording": "Recording was interrupted. Please record again.",

  // Reading a Bot Message aloud on demand. One shared player speaks one Reply
  // at a time, so Stop and failure rows name the same states everywhere.
  "chatActions.speech.play": "Read aloud",
  "chatActions.speech.stop": "Stop reading",
  "chatActions.speech.stopShort": "Stop",
  "chatActions.speech.loading": "Loading audio…",
  "chatActions.speech.failed": "Could not read this aloud. Try again.",
  "chatActions.speech.rateLimited": "The speech service is busy. Try again shortly.",
  "chatActions.speech.upstream": "The speech service did not respond. Try again.",
  "chatActions.speech.noModel":
    "No speech synthesis Model is connected yet. Add one in Settings → Models.",
  "chatActions.speech.unsupported": "This browser cannot play streamed speech.",
  "chatActions.speech.openModels": "Open model settings",

  // A live voice conversation in a single Chat. The dock names its state, its
  // controls, the waits the screen answers, and each calm failure it can
  // recover from. High-risk approvals and credentials stay on screen.
  "chatActions.voiceDock.liveVoice": "Live voice",
  "chatActions.voiceDock.screenControlled":
    "You are controlling the Screen. Say I'm done or select I'm done.",
  "chatActions.voiceDock.openScreen": "Open screen",
  "chatActions.voiceDock.open": "Talk · Start a voice conversation, sends when you finish speaking",
  "chatActions.voiceDock.openTitle": "Start a voice conversation. Speech sends automatically.",
  "chatActions.voiceDock.close": "Close voice conversation",
  "chatActions.voiceDock.hangup": "Hang up",
  "chatActions.voiceDock.stop": "Stop",
  "chatActions.voiceDock.mute": "Mute microphone",
  "chatActions.voiceDock.unmute": "Unmute microphone",
  "chatActions.voiceDock.microphone": "Choose microphone",
  "chatActions.voiceDock.defaultMicrophone": "System default",
  "chatActions.voiceDock.handsFree": "Hands-free",
  "chatActions.voiceDock.pushToTalk": "Hold to talk",
  "chatActions.voiceDock.switchToHandsFree": "Switch to hands-free",
  "chatActions.voiceDock.switchToPushToTalk": "Switch to hold-to-talk",
  "chatActions.voiceDock.holdToTalk": "Hold to talk",
  "chatActions.voiceDock.releaseToSend": "Release to send",
  "chatActions.voiceDock.switchToKeyboard": "Switch to keyboard",
  "chatActions.voiceDock.listening": "{name} is listening",
  "chatActions.voiceDock.thinking": "{name} is thinking",
  "chatActions.voiceDock.speaking": "{name} is speaking",
  "chatActions.voiceDock.working": "{name} is working in the background",
  "chatActions.voiceDock.holdReady": "Ready to talk",
  "chatActions.voiceDock.muted": "Muted",
  "chatActions.voiceDock.waiting": "Waiting for you",
  "chatActions.voiceDock.inputPaused": "Voice input paused",
  "chatActions.voiceDock.yourTurn": "Your turn",
  "chatActions.voiceDock.connecting": "Connecting…",
  "chatActions.voiceDock.ended": "Voice conversation ended",
  "chatActions.voiceDock.listeningHint": "Sent when you finish speaking",
  "chatActions.voiceDock.aecUnavailable":
    "No echo cancellation in this browser. Use headphones, or switch to Hold to talk.",
  "chatActions.voiceDock.holdHint": "Hold to talk, release to send",
  "chatActions.voiceDock.interruptHint":
    "Speak to add to or redirect this task; use Stop to end it.",
  "chatActions.voiceDock.mutedHint": "You can still hear replies",
  "chatActions.voiceDock.answerAloudHint": "Answer aloud, or choose on the card",
  "chatActions.voiceDock.mutedAnswerHint": "Unmute to answer aloud, or choose on the card",
  "chatActions.voiceDock.answerSoleHint":
    "Only a sole question can be answered aloud. Use the card.",
  "chatActions.voiceDock.waitingApproval": "Approve or decline on the card",
  "chatActions.voiceDock.waitingCredential": "Fill in the credential on the card",
  "chatActions.voiceDock.waitingControlRequest": "Take control on the card",
  "chatActions.voiceDock.goToCard": "View card",
  "chatActions.voiceDock.noSpeech":
    "No speech was picked up. Try again a little closer to the microphone.",
  "chatActions.voiceDock.noModel":
    "No speech-to-text Model is connected yet. Add one in Settings → Models.",
  "chatActions.voiceDock.noTts": "No speech Model is connected yet. Add one in Settings → Models.",
  "chatActions.voiceDock.sessionFailed":
    "The voice conversation could not continue. Try again in a moment.",
  "chatActions.voiceDock.realtimeFailed":
    "Live voice ran into a problem. The conversation can continue.",
  "chatActions.voiceDock.realtimeUnavailable":
    "Live voice is unavailable right now. The conversation can continue.",
  "chatActions.voiceDock.voiceDelegationBlocked":
    "Finish the pending request first, then try again.",
  "chatActions.voiceDock.screenControlledError":
    "You are controlling the Screen. Select I'm done to return it to the Bot.",
  "chatActions.voiceDock.rateLimited": "The voice service is busy. Try again shortly.",
  "chatActions.voiceDock.quota": "Voice usage has reached its limit for now.",
  "chatActions.voiceDock.permissionDenied":
    "The microphone is blocked. Allow microphone access in the browser or system settings.",
  "chatActions.voiceDock.unsupported": "This browser or page cannot run a voice conversation.",
  "chatActions.voiceDock.retry": "Try again",
  "chatActions.voiceDock.openModels": "Open model settings",
} as const;

export default chatActions;
export type ChatActionsKey = keyof typeof chatActions;
