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
  "botGrants.note":
    "这些电脑仅在你自己的对话、个人群组或个人看板中可用，也适用于你自己的定时日程。",
  "botGrants.remove": "移除对 {computer} 的授权",
  "botGrants.remove.failed": "无法移除这次电脑授权。",
  "botGrants.rules.saved.gone": "目标电脑已移除 · 暂不生效",
  "botGrants.rules.saved.goneComputer": "已移除的电脑",
  "botGrants.rules.saved.revoked": "目标授权已撤销 · 暂不生效",
  "botGrants.rules.saved.sshUnbound": "未指定 SSH 电脑 · 暂不生效",
  "botGrants.rules.saved.unpaired": "目标电脑未配对 · 暂不生效",
  "botGrants.section": "已授权的电脑",
  "botGrants.ssh": "SSH",
};

export default botGrants;
