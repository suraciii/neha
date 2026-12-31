// Simplified Chinese copy for the Computer Grant surfaces.
import type { SettingsGrantsKey } from "../en/settingsGrants";

const settingsGrants: Record<SettingsGrantsKey, string> = {
  // 每个 Bot 行尾的关系文案：运行于此的 Bot，以及获授权可用的 Bot。
  "settingsGrants.row.home": "在此运行",
  "settingsGrants.row.granted": "额外授权",
  // 让所有者名下的另一个 Bot 使用这台本地电脑。
  "settingsGrants.grant.choose": "选择要允许的 Bot",
  "settingsGrants.grant.label": "允许 {name} 使用 {computer}",
  "settingsGrants.grant.done": "已授权 Bot",
  // 撤销一个已授权 Bot 的访问。
  "settingsGrants.revoke.label": "撤销 {name} 对 {computer} 的访问",
  "settingsGrants.revoke.confirm": "撤销访问",
  "settingsGrants.revoke.consequence":
    "{name} 将无法再使用 {computer}。它在这台电脑上启动的后台进程也会停止。",
  "settingsGrants.revoke.done": "已撤销访问",
  "settingsGrants.revoke.failed": "没能撤销访问，请重试。",
  // 语音输入与朗读：仅在这台设备上生效的可选模型覆盖，以及默认开启的口语整理开关。
  "settings.voice.title": "语音模型",
  "settings.voice.device": "仅本机",
  "settings.voice.microphone": "麦克风",
  "settings.voice.microphoneDefault": "系统默认",
  "settings.voice.microphoneHint": "用于本设备的语音输入与语音对话。",
  "settings.voice.dictation": "语音输入",
  "settings.voice.readAloud": "朗读",
  "settings.voice.none": "还没有连接语音提供商。",
  "settings.voice.add": "添加提供商",
  "settings.voice.paused": "{provider} 已停用。",
  "settings.voice.off": "{provider} 的语音输入模型已停用。",
  "settings.voice.offTts": "{provider} 的朗读模型已停用。",
  "settings.voice.manage": "查看提供商",
  "settings.voice.group": "语音",
  "settings.voice.group.note": "仅保存在当前设备。",
  "settings.voice.sessionMode": "语音对话默认方式",
  "settings.voice.sessionMode.handsFree": "免提",
  "settings.voice.sessionMode.pushToTalk": "按住说话",
  "settings.voice.auto": "自动",
  "settings.voice.autoOption": "自动（推荐）",
  "settings.voice.autoCurrent": "当前自动选用：{provider} · {model}",
  "settings.voice.rowAuto": "自动 · {provider}",
  "settings.voice.selected": "已选模型",
  "settings.voice.providerUnknown": "未知提供商",
  "settings.voice.option": "{provider} · {model} · {scope}",
  "settings.voice.streamingOnly": "仅流式",
  "settings.voice.realtime": "实时语音",
  "settings.voice.realtimeTag": "实时",
  "settings.voice.realtimeHint": "实时语音对话会自动选用。",
  "settings.voice.scope.personal": "个人",
  "settings.voice.scope.space": "Space",
  "settings.voice.scope.deployment": "部署",
  "settings.voice.unavailable": "暂无可用语音模型",
  "settings.voice.guide": "暂无可用的语音输入模型。",
  "settings.voice.guideTts": "暂无可用的朗读模型。",
  "settings.voice.loadFailed": "暂时无法读取语音模型，请稍后再试。",
  "settings.voice.polish": "语音输入自动整理口语",
  "settings.voice.polishHint": "会去掉多余的口头语并修正一些小的口误；整理后可以一键还原原文。",
  // 语音合成：仅在这台设备上生效的可选朗读模型，以及用来试听当前音色的短句。
  "settings.voice.preview": "试听",
  "settings.voice.previewLoading": "正在准备…",
  "settings.voice.previewStop": "停止",
  "settings.voice.previewFailed": "试听没有成功，请再试一次。",
  "settings.voice.previewText": "这就是朗读回复时的声音。",
};

export default settingsGrants;
