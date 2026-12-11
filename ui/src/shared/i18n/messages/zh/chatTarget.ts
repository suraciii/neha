// 聊天中切换 Bot 操作的计算机所用的中文文案。
import type { ChatTargetKey } from "../en/chatTarget";

const chatTarget: Record<ChatTargetKey, string> = {
  // 计算机详情上方的选择器，每台计算机一个胶囊。
  "chat.target.label": "这个 Bot 可以使用的计算机",
  // Bot 所在主计算机的胶囊标记。
  "chat.target.home": "主计算机",
  // 当前运行正在操作的计算机的胶囊标记。
  "chat.target.acting": "正在操作",
  // 被授权的计算机的屏幕无法在此聊天中打开时，明确说明，不留空白。
  "chat.target.screenUnavailable": "此聊天无法显示这台计算机的屏幕。",
  "chat.target.screenElsewhere":
    "此聊天中的屏幕属于 Bot 的主计算机，因此这里不显示这台计算机的屏幕。",
};

export default chatTarget;
