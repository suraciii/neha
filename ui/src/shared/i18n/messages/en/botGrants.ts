// English copy for the Computer Grant surfaces.
const botGrants = {
  "botGrants.add": "Add computer",
  "botGrants.add.action": "Grant access",
  "botGrants.add.choose": "Choose a Local Computer",
  "botGrants.add.failed":
    "The Computer could not be granted. It may be offline, or set to one Bot only.",
  "botGrants.add.none":
    "No other Local Computer is available to grant. Pair one in Settings first.",
  "botGrants.local": "Local",
  "botGrants.noExtra": "No extra folders",
  "botGrants.note":
    "These Local Computers are available only in your own private Chats, while you are present.",
  "botGrants.remove": "Remove access to {computer}",
  "botGrants.remove.failed": "The Computer Grant could not be removed.",
  "botGrants.rules.computer": "Computer",
  "botGrants.rules.home": "{computer} (Home)",
  "botGrants.section": "Granted computers",
} as const;

export default botGrants;
export type BotGrantsKey = keyof typeof botGrants;
