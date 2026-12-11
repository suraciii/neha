// English copy for choosing the Computer a Chat's Bot acts on.
const chatTarget = {
  // The selector above the Computer's details, one pill per Computer.
  "chat.target.label": "Computers this Bot can use",
  // The pill marker for the Computer the Bot lives on.
  "chat.target.home": "Home",
  // The pill marker for the Computer the current Run works on.
  "chat.target.acting": "Working here",
  // A granted Computer's own screen cannot open in this Chat: say so rather
  // than leave the preview blank.
  "chat.target.screenUnavailable": "This Chat cannot show this Computer's screen.",
  "chat.target.screenElsewhere":
    "The Screen in this Chat belongs to the Bot's Home Computer, so this Computer's screen is not shown here.",
} as const;

export default chatTarget;
export type ChatTargetKey = keyof typeof chatTarget;
