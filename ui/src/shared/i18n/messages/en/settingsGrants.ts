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
} as const;

export default settingsGrants;
export type SettingsGrantsKey = keyof typeof settingsGrants;
