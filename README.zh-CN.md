# Neha

[English](README.md) | [简体中文](README.zh-CN.md)

*Neha 在此。*

Neha 是一款面向日常工作与真实电脑环境的开源、可自托管 AI 助手。你可以在自己的电脑上本地运行，也可以为自己和团队自托管部署，并自由接入自己的模型提供商。它的 Bot 运行在真实电脑环境中——隔离容器、你自己的桌面电脑或 SSH 主机——能把繁杂任务转化为手机和桌面端都一目了然的交互式卡片与页面，在你离开时持续工作，并在需要审批或拍板时自动暂停等你确认。

[快速开始](#快速开始) · [核心亮点](#为什么选择-neha) · [界面预览](#实际效果) · [工作原理](#工作原理) · [支持平台](#支持平台) · [隐私与安全](#隐私与安全) · [文档导航](#文档导航) · [产品愿景](specs/VISION.md)

![Neha 移动端展示自定义购物对比卡片与一键邮件回复确认卡片](docs/assets/zh-CN/mobile-cards.webp)

## 为什么选择 Neha

- **专为移动端与桌面端打造的交互卡片与页面**：告别冗长难读的纯文字墙——Bot 直接在聊天中输出结构化行内卡片（核心指标、切换标签、评分进度条与一键动作）以及可分享的交互式页面，手机单手几秒即可读完并拍板。
- **真实电脑与实时接管**：Bot 可在隔离的托管电脑（Hosted Computer）、你的本地电脑或 SSH 主机中执行终端命令、读写文件、操作浏览器与原生应用、运行编程工具（如 Codex 或 `pi`）。你可以随时实时观看 Bot 屏幕并接管控制。
- **持续在线，守住人工护栏**：Bot 跨会话保留记忆，在后台按计划运行自动化任务与命令监听，交付文件与交互式页面，并在触及敏感操作时通过审批、提问或凭证请求卡片暂停等待你确认。
- **凭证库将密钥隔离在模型上下文之外**：把密码、API 密钥与个人信息保存在 Space 的凭证库中。密钥仅在获批的工具执行时注入，并从模型可见的全部输出中自动脱敏。
- **个人上手，按需协作**：默认从你与主 Bot 的一对一聊天开始；当工作涉及同事或并行任务时，平滑扩展到共享群聊、看板、任务与共享 Bot。
- **自带模型、工具与聊天渠道**：支持主流模型提供商、自定义 OpenAI 兼容或 Anthropic 接口以及本地模型；支持通过 MCP 服务器、技能与插件扩展能力，支持离线导出与导入 Bot 模板，并可通过网页端、桌面端、Android、CLI、微信或 Telegram 随时与 Bot 对话。
- **随时随地连接你的电脑**：通过局域网加密直连访问（Direct Access）配对手机或笔记本，或经由自托管中继（Relay）、Tailscale Serve 或你自己的 HTTPS 反向代理远程连接。
- **完整 CLI 能力与中英双语界面**：浏览器与桌面端的每一项操作都可通过 `neha` CLI 执行，便于脚本化与自动化；界面原生支持简体中文与英文。

## 实际效果

### 行内自定义卡片与交互式页面

让 Bot 对比商品或整理调研结论时，它会在聊天中直接呈现带标签切换与一键操作的精简卡片，并在需要深入查看时并排展开带版本管理与分享能力的[交互页面](docs/zh-CN/pages.md)。

![Neha 桌面端界面：左侧 Bot 列表、中间自定义对比卡片，右侧并排打开交互式飞行降噪耳机精选页面](docs/assets/zh-CN/hero-desktop.webp)

### 邮件草稿审阅与一键拍板

在发送邮件或执行重要操作前，Bot 会给出清爽的草稿摘要卡片和一键确认选项，让你无论在电脑还是手机上都能几秒内拍板。详见[邮件集成](docs/zh-CN/email.md)与[审批机制](docs/approvals.md)。

![邮件助手展示回复陈莎拉的草稿卡片与两项一键发送确认卡片](docs/assets/zh-CN/email-card.webp)

### 团队成员与 Bot 同群协作

将同事与不同职责的 Bot 拉进同一个[群聊](docs/zh-CN/groups.md)。`@` 提及 Bot 即可在独立话题线程中汇总调研或起草内容，同时让全员保持完整上下文。

![产品讨论群聊与右侧展开的用户访谈结构化调研卡片](docs/assets/zh-CN/team-group.webp)

### 自动推进的共享看板

在四泳道[看板](docs/zh-CN/boards.md)上协同推进并行任务。Bot 自动认领并推进就绪任务，需要人工拍板时自动停留在**需要处理**列等你回应。

![Q2 计划四泳道看板，突出显示需要处理列中正在等待回应的决策任务](docs/assets/zh-CN/product-board.webp)

## 工作原理

```mermaid
flowchart LR
  subgraph Clients["客户端"]
    Web["Web / 桌面端 / Android"]
    CLI["neha CLI"]
    IM["微信 / Telegram"]
  end

  subgraph Space["Neha Space（本地或自托管）"]
    Core["聊天 · 群聊 · 看板 · 自动化"]
    Safety["审批 · 记忆 · 凭证库 · 页面"]
  end

  subgraph Execution["电脑环境与模型"]
    Hosted["托管电脑（容器 / 沙箱）"]
    Local["本地电脑（你的设备）"]
    SSH["SSH 电脑"]
    Models["模型提供商 · MCP · 技能"]
  end

  Web --> Space
  CLI --> Space
  IM --> Space
  Space --> Hosted
  Space --> Local
  Space --> SSH
  Space --> Models
```

## 快速开始

前往 [GitHub Releases](https://github.com/suraciii/neha/releases) 下载对应平台的发布包，或使用 Docker Compose 在服务器上自托管部署。

### 桌面端与移动端

- **macOS**（Apple Silicon 与 Intel）：下载 `Neha-<version>-mac-arm64.dmg` 或 `Neha-<version>-mac-x64.dmg`，首次启动选择**在这台电脑上开始**即可运行本地 Space，或选择**连接到远程 Neha** 加入已有 Space。详见[桌面端使用指南](docs/zh-CN/desktop.md)。
- **Windows**：下载 `Neha-Setup-<version>.exe`，同样支持本地 Space 或远程连接。详见[桌面端使用指南](docs/zh-CN/desktop.md)。
- **Android**：安装 `Neha-<version>-release.apk`，扫描 Space 二维码即可配对连接。详见[Android 使用指南](docs/zh-CN/android.md)。

### Linux 单文件二进制

```bash
tar -xzf neha-v<version>-linux-x86_64.tar.gz
cd neha-<version>-linux-x86_64
NEHA_HOME="$HOME/.local/state/neha" ./neha serve
```

打开启动日志中打印的一次性 `Setup:` 链接，创建账号并接入模型提供商。

### 服务器自托管（Docker Compose）

一键部署带自动 HTTPS（Caddy）、PostgreSQL 与容器隔离托管电脑的常驻 Space：

```bash
git clone https://github.com/suraciii/neha.git
cd neha/deploy
cp .env.example .env
# 填写 NEHA_DOMAIN、NEHA_HOST_DATA_DIR、NEHA_SUPERVISOR_TOKEN 和 NEHA_POSTGRES_PASSWORD
docker compose pull && docker compose up -d
```

然后执行 `docker compose logs space` 获取一次性初始化链接。完整部署路径、发布通道与 [Kubernetes 集群部署](docs/cluster.md) 见[安装指南](docs/zh-CN/install.md)。

### 校验下载包

每个发布压缩包、桌面安装包与 Android APK 都附带 GitHub 构建来源证明（Linux 压缩包同时附带 `.sha256` 校验文件）：

```bash
sha256sum -c neha-v<version>-linux-x86_64.tar.gz.sha256
gh attestation verify neha-v<version>-linux-x86_64.tar.gz --repo suraciii/neha
```

## 支持平台

| 平台 | 分发形式 | 支持级别 | 适用场景 |
| --- | --- | --- | --- |
| Linux (`x86_64`, `aarch64`) | Docker 镜像、`.tar.gz` 压缩包、Kubernetes | 正式支持 | 常驻服务器、本地 Space、CLI 与无界面本地电脑 |
| Web (PWA) | 由每个 Space 直接提供 | 正式支持 | 桌面与手机浏览器、Web Push 推送通知 |
| CLI (`neha`) | 随 Linux 压缩包及源码构建提供 | 正式支持 | 脚本编排、终端工作流与远程机器配对 |
| Android | 签名 `.apk`（含应用内更新） | 正式支持 | 连接本地或托管 Space，支持 UnifiedPush 通知 |
| macOS (`arm64`, `x64`) | `.dmg` / `.zip` 桌面应用 | 实验性 | 本地 Space、桌面客户端与本地电脑 |
| Windows (`x64`) | `.exe` 桌面安装包 | 实验性 | 本地 Space、桌面客户端与本地电脑 |

**正式支持**为主要发布目标；**实验性**平台同样随版本发布并在 CI 中构建，具体注意事项见[安装指南](docs/zh-CN/install.md)。

## 隐私与安全

Neha 不采集任何遥测数据、使用统计或崩溃报告。仅在你显式配置或开启相应功能时才会发起对外网络连接。完整外联清单及关闭方式见[隐私说明](docs/zh-CN/install.md#隐私说明)。

我们明确公开真实的安全边界而非模糊承诺：托管电脑采用容器或沙箱隔离而非虚拟机，共享同一台电脑的多个 Bot 共用其工作目录，本地电脑在获得明确授权后以你的操作系统用户权限运行，凭证库负责把密钥挡在模型上下文之外而非防御已被攻破的宿主机。完整威胁模型、公网加固清单与安全漏洞私密上报方式见 [SECURITY.md](SECURITY.md)。

## 文档导航

- [安装指南](docs/zh-CN/install.md) — 对比各部署方式、发布通道、下载校验、隐私说明与已知限制。
- [快速上手](docs/zh-CN/quickstart.md) — 几分钟内启动 Space、接入模型提供商并与你的主 Bot 完成首次协作。
- [桌面端使用指南](docs/zh-CN/desktop.md) — 在 macOS 与 Windows 上运行本地 Space、切换 Space 与配置远程访问。
- [Android 使用指南](docs/zh-CN/android.md) — 安装 APK、扫码或直连配对以及配置 UnifiedPush 推送。
- [完整文档目录](docs/zh-CN/README.md) — 全部用户指南、集成手册与运维文档（含中英文索引）。
- [产品契约（Specs）](specs/) 与 [领域术语表](CONTEXT.md) — 产品愿景、系统契约与统一领域术语（英文）。

## 社区与支持

- **功能建议与讨论**：提交 [Feature request](https://github.com/suraciii/neha/issues/new?template=feature_request.yml) 或浏览 [GitHub Issues](https://github.com/suraciii/neha/issues)。
- **问题反馈**：提交 [Bug report](https://github.com/suraciii/neha/issues/new?template=bug_report.yml)（反馈服务端问题时建议附上 `neha diagnostics` 输出，它会自动脱敏隐私内容）。
- **安全漏洞**：通过 [GitHub Security Advisories](https://github.com/suraciii/neha/security/advisories/new) 私密上报。
- **版本更新记录**：查看 [CHANGELOG.md](CHANGELOG.md) 与 [GitHub Releases](https://github.com/suraciii/neha/releases)。
- **行为准则**：阅读 [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md)。

## 参与开发

仓库目录概览：

- `crates/` — Rust 工作区（服务端、Bot 运行时、电脑守护进程、CLI、中继服务、P2P 桥接）
- `ui/` — Web 客户端（SolidJS、TypeScript），由 Space 直接提供
- `apps/` — 桌面端（Electron）与 Android 客户端外壳
- `deploy/` — Docker Compose 与 Kubernetes 部署清单

从源码构建并安装：

```bash
just doctor
just install
NEHA_HOME="$HOME/.local/state/neha" neha serve
```

运行 `just ci` 执行完整校验。提交 PR 前请阅读 [构建与验证（英文）](docs/building.md) 与 [CONTRIBUTING.md](CONTRIBUTING.md)。如发现中文文档翻译可改进之处，欢迎提交 Pull Request。

## 开源协议

Neha 采用 [GNU General Public License v3.0](LICENSE)（`GPL-3.0-only`）协议开源。
