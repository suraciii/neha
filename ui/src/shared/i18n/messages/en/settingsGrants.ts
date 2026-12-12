// English copy for the Computer Grant surfaces.
const settingsGrants = {
  // The two rosters a Computer's card keeps apart: the Bots that live there
  // and the Bots a Computer Grant lets in.
  "settingsGrants.home": "Runs here",
  "settingsGrants.granted": "Granted access",
  // Letting another of the owner's Bots use this Local Computer.
  "settingsGrants.grant.open": "Grant Bot",
  "settingsGrants.grant.choose": "Choose a Bot to grant",
  "settingsGrants.grant.label": "Grant {name} access to {computer}",
  "settingsGrants.grant.none": "Every Bot you own already runs on this Computer or has access.",
  "settingsGrants.grant.noneBots": "You have no Bot to grant yet. Create a Bot first.",
  "settingsGrants.grant.exclusive":
    "This Computer is exclusive, so only its current Bot can use it.",
  "settingsGrants.grant.done": "Bot granted access",
  // Taking one granted Bot's access away.
  "settingsGrants.revoke.label": "Revoke {name}'s access to {computer}",
  "settingsGrants.revoke.hint": "{name} will no longer be able to use {computer}.",
  "settingsGrants.revoke.confirm": "Revoke access",
  "settingsGrants.revoke.done": "Access revoked",
} as const;

export default settingsGrants;
export type SettingsGrantsKey = keyof typeof settingsGrants;
