// Simplified Chinese copy for the Computer Grant surfaces and the Composer's dictation.
import type { ChatActionsKey } from "../en/chatActions";

const chatActions: Record<ChatActionsKey, string> = {
  // A Computer action outside the Bot's Home Computer names its machine before
  // the tool it used.
  "chatActions.action.computer": "{computer} · ",
  // The Run details reader labels one Action's target machine.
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
  "chatActions.composer.dropFileHint":
    "要按本机路径引用文件，请拖入 Neha 桌面端，或直接粘贴其路径。",

  // 对话与看板输入框里的语音输入：麦克风、原位录音条与温和的提示共用这一组文案。
  "chatActions.dictation.start": "语音输入",
  "chatActions.dictation.startTitle": "语音输入为草稿，编辑后再发送",
  "chatActions.dictation.cancel": "取消语音输入",
  "chatActions.dictation.done": "完成语音输入",
  "chatActions.dictation.recording": "语音输入中",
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
  "chatActions.dictation.draftOnly": "语音输入只写入草稿，不会发送。",
  "chatActions.dictation.polished": "已整理口语 · 尚未发送",
  "chatActions.dictation.restore": "还原原文",
  "chatActions.dictation.failed.network": "网络连接中断，录音已保留，点重试可直接重新发送。",
  "chatActions.dictation.failed.rateLimited": "语音转写服务正忙，录音已保留，请稍后重试。",
  "chatActions.dictation.failed.upstream": "转写暂时没有成功，录音已保留，可以重试。",
  "chatActions.dictation.failed.rejected": "这次转写没有被接受，录音已保留，可以重试。",
  "chatActions.dictation.failed.rejectedFinal": "这次转写没有被接受，请重新录音。",
  "chatActions.dictation.failed.empty": "没有听清内容，录音已保留，可以重试或重新录音。",
  "chatActions.dictation.failed.recording": "录音中断了，请重新录音。",

  // 按需朗读 Bot 回复：同一个播放器一次只读一条，停止与失败提示在各处保持一致。
  "chatActions.speech.play": "朗读",
  "chatActions.speech.stop": "停止朗读",
  "chatActions.speech.stopShort": "停止",
  "chatActions.speech.loading": "正在生成语音…",
  "chatActions.speech.failed": "朗读没有成功，请再试一次。",
  "chatActions.speech.rateLimited": "语音合成服务繁忙，请稍后再试。",
  "chatActions.speech.upstream": "语音合成服务暂时不可用，请再试一次。",
  "chatActions.speech.noModel": "还没有可用的语音合成模型，请到设置 → 模型里添加。",
  "chatActions.speech.unsupported": "当前浏览器无法播放流式语音。",
  "chatActions.speech.openModels": "打开模型设置",

  // 一对一对话里的实时语音：状态、按钮、只做口头简报的等待，以及各种温和的失败提示。
  // 高风险审批与凭证始终留在屏幕上由用户手点。
  "chatActions.voiceDock.liveVoice": "实时语音",
  "chatActions.voiceDock.screenControlled": "你正在控制屏幕。说“我用完了”，或点按“我用完了”。",
  "chatActions.voiceDock.openScreen": "打开屏幕",
  "chatActions.voiceDock.open": "语音对话 · 开始语音对话，说完就发送",
  "chatActions.voiceDock.openTitle": "开始语音对话，说完就会发送",
  "chatActions.voiceDock.close": "关闭语音对话",
  "chatActions.voiceDock.hangup": "挂断",
  "chatActions.voiceDock.stop": "停止",
  "chatActions.voiceDock.mute": "麦克风静音",
  "chatActions.voiceDock.unmute": "取消静音",
  "chatActions.voiceDock.microphone": "选择麦克风",
  "chatActions.voiceDock.defaultMicrophone": "系统默认",
  "chatActions.voiceDock.handsFree": "免提",
  "chatActions.voiceDock.pushToTalk": "按住说话",
  "chatActions.voiceDock.switchToHandsFree": "切换到免提",
  "chatActions.voiceDock.switchToPushToTalk": "切换到按住说话",
  "chatActions.voiceDock.holdToTalk": "按住说话",
  "chatActions.voiceDock.releaseToSend": "松开发送",
  "chatActions.voiceDock.switchToKeyboard": "切回键盘",
  "chatActions.voiceDock.listening": "{name} 在听",
  "chatActions.voiceDock.thinking": "{name} 正在思考",
  "chatActions.voiceDock.speaking": "{name} 在说",
  "chatActions.voiceDock.working": "{name} 正在后台处理",
  "chatActions.voiceDock.holdReady": "按住后说话",
  "chatActions.voiceDock.muted": "已静音",
  "chatActions.voiceDock.waiting": "等你处理",
  "chatActions.voiceDock.inputPaused": "语音输入已暂停",
  "chatActions.voiceDock.yourTurn": "等你回答",
  "chatActions.voiceDock.connecting": "正在连接…",
  "chatActions.voiceDock.ended": "语音对话已结束",
  "chatActions.voiceDock.listeningHint": "说完就会发送",
  "chatActions.voiceDock.aecUnavailable": "此浏览器无法消除回声，建议使用耳机或切换为按住说话。",
  "chatActions.voiceDock.holdHint": "按住说话，松开发送",
  "chatActions.voiceDock.interruptHint": "说话即可插话或补充；需要中止请点停止。",
  "chatActions.voiceDock.mutedHint": "仍能听到回复",
  "chatActions.voiceDock.answerAloudHint": "可以直接回答，也可以点选卡片",
  "chatActions.voiceDock.mutedAnswerHint": "取消静音后可以口答，也可以点选卡片",
  "chatActions.voiceDock.answerSoleHint": "只有一个问题时才可口头回答。请用卡片回答。",
  "chatActions.voiceDock.waitingApproval": "在卡片上允许或拒绝",
  "chatActions.voiceDock.waitingCredential": "在卡片上填写凭证",
  "chatActions.voiceDock.waitingControlRequest": "在卡片上控制屏幕",
  "chatActions.voiceDock.goToCard": "查看卡片",
  "chatActions.voiceDock.noSpeech": "没有听到说话声，请靠近麦克风再试一次。",
  "chatActions.voiceDock.noModel": "还没有可用的语音识别模型，请到设置 → 模型里添加。",
  "chatActions.voiceDock.noTts": "还没有可用的语音合成模型，请到设置 → 模型里添加。",
  "chatActions.voiceDock.sessionFailed": "语音对话未能继续，请稍后再试。",
  "chatActions.voiceDock.realtimeFailed": "实时语音暂时出现问题，对话仍可继续。",
  "chatActions.voiceDock.realtimeUnavailable": "实时语音暂时不可用，对话仍可继续。",
  "chatActions.voiceDock.voiceDelegationBlocked": "请先处理当前待处理事项，再试一次。",
  "chatActions.voiceDock.screenControlledError": "你正在控制屏幕，请先点按“我用完了”。",
  "chatActions.voiceDock.rateLimited": "语音服务正忙，请稍后再试。",
  "chatActions.voiceDock.quota": "语音用量暂时用完了。",
  "chatActions.voiceDock.permissionDenied":
    "麦克风被阻止了，请在浏览器或系统设置里允许麦克风访问。",
  "chatActions.voiceDock.unsupported": "当前浏览器或页面无法进行语音对话。",
  "chatActions.voiceDock.retry": "重试",
  "chatActions.voiceDock.openModels": "打开模型设置",
};

export default chatActions;
