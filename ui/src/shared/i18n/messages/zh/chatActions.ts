// Simplified Chinese copy for the Computer Grant surfaces.
import type { ChatActionsKey } from "../en/chatActions";

const chatActions: Record<ChatActionsKey, string> = {
  // A Computer action outside the Bot's Home Computer names its machine before
  // the tool it used.
  "chatActions.action.computer": "{computer} · ",
  // The Run details reader labels one Action's target machine.
  "chatActions.runDetails.computer": "在 {computer} 上",
  // An Approval card names the machine its action would run on, and its kind.
  "chatActions.approval.computer": "运行于 {computer} · {kind}",
  "chatActions.approval.computerName": "运行于 {computer}",
  // A lasting answer covers one machine, so the button says which.
  "chatActions.approval.alwaysAllowOn": "在 {computer} 上始终允许",
  "chatActions.approval.alwaysAllowReadOn": "在 {computer} 上始终允许读取",
  // A Cross-Computer Pivot asks to leave the machine the Run reads from, so the
  // card says plainly why it asks and takes one answer.
  "chatActions.approval.reason.crossComputerPivot":
    "此运行读取了外部或远程内容，现在请求操作 {computer}。仅在信任该请求时允许。",
  "chatActions.approval.reason.crossComputerPivot.generic":
    "此运行读取了外部或远程内容，现在请求操作你的电脑。仅在信任该请求时允许。",
  // 拖入的文件夹无法作为附件上传：网页拿不到文件夹的路径，引导用桌面端或直接粘贴路径。
  "chatActions.composer.dropFolderHint": "要引用文件夹，请拖入 Neha 桌面端，或直接粘贴其路径。",
};

export default chatActions;
