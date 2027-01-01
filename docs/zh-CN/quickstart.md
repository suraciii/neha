# 快速上手

[English](../quickstart.md) | [简体中文](quickstart.md)

本指南带你从全新的 Neha 安装起步，完成与 Bot 的首次对话——包括在电脑上调用真实工具、收发文件以及邀请协作者。

如果你尚未安装 Neha，请先在[安装 Neha](install.md)中选择适合你的下载或部署方式。

## 启动 Neha 并创建账号

### 使用 Neha 桌面端（macOS 或 Windows）

1. 打开 **Neha**，选择**在这台电脑上开始**。
2. Neha 会创建一个本地 Space，自动完成账号初始化，并打开你与 **Neha**（内置主 Bot）的聊天。
3. 你的电脑会自动以**首次确认**模式配对为一台本地电脑，因此当 Bot 首次尝试运行命令时，Neha 会在聊天中向你征求同意。

### 使用 Linux 二进制文件或 CLI

使用独立的数据目录启动一个 Space：

```bash
export NEHA_HOME="$HOME/.local/state/neha"
neha serve
```

数据目录为空时，`neha serve` 会打印一条一次性 `Setup:` 链接：

```text
Neha is listening on http://127.0.0.1:7337
Setup: http://neha-<hash>.localhost:7337/setup#<secret>
Local browser: http://neha-<hash>.localhost:7337
```

在浏览器中打开该 `Setup:` 链接，设置用户名与密码（至少 8 个字符）并登录。首位用户将成为 Space 所有者与部署管理员。

你可以在登录页或随时在**设置 → 偏好设置**中将界面语言切换为**英文**或**简体中文**。

### 从 CLI 以 Space 所有者身份加入

如果也希望在终端中操作该 Space，可使用同一条一次性 `Setup:` 链接加入（或稍后通过 `neha login` 登录）：

```bash
neha join 'http://neha-<hash>.localhost:7337/setup#<secret>' --name Ada
neha whoami
```

凭证会以 `0600` 权限保存在 `$XDG_CONFIG_HOME/neha/credential.json` 中。在无浏览器的终端环境下，可运行 `neha login --url <origin> --device-code`，随后在浏览器或另一台已登录的终端中执行 `neha device approve <code>` 批准该授权码。

## 接入模型提供商

首次打开聊天时，先接入模型。用手机时，点右上角的地球图标可以切换语言。如果其他人已经接入模型，点**重新检查**。有可用模型后，输入框就会出现。

### 在浏览器中配置

1. 选择提供商（如 OpenAI 或 Anthropic），或选择自定义端点。
2. 粘贴 API 密钥。如果端点无法列出模型，可以手动填写它支持的模型名称。连接提供商后，你的 API 密钥会使用 Space 主密钥加密存储。
3. 在**设置 → 模型**中查看 Space 默认模型。如果还有其他已启用且能调用工具的模型，点当前默认模型即可切换。遇到同名模型时，看旁边的提供商名称。

要接入其他提供商，点**添加提供商**，按名称搜索。在设置里接入后，提供商列出的模型会全部启用。展开提供商就能逐个启用或停用模型。要停用默认模型或它所在的提供商，请先切换默认模型。停用提供商会保留各模型的开关状态，重新启用时不必重选。

### 从 CLI 配置

从内置目录接入模型提供商：

```bash
neha catalog list
NEHA_PROVIDER_KEY=sk-... neha provider connect openai
```

或添加任意自定义 OpenAI 兼容、OpenAI Responses 或 Anthropic 端点：

```bash
NEHA_PROVIDER_KEY=sk-... neha provider add \
  --base-url https://api.example.com/v1 --discover
```

查看已接入的提供商与模型，并设置默认模型：

```bash
neha provider list
neha model list
neha model default <model-id>
```

## 与 Neha 对话并创建 Bot

每位成员的侧栏顶部都有一个内置主 Bot（**Neha**）。你的主 Bot 可以日常对话、使用工具，还能协助管理你的 Bot、群组与任务（涉及破坏性或敏感变更时会发起审批）。日常短问题留在单聊即可；当事情发展为持续项目或多轮方案设计时，Bot 可以为你建立群组并把每个事项追踪为任务——在单聊里返回可点击的任务卡片，并自动浮现群组的**看板**视图。

在浏览器中发送第一条消息。用手机聊天时，单行文字和发送按钮在同一行。手动换行或文字自动折行后，输入框会在按钮上方展开。删回一行时，输入框就会收起。

