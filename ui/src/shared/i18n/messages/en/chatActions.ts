// English copy for the Computer Grant surfaces.
const chatActions = {
  // A Computer action outside the Bot's Home Computer names its machine before
  // the tool it used.
  "chatActions.action.computer": "{computer} · ",
  // The Run details reader labels one Action's target machine.
  "chatActions.runDetails.computer": "on {computer}",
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
    "This run read external or cloud content, and now asks to act on your local computer. Allow only if you trust this request.",
} as const;

export default chatActions;
export type ChatActionsKey = keyof typeof chatActions;
