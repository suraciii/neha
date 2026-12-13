// English copy for the Computer Grant surfaces.
const botGrants = {
  "botGrants.add": "Add computer",
  "botGrants.add.action": "Grant access",
  "botGrants.add.choose": "Choose a Computer",
  "botGrants.add.failed":
    "The Computer could not be granted. It may be offline, or set to one Bot only.",
  "botGrants.add.none":
    "No other Computer is available to grant. Pair a Local Computer or add an SSH Computer in Settings first.",
  "botGrants.local": "Local",
  "botGrants.noExtra": "No extra folders",
  "botGrants.note":
    "These Computers are available only in your own private Chats, while you are present.",
  "botGrants.remove": "Remove access to {computer}",
  "botGrants.remove.failed": "The Computer Grant could not be removed.",
  "botGrants.rules.computer": "Computer",
  "botGrants.rules.choose": "Choose a Computer again",
  "botGrants.rules.home": "{computer} (Home)",
  "botGrants.rules.saved.gone": "Target Computer removed · not in effect",
  "botGrants.rules.saved.goneComputer": "Removed Computer",
  "botGrants.rules.saved.revoked": "Computer access revoked · not in effect",
  "botGrants.rules.saved.sshUnbound": "No SSH Computer named · not in effect",
  "botGrants.rules.saved.unpaired": "Target Computer not paired · not in effect",
  "botGrants.rules.target.confirm": "{computer} · Confirm again",
  "botGrants.rules.target.gone": "{computer} · Computer removed",
  "botGrants.rules.target.revoked": "{computer} · Access revoked",
  "botGrants.rules.target.unpaired": "{computer} · Computer not paired",
  "botGrants.section": "Granted computers",
  "botGrants.ssh": "SSH",
} as const;

export default botGrants;
export type BotGrantsKey = keyof typeof botGrants;
