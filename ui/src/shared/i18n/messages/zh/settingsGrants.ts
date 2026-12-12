// Simplified Chinese copy for the Computer Grant surfaces.
import type { SettingsGrantsKey } from "../en/settingsGrants";

const settingsGrants: Record<SettingsGrantsKey, string> = {
  // 计算机卡片上分开列出的两份名单：运行于此的 Bot，以及获授权可用的 Bot。
  "settingsGrants.home": "运行于此",
  "settingsGrants.granted": "授权访问",
  // 让所有者名下的另一个 Bot 使用这台本地计算机。
  "settingsGrants.grant.open": "授权 Bot",
  "settingsGrants.grant.choose": "选择要授权的 Bot",
  "settingsGrants.grant.label": "授权 {name} 使用 {computer}",
  "settingsGrants.grant.none": "你名下的 Bot 都已运行在此计算机上或已获得授权。",
  "settingsGrants.grant.noneBots": "你还没有可授权的 Bot，请先创建一个。",
  "settingsGrants.grant.exclusive": "这台计算机是独占的，只有当前 Bot 能使用它。",
  "settingsGrants.grant.done": "已授权 Bot",
  // 撤销一个已授权 Bot 的访问。
  "settingsGrants.revoke.label": "撤销 {name} 对 {computer} 的访问",
  "settingsGrants.revoke.hint": "{name} 将无法再使用 {computer}。",
  "settingsGrants.revoke.confirm": "撤销访问",
  "settingsGrants.revoke.done": "已撤销访问",
};

export default settingsGrants;
