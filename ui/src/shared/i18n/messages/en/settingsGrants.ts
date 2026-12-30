// English copy for the Computer Grant surfaces.
const settingsGrants = {
  // Each Bot row's relation to the Computer, as its trailing label: the card
  // keeps no second column header.
  "settingsGrants.row.home": "Runs here",
  "settingsGrants.row.granted": "Also allowed here",
  // Letting another of the owner's Bots use this Local Computer.
  "settingsGrants.grant.choose": "Choose a Bot to allow",
  "settingsGrants.grant.label": "Allow {name} to use {computer}",
  "settingsGrants.grant.done": "Bot granted access",
  // Taking one granted Bot's access away.
  "settingsGrants.revoke.label": "Revoke {name}'s access to {computer}",
  "settingsGrants.revoke.confirm": "Revoke access",
  "settingsGrants.revoke.consequence":
    "{name} will no longer be able to use {computer}. Any background processes it started there also stop.",
  "settingsGrants.revoke.done": "Access revoked",
  "settingsGrants.revoke.failed": "Access could not be revoked. Try again.",
  // Voice input and read-aloud: optional Model overrides kept on this device,
  // and the on-by-default tidy-up switch for spoken input.
  "settings.voice.title": "Voice models",
  "settings.voice.device": "This device",
  "settings.voice.microphone": "Microphone",
  "settings.voice.microphoneDefault": "System default",
  "settings.voice.microphoneHint": "Used for dictation and voice conversations on this device.",
  "settings.voice.dictation": "Dictation",
  "settings.voice.readAloud": "Read aloud",
  "settings.voice.none": "No voice Provider is connected yet.",
  "settings.voice.add": "Add Provider",
  "settings.voice.paused": "{provider} is disabled.",
  "settings.voice.off": "Dictation Models on {provider} are disabled.",
  "settings.voice.offTts": "Read-aloud Models on {provider} are disabled.",
  "settings.voice.manage": "View Provider",
  "settings.voice.group": "Voice",
  "settings.voice.group.note": "Kept on this device only.",
  "settings.voice.sessionMode": "Default voice conversation mode",
  "settings.voice.sessionMode.handsFree": "Hands-free",
  "settings.voice.sessionMode.pushToTalk": "Hold to talk",
  "settings.voice.auto": "Auto",
  "settings.voice.autoOption": "Auto (recommended)",
  "settings.voice.autoCurrent": "Used automatically right now: {provider} · {model}",
  "settings.voice.rowAuto": "Auto · {provider}",
  "settings.voice.selected": "Chosen model",
  "settings.voice.providerUnknown": "Unknown Provider",
  "settings.voice.option": "{provider} · {model} · {scope}",
  "settings.voice.streamingOnly": "Streaming only",
  "settings.voice.realtime": "Live voice",
  "settings.voice.realtimeTag": "Live",
  "settings.voice.realtimeHint": "Selected automatically for live voice conversations.",
  "settings.voice.scope.personal": "Personal",
  "settings.voice.scope.space": "Space",
  "settings.voice.scope.deployment": "Deployment",
  "settings.voice.unavailable": "No usable voice model yet",
  "settings.voice.guide": "No Model is available for dictation.",
  "settings.voice.guideTts": "No Model is available for read-aloud.",
  "settings.voice.loadFailed": "Could not read the voice models right now.",
  "settings.voice.polish": "Tidy spoken dictation automatically",
  "settings.voice.polishHint":
    "Removes filler words and small slips from what you say; you can restore the original words in one step.",
  // Speech synthesis: an optional read-aloud Model kept on this device, and
  // the short sample that lets the reader hear the chosen voice.
  "settings.voice.preview": "Preview",
  "settings.voice.previewLoading": "Preparing…",
  "settings.voice.previewStop": "Stop",
  "settings.voice.previewFailed": "Could not play the sample. Try again.",
  "settings.voice.previewText": "This is how I will sound when reading replies.",
} as const;

export default settingsGrants;
export type SettingsGrantsKey = keyof typeof settingsGrants;
