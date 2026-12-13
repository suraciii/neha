// Simplified Chinese copy for the Computer Grant surfaces.
import type { BotGrantsKey } from "../en/botGrants";

const botGrants: Record<BotGrantsKey, string> = {
  "botGrants.add": "添加计算机",
  "botGrants.add.action": "添加授权",
  "botGrants.add.choose": "选择一台计算机",
  "botGrants.add.failed": "无法授权这台计算机。它可能离线，或只允许一个 Bot 使用。",
  "botGrants.add.none": "没有可添加的计算机。请先在设置中配对本机，或添加 SSH 计算机。",
  "botGrants.local": "本地",
  "botGrants.noExtra": "无额外文件夹",
  "botGrants.note": "这些计算机只会在你自己的私聊中、由你本人发起时使用。",
  "botGrants.remove": "移除对 {computer} 的授权",
  "botGrants.remove.failed": "无法移除这次计算机授权。",
  "botGrants.rules.computer": "计算机",
  "botGrants.rules.choose": "重新选择计算机",
  "botGrants.rules.home": "{computer}（主计算机）",
  "botGrants.rules.saved.gone": "目标计算机已移除 · 暂不生效",
  "botGrants.rules.saved.goneComputer": "已移除的计算机",
  "botGrants.rules.saved.revoked": "目标授权已撤销 · 暂不生效",
  "botGrants.rules.saved.sshUnbound": "未指定 SSH 计算机 · 暂不生效",
  "botGrants.rules.saved.unpaired": "目标计算机未配对 · 暂不生效",
  "botGrants.rules.target.confirm": "{computer} · 请重新确认",
  "botGrants.rules.target.gone": "{computer} · 计算机已移除",
  "botGrants.rules.target.revoked": "{computer} · 授权已撤销",
  "botGrants.rules.target.unpaired": "{computer} · 计算机未配对",
  "botGrants.section": "已授权的计算机",
  "botGrants.ssh": "SSH",
};

export default botGrants;
