// Simplified Chinese copy for the Computer Grant surfaces.
import type { BotGrantsKey } from "../en/botGrants";

const botGrants: Record<BotGrantsKey, string> = {
  "botGrants.add": "添加电脑",
  "botGrants.add.action": "添加授权",
  "botGrants.add.choose": "选择一台电脑",
  "botGrants.add.failed": "无法授权这台电脑。它可能离线，或只允许一个 Bot 使用。",
  "botGrants.add.none": "没有可添加的电脑。请先在设置中配对本机，或添加 SSH 电脑。",
  "botGrants.local": "本地",
  "botGrants.noExtra": "无额外文件夹",
  "botGrants.note": "这些电脑只会在你自己的私聊中、由你本人发起时使用。",
  "botGrants.remove": "移除对 {computer} 的授权",
  "botGrants.remove.failed": "无法移除这次电脑授权。",
  "botGrants.rules.computer": "电脑",
  "botGrants.rules.choose": "重新选择一台电脑",
  "botGrants.rules.home": "{computer}（主电脑）",
  "botGrants.rules.saved.gone": "目标电脑已移除 · 暂不生效",
  "botGrants.rules.saved.goneComputer": "已移除的电脑",
  "botGrants.rules.saved.revoked": "目标授权已撤销 · 暂不生效",
  "botGrants.rules.saved.sshUnbound": "未指定 SSH 电脑 · 暂不生效",
  "botGrants.rules.saved.unpaired": "目标电脑未配对 · 暂不生效",
  "botGrants.rules.target.confirm": "{computer} · 请重新确认",
  "botGrants.rules.target.gone": "{computer} · 电脑已移除",
  "botGrants.rules.target.revoked": "{computer} · 授权已撤销",
  "botGrants.rules.target.unpaired": "{computer} · 电脑未配对",
  "botGrants.section": "已授权的电脑",
  "botGrants.ssh": "SSH",
};

export default botGrants;
