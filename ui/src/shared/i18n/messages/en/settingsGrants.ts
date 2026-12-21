// English copy for the Computer Grant surfaces.
const settingsGrants = {
  // The two rosters a Computer's card keeps apart: the Bots that live there
  // and the Bots a Computer Grant lets in.
  "settingsGrants.home": "Bots running here",
  "settingsGrants.granted": "Also allowed here",
  // Letting another of the owner's Bots use this Local Computer.
  "settingsGrants.grant.open": "Allow another Bot",
  "settingsGrants.grant.choose": "Choose a Bot to allow",
  "settingsGrants.grant.label": "Allow {name} to use {computer}",
  "settingsGrants.grant.done": "Bot granted access",
  // Taking one granted Bot's access away.
  "settingsGrants.revoke.label": "Revoke {name}'s access to {computer}",
  "settingsGrants.revoke.hint": "{name} will no longer be able to use {computer}.",
  "settingsGrants.revoke.confirm": "Revoke access",
  "settingsGrants.revoke.done": "Access revoked",
  // Voice dictation: an optional Model override kept on this device, and the
  // on-by-default tidy-up switch for spoken input.
  "settings.voice.title": "Voice models (optional)",
  "settings.voice.note":
    "Voice dictation turns a recording into text. It uses an available speech-to-text Model automatically, and you can choose a preferred one here.",
  "settings.voice.group": "Voice input",
  "settings.voice.group.note": "Kept on this device only.",
  "settings.voice.selectLabel": "Speech-to-text Model",
  "settings.voice.auto": "Auto",
  "settings.voice.autoOption": "Auto (recommended)",
  "settings.voice.autoWith": "Auto · {provider} · {model}",
  "settings.voice.selected": "Chosen model",
  "settings.voice.option": "{provider} · {model} · {scope}",
  "settings.voice.scope.personal": "Personal",
  "settings.voice.scope.space": "Space",
  "settings.voice.scope.deployment": "Deployment",
  "settings.voice.autoCurrent": "Used automatically right now: {provider} · {model}",
  "settings.voice.unavailable": "No usable voice model yet",
  "settings.voice.guide":
    "Connect a Provider that supports speech-to-text in Models — OpenAI, Groq, DashScope, or SiliconFlow, for example.",
  "settings.voice.loadFailed": "Could not read the voice models right now.",
  "settings.voice.refresh": "Refresh",
  "settings.voice.polish": "Tidy spoken dictation automatically",
  "settings.voice.polishHint":
    "Removes filler words and small slips from what you say; you can restore the original words in one step.",
} as const;

export default settingsGrants;
export type SettingsGrantsKey = keyof typeof settingsGrants;
