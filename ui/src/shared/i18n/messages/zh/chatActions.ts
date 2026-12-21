// Simplified Chinese copy for the Computer Grant surfaces and the Composer's dictation.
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

  // 对话与看板输入框里的语音听写：麦克风、原位录音条与温和的提示共用这一组文案。
  "chatActions.dictation.start": "语音输入",
  "chatActions.dictation.recording": "正在录音",
  "chatActions.dictation.cancel": "取消听写",
  "chatActions.dictation.done": "完成听写",
  "chatActions.dictation.transcribing": "正在转写…",
  "chatActions.dictation.preparing": "正在准备…",
  "chatActions.dictation.locked": "已锁定",
  "chatActions.dictation.holdHint": "按住说话，上滑取消，继续上滑可锁定录音",
  "chatActions.dictation.releaseCancel": "松手取消录音",
  "chatActions.dictation.releaseLock": "松手锁定录音",
  "chatActions.dictation.lockedHint": "录音已锁定，点击完成结束",
  "chatActions.dictation.retry": "重试",
  "chatActions.dictation.openModels": "打开模型设置",
  "chatActions.dictation.noModel":
    "还没有可用的语音识别模型。请在设置 → 模型里连接一个支持语音转写的模型。",
  "chatActions.dictation.silent": "没有听到声音，靠近麦克风再试一次。",
  "chatActions.dictation.unsupported": "当前浏览器或页面无法录音。",
  "chatActions.dictation.permission": "无法使用麦克风。请在浏览器或系统设置里允许麦克风访问。",
  "chatActions.dictation.recordingFailed": "录音没有开始，请再试一次。",
  "chatActions.dictation.checkFailed": "暂时无法读取语音设置，请稍后再试。",
  "chatActions.dictation.polished": "已整理口语",
  "chatActions.dictation.restore": "还原原文",
  "chatActions.dictation.failed.network": "网络连接中断，录音已保留，点重试可直接重新发送。",
  "chatActions.dictation.failed.rateLimited": "语音转写服务正忙，录音已保留，请稍后重试。",
  "chatActions.dictation.failed.upstream": "转写暂时没有成功，录音已保留，可以重试。",
  "chatActions.dictation.failed.rejected": "这次转写没有被接受，录音已保留，可以重试。",
  "chatActions.dictation.failed.rejectedFinal": "这次转写没有被接受，请重新录音。",
  "chatActions.dictation.failed.empty": "没有听清内容，录音已保留，可以重试或重新录音。",

  // 按需朗读 Bot 回复：同一个播放器一次只读一条，停止与失败提示在各处保持一致。
  "chatActions.speech.play": "朗读",
  "chatActions.speech.stop": "停止朗读",
  "chatActions.speech.loading": "正在生成语音…",
  "chatActions.speech.failed": "朗读没有成功，请再试一次。",
  "chatActions.speech.rateLimited": "语音合成服务繁忙，请稍后再试。",
  "chatActions.speech.upstream": "语音合成服务暂时不可用，请再试一次。",
  "chatActions.speech.noModel": "还没有可用的语音合成模型，请到设置 → 模型里添加。",
  "chatActions.speech.unsupported": "当前浏览器无法播放流式语音。",
  "chatActions.speech.openModels": "打开模型设置",
};

export default chatActions;