也可以通过 CLI 发送：

```bash
neha chat send "Hello! Summarize what you can do."
```

为特定角色（例如调研员或开发者）创建专用 Bot：

- **在浏览器中**：点击侧栏顶部的 **+ → 新建 Bot**，或按 `Cmd/Ctrl+Alt+N`。填好名称，点击**创建 Bot** 即可进入聊天。你还可以填写简介、展开**指令**说明工作方式，或在有其他电脑可选时指定**电脑**。不选时，Bot 使用默认电脑。如果 Space 没有默认模型，表单会显示这个 Bot 将使用的个人模型。
- **从 CLI**：

  ```bash
  neha bot create Scout --description "Research and release notes"
  BOT_ID=$(neha bot list | awk '$2 == "Scout" {print $1; exit}')
  neha chat send --bot "$BOT_ID" "Check the files in your workspace."
  ```

点击名称旁的头像即可更换。六种风格各自保留调整，来回切换不会丢失。点击**撤销**或按 `Cmd/Ctrl+Z` 可退回上一步。点击**完成**应用新头像，直接关闭则保留原来的头像。

如果已有 `.neha-bot` 文件或公开链接，点击表单底部的**从模板创建**。哪些内容会一起复制，见 [Bot 模板](../bot-templates.md#import-a-template)。

每个 Bot 在其电脑的工作目录下拥有独立文件夹。Bot 一次只处理一个请求。在它忙碌期间发出的消息会并入当前工作，除非你在**设置 → 偏好设置**中选择了**稍后排队**（`neha preference set queue`）。

默认情况下，Bot 工作时，点击空输入框右端的方块即可停止当前工作。输入文字或添加文件后，方块会变成发送箭头。也可以运行 `neha run stop <run-id>` 停止当前工作。

## 在浏览器中管理 Bot

点击聊天顶栏中的 Bot 名称即可打开概览侧栏：

- **活动**展示 Bot 当前的工作、所用电脑以及自动化。所有者填写了描述时，**关于**会在四行以内显示这些文字，可就地展开；没有描述则不显示「关于」。可通过标题或你发出的请求辨认最近的工作，点击条目查看详情。
- 在 Bot 设置中，**用量与运行记录**会打开 Bot 的活动页。**当前运行**显示**状态**、**并行处理**、**电脑**，以及可折叠的**计划**与**工具**详情；**最近运行**先显示六条运行，**加载更多**可展开更多并读取更早的运行；**用量**按**所有保留的运行**、**近 7 天**与**近 30 天**分组显示 Token 用量与费用。点击一条运行可打开处理详情。
- 有多项工作同时进行时，概览会显示带待处理、处理中与排队中计数的**正在做的事**卡片；点击卡片、输入框上方的排队行，或活动页**当前运行**区域中的**进行中**行，即可打开进行中列表。列表按待处理、处理中与排队中分组，点击任意一行可前往对应对话、话题或过程。
- **资料库**收录 Bot 发给你的页面和文件，置顶项排在最前面。找自己上传的文件，请用[搜索](#搜索记录)。
- Bot 的头像、名称和描述是阅读入口：点击头像会进入 Bot 设置并打开更换头像弹窗，点击名称旁的铅笔会进入 Bot 设置并直接展开名称与描述编辑区。过长的名称在行内截断，完整名称始终可以在 Bot 设置中读到。
- **Bot 设置**允许 Bot 所有者编辑同样的名称与描述、**工作指令**、**记忆**、**自动化**、**模型**、**语音**、接收该 Bot 的**通知**、群组回复方式，以及**工具与凭证 / 工具与审批**（电脑、MCP 工具、凭证与审批规则）。所有者的**分享**入口位于身份行右端，共享给你的 Bot 则在设置中只读显示**谁能使用**。**语音**是本浏览器朗读该 Bot 回复的偏好，不是 Bot 设置，仅保存在这台设备。

你也可以在 Bot 设置中通过**分享副本**（或通过 `neha bot template export` 与 `neha bot import`）将 Bot 配置导出为 `.neha-bot` 模板进行离线分享（不含凭证与个人笔记）。

## 让 Bot 在本地电脑上工作

Neha 桌面版会自动配对运行本地 Space 的这台电脑。要添加另一台电脑，打开**设置 → 电脑**，选择**添加自己的电脑**或 **+**。在要添加的电脑上打开 Neha 桌面版，登录同一个 Space，确认**添加这台电脑**。服务器可以使用[命令行配对](../computer.md#pair-another-machine)。在设置中配对不会自动授权给已有的 Bot；配对后可在电脑详情中**选择 Bot**。

在 Linux 上，运行以下命令与本机的 Space 配对，然后保持终端打开：

```bash
neha computer pair
neha computer run
```

创建一个使用该本地电脑的 Bot：

```bash
neha bot create Runner --computer local
neha chat send --bot Runner "pwd && echo hello > hello.txt"
```

由于本地电脑直接以你的操作系统用户身份执行命令，它默认以**首次确认**模式启动，在首次执行操作前会暂停并弹出审批卡片等待确认。请参阅[电脑环境](../computer.md)和[审批机制](../approvals.md)了解如何配置执行策略、SSH 电脑以及基于容器的托管电脑。

## 发送和查看文件

可将最多 10 个文件（单个不超过 100 MB）拖放到任意聊天中，或通过 CLI 添加文件：

```bash
printf 'remember the milk\n' > notes.txt
neha chat send --file notes.txt "Summarize the attached file."
```

图片和音频可在浏览器中直接预览或播放，PDF 会在应用内预览弹窗中打开；其他文件类型提供一键下载按钮。在 CLI 中，可用 `neha chat files` 列出聊天文件，用 `neha file get <file-id>` 下载。详见[收发文件](../files.md)。

## 搜索记录

按 `Cmd/Ctrl+K` 或点击侧栏中的**搜索**。你可以直接打开最近访问过的 Bot、群组或看板，也可以输入关键词，查找消息、文件名、页面标题或画布内容。Bot、群组和看板也可以按名称查找。

用方向键和回车打开结果或展开较长的分组。如果消息正文和文件名都包含关键词，你能在消息和文件两组里分别找到它们。同组的多条结果都来自同一聊天、同一作者时，来源会显示在分组标题旁。如果还在同一分钟内发出，时间也只显示一次。群组结果仍会逐条标注来源。

选择**带文件**后，匹配的文件排在前面，后面是正文匹配且带文件的消息。你还可以限定一个 Bot、群组或看板，或选择时间范围。**清除筛选**会保留关键词。

从 CLI 搜索：

```bash
neha search budget
neha search release --kind page --since 2026-01-01T00:00:00Z
```

其他用户的聊天、凭证库密钥以及 Bot 记忆永远不会出现在搜索结果中。

## 键盘快捷键

| 快捷键 | 操作 |
| --- | --- |
| `Cmd/Ctrl+K` | 打开搜索 |
| `Cmd/Ctrl+Alt+N` | 新建 Bot |
| `Cmd/Ctrl+1`–`9` | 切换到侧栏第 N 个会话 |
| `Alt+↑` / `Alt+↓` | 切换到侧栏上一个或下一个会话 |
| `Cmd/Ctrl+D` | 输入框为空时启动语音输入 |
| `Escape` | 关闭当前浮层或弹窗 |

## 邀请协作者与共享 Bot

如需在同一个 Space 中协作：

1. 在**设置 → 成员与邀请**中创建邀请（或在 CLI 中运行 `neha invitation create --for "Alice"`）。
2. 将一次性邀请链接或二维码分享给对方（有效期 7 天）。
3. 要共享你拥有的 Bot，可打开 **Bot 设置**并点击名称行右端的**分享**按钮，或运行 `neha bot share "$BOT_ID" --everyone`。每位成员都会拥有自己与该共享 Bot 的独立聊天。

详见[与他人共享 Space](../users.md)、[群组协作](groups.md)与[看板与任务](boards.md)。

## 通过网络远程连接

如需从手机或另一台笔记本电脑访问本地 Space，可使用直连访问、自托管中继、Tailscale Serve 或反向代理——详见[从手机或其他电脑远程访问本地 Space](remote-access.md)。

如需在自有域名上通过 Caddy 或 Nginx 长期托管 Space，请参阅[绑定域名对外提供服务](../deploying.md)或[容器化部署](../container.md)。

## 延伸阅读

- [观看与控制 Bot 屏幕](../screen.md) — 实时观看操作过程并随时控制屏幕。
- [自动化](../automations.md) — 配置周期性任务与命令监听。
- [凭证库](../vault.md) — 安全地向 Bot 授权凭证，同时避免密钥暴露给模型。
- [聊天渠道](channels.md) — 在微信或 Telegram 中与你的 Bot 对话。
- [升级与回滚](../upgrading.md) — 安全完成备份、校验、升级与回滚。
