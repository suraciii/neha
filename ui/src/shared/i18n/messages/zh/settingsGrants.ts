// Simplified Chinese copy for the Computer Grant surfaces.
import type { SettingsGrantsKey } from "../en/settingsGrants";

const settingsGrants: Record<SettingsGrantsKey, string> = {
  // 计算机卡片上分开列出的两份名单：运行于此的 Bot，以及获授权可用的 Bot。
  "settingsGrants.home": "在此运行的 Bot",
  "settingsGrants.granted": "额外授权",
  // 让所有者名下的另一个 Bot 使用这台本地计算机。
  "settingsGrants.grant.open": "授权另一个 Bot",
  "settingsGrants.grant.choose": "选择要允许的 Bot",
  "settingsGrants.grant.label": "允许 {name} 使用 {computer}",
  "settingsGrants.grant.done": "已授权 Bot",
  // 撤销一个已授权 Bot 的访问。
  "settingsGrants.revoke.label": "撤销 {name} 对 {computer} 的访问",
  "settingsGrants.revoke.hint": "{name} 将无法再使用 {computer}。",
  "settingsGrants.revoke.confirm": "撤销访问",
  "settingsGrants.revoke.done": "已撤销访问",
};

export default settingsGrants;
