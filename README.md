<div align="center">

<img src="ui/public/icons/icon-512.png" alt="Neha" width="72" />

# Neha

**有 Neha 在**

[![Release](https://img.shields.io/github/v/release/suraciii/neha?include_prereleases&style=flat&label=Release&labelColor=525252&color=1f1f1f)](https://github.com/suraciii/neha/releases)
[![License: GPL-3.0](https://img.shields.io/badge/License-GPL--3.0-1f1f1f?style=flat&labelColor=525252)](LICENSE)
[![Clients](https://img.shields.io/badge/Clients-Web%20%C2%B7%20Desktop%20%C2%B7%20Android%20%C2%B7%20CLI-1f1f1f?style=flat&labelColor=525252)](#支持平台)

**简体中文** · [English](README.en.md)

Neha 是开源、可自托管的 AI 助手，运行在你自己的电脑或服务器上，使用你自己的模型。它不只回答问题：Bot 会把结果做成能点、能看的卡片和页面，也能直接操作你的电脑，把事情做完。

[使用示例](#使用示例) · [主要特性](#主要特性) · [快速开始](#快速开始) · [工作原理](#工作原理) · [隐私与安全](#隐私与安全) · [文档](docs/zh-CN/README.md) · [愿景](specs/VISION.md)

</div>

![Neha 手机端画面：左侧为可切换对比的降噪耳机卡片，右侧为带选项的邮件回复草稿](docs/assets/zh-CN/mobile-cards.webp)

## 使用示例

### 生成式界面（GenUI）：能点的回答

Bot 不只回一段文字。它可以按你的问题把结果做成界面：

- **卡片**：指标、对比、标签页、进度和可折叠详情；按钮可以复制内容、把后续问题填回输入框、打开链接或跳到对应设置。
- **页面**：完整的多区块报告，有版本记录，可以分享、导出 HTML 或打印/另存为 PDF、全屏演示，也能停靠在聊天旁边对照阅读。
- **图表**：流程图和数据图表直接画在聊天、卡片或画布里。
- **动态视图**：在 **设置 → 实验性功能** 中开启后，Bot 还能在聊天里生成可操作的图表和小工具。

![Neha 桌面端画面：左侧聊天中为降噪耳机对比卡片，右侧并排打开了对应的飞行降噪耳机精选页面](docs/assets/zh-CN/hero-desktop.webp)

可以这样说：「把这份表格做成能筛选、能点开的报告。」

### 真实电脑

Bot 在隔离的托管电脑、你自己的本地电脑或 SSH 电脑上运行命令、读写文件和使用浏览器，也能调用 Claude Code、Codex、`pi` 等编程智能体；在由 Worker 承载的托管电脑上还可以使用桌面软件。开启实验性的本地应用控制后，Bot 还能直接操作你电脑上的桌面应用。你可以实时观看它的屏幕，并在支持时控制屏幕；触及发送邮件、付款等边界操作时，它会先停下来征求你的同意。

可以这样说：「帮我修好这个仓库的失败测试，跑完再告诉我。」

### 群组协作

将同事和不同的 Bot 加入同一个[群组](docs/zh-CN/groups.md)，在话题中 `@` 指定的 Bot 查资料或起草内容，过程与上下文对群组成员可见。

![产品讨论群组对话，右侧话题中展示了整理好的用户访谈要点卡片](docs/assets/zh-CN/team-group.webp)

可以这样说：「把这次用户访谈整理成卡片，发到产品讨论群。」

### 看板

当事务拆分为多条并行主线时，可以使用四列[看板](docs/zh-CN/boards.md)管理。Bot 会自动认领就绪的任务，遇到需要确认的事项时停在 **需要处理** 列中等待处理。

![Q2 计划四列看板，其中一项等待用户确认的任务高亮显示](docs/assets/zh-CN/product-board.webp)

可以这样说：「把 Q2 计划拆成任务，让调研助手和邮件助手并行推进。」

## 主要特性

- **生成式界面（GenUI）**：卡片、页面、图表与动态视图（实验性）把结果直接做成能看、能点的界面；页面有版本、可分享、可导出，卡片上的按钮能复制内容、把后续问题填回输入框或打开链接。
- **真实电脑与屏幕控制**：Bot 可在隔离的托管电脑、你自己的本地电脑或 SSH 电脑上运行命令、读写文件和使用浏览器，在由 Worker 承载的托管电脑上还可使用桌面软件，并调用 Claude Code、Codex、`pi` 等编程智能体；你可以实时[观看 Bot 的屏幕并在支持时控制](docs/screen.md)。
- **记忆、自动化与审批**：Bot 会在不同对话间保留记忆，支持后台按日程运行的自动化与命令监听；触及发送[邮件](docs/zh-CN/email.md)等边界操作时，会发起[审批](docs/approvals.md)、提问或凭证请求。
- **凭证库隔离**：账号密码、API 密钥与个人资料保存在 Space [凭证库](docs/vault.md)中，仅在经允许的工具执行时注入，返回给模型前自动脱敏。
- **个人与团队**：默认从与主 Bot 的一对一聊天开始；需要多人协作或并行推进时，可扩展至[群组](docs/zh-CN/groups.md)、[看板](docs/zh-CN/boards.md)、任务与共享 Bot，或通过 `.neha-bot` [Bot 模板](docs/bot-templates.md)离线与公开链接分享。
- **模型与扩展**：支持主流模型提供商、自定义 OpenAI 兼容或 Anthropic 接口及本地模型；可通过 MCP 服务器、技能与插件扩展能力。
- **多端与远程访问**：提供 Web、桌面端、[Android](docs/zh-CN/android.md)、面向脚本与终端工作流的 `neha` CLI，以及[微信与 Telegram](docs/zh-CN/channels.md) 接入；支持局域网与 Tailscale 加密直连、自建中继、Tailscale Serve 或自有 HTTPS 反代，界面原生支持简体中文与英文。

## 快速开始

本机体验可下载桌面端（目前为实验性版本）或 Linux 压缩包；手机可安装 Android 应用，连接本地或托管 Space。需要常驻运行并从手机远程连接时，推荐使用 Docker Compose 部署。正式版构建产物发布在 [GitHub Releases](https://github.com/suraciii/neha/releases)，Nightly 构建与发布通道见[安装指南](docs/zh-CN/install.md#发布通道)。

### 通过 AI 智能体了解 Neha

将下面的提示词粘贴给你的 AI 智能体：

> 阅读 `https://raw.githubusercontent.com/suraciii/neha/main/llms.txt`，向我介绍 Neha。

### 桌面端与 Android

- **macOS**（Apple Silicon，实验性）：下载 `Neha-<version>-mac-arm64.dmg`。打开后选择 **在这台电脑上开始** 启动本地 Space，或选择 **连接到远程 Neha** 加入已有 Space。详见[桌面端使用指南](docs/zh-CN/desktop.md)。
- **Windows**（实验性）：下载 `Neha-Setup-<version>.exe`，支持启动本地 Space 或连接已有 Space。详见[桌面端使用指南](docs/zh-CN/desktop.md)。
- **Android**：安装 `Neha-<version>-release.apk`，扫描 Space 二维码即可连接。详见[Android 使用指南](docs/zh-CN/android.md)。

### Linux 压缩包

```bash
VERSION=2027.1.0
tar -xzf "neha-v${VERSION}-linux-x86_64.tar.gz"
cd "neha-${VERSION}-linux-x86_64"
NEHA_HOME="$HOME/.local/state/neha" ./neha serve
```

ARM64 设备可下载对应的 `neha-v<version>-linux-aarch64.tar.gz`。压缩包内含 `neha` 与内置 Web 客户端。打开启动时打印的一次性 `Setup:` 链接，创建所有者账号并连接模型提供商后即可开始使用。

### 自托管服务端（Docker Compose）

在服务器上运行常驻 Space，包含 HTTPS（Caddy）、PostgreSQL 与隔离的托管电脑：

```bash
git clone https://github.com/suraciii/neha.git
cd neha/deploy
cp .env.example .env
# 填写 NEHA_DOMAIN、NEHA_HOST_DATA_DIR、NEHA_SUPERVISOR_TOKEN 与 NEHA_POSTGRES_PASSWORD
docker compose pull && docker compose up -d
docker compose exec space neha deployment doctor --json
docker compose exec space neha deployment setup-url
```

打开 `neha deployment setup-url` 返回的一次性初始化链接，创建所有者账号并连接模型提供商。若宿主机已有其他反向代理或负载均衡占用 80/443 端口，请在首次启动前改用 `docker compose -f compose.yml -f compose.external-proxy.yml up -d`，并在 `.env` 中设置 `NEHA_TRUSTED_PROXIES`；不要直接修改 `compose.yml`。完整安装说明、发布通道与 [Kubernetes 部署](docs/cluster.md)见[安装指南](docs/zh-CN/install.md)。

### 校验下载文件

每个发布的二进制压缩包、桌面安装程序与 APK 均附带 GitHub 构建来源证明（Linux 压缩包另附 `.sha256` 校验文件）：

```bash
VERSION=2027.1.0
sha256sum -c "neha-v${VERSION}-linux-x86_64.tar.gz.sha256"
gh attestation verify "neha-v${VERSION}-linux-x86_64.tar.gz" --repo suraciii/neha
```

## 工作原理

```mermaid
flowchart LR
  subgraph Clients["客户端"]
    Web["Web / 桌面端 / Android"]
    CLI["neha CLI"]
    IM["微信 / Telegram"]
  end

  subgraph Space["Neha Space（本地或自托管）"]
    Core["聊天 · 群组 · 看板 · 自动化"]
    Safety["卡片 · 页面 · 审批 · 记忆 · 凭证库"]
  end

  subgraph Execution["电脑与模型"]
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

## 支持平台

| 平台 | 分发形式 | 状态 | 适用场景 |
| --- | --- | --- | --- |
| Linux (`x86_64`, `aarch64`) | Docker 镜像、`.tar.gz` 压缩包、Kubernetes | 正式支持 | 常驻服务器、本地 Space、CLI 与无头本地电脑 |
| Web (PWA) | 由每个 Space 直接提供 | 正式支持 | 桌面与手机浏览器、Web Push 通知 |
| CLI (`neha`) | 随 Linux、macOS、Windows 压缩包与源码构建提供 | 正式支持 | 脚本自动化、终端工作流与远程机器配对 |
| Android | 已签名的 `.apk`（含应用内更新） | 正式支持 | 连接本地或托管 Space；Hosted Space 内置 Push Relay，本地与直连可用自定义 Push Relay 或 UnifiedPush |
| macOS (`arm64`) | `.dmg` / `.zip` 桌面应用 | 实验性 | 本地 Space、桌面客户端与本地电脑 |
| Windows (`x64`) | `.exe` 桌面安装程序 | 实验性 | 本地 Space、桌面客户端与本地电脑 |

「正式支持」平台是主要发布目标；「实验性」平台同样随发布提供并在 CI 中构建，但可能存在特定平台的注意事项，详见[安装指南](docs/zh-CN/install.md)。

## 隐私与安全

Neha 不收集任何遥测、使用分析或崩溃报告。它只发起运行所需或你配置的出站连接：打包的桌面端与 Android 应用默认检查更新，模型目录默认每 24 小时刷新一次。所有出站连接清单及关闭方式见[隐私说明](docs/zh-CN/install.md#隐私说明)。

Neha 的安全边界明确如下：托管电脑运行在容器或沙箱中而非虚拟机；同一台电脑上的 Bot 各有自己的工作目录，但可以互相读写文件；本地电脑在经你明确同意后以当前操作系统用户身份运行；凭证库用于防止凭证值进入模型上下文，并不能替代主机本身的安全防护。完整的威胁模型、公网加固清单与私密漏洞报告方式请阅读 [SECURITY.md](SECURITY.md)。

## 文档

- [安装指南](docs/zh-CN/install.md) — 部署方式对比、发布通道、下载校验、隐私说明与已知限制。
- [快速上手](docs/zh-CN/quickstart.md) — 启动 Space、接入模型提供商并开始使用你的第一个 Bot。
- [卡片、页面与动态视图](docs/zh-CN/pages.md) — 让 Bot 生成可交互的结果，预览、分享与导出。
- [桌面端使用指南](docs/zh-CN/desktop.md) — 在 macOS 与 Windows 上运行本地 Space、切换 Space 与配置远程访问。
- [Android 使用指南](docs/zh-CN/android.md) — 安装 APK、通过二维码或直连访问配对以及配置推送通知。
- [全部文档索引](docs/zh-CN/README.md) — 完整的用户、集成与运维文档目录（含中英文索引）。
- [产品规范](specs/)与[领域语言](CONTEXT.md) — 产品愿景、核心契约与统一术语（英文）。

## 社区与支持

- **问题与想法**：提交[功能建议](https://github.com/suraciii/neha/issues/new?template=feature_request.yml)或浏览 [GitHub Issues](https://github.com/suraciii/neha/issues)。
- **缺陷反馈**：提交[问题报告](https://github.com/suraciii/neha/issues/new?template=bug_report.yml)（反馈服务端问题时可附上 `neha diagnostics` 输出，它会自动剔除隐私内容；排查某次运行或聊天可用 `neha diag run` 或 `neha diag chat`）。
- **安全漏洞**：通过 [GitHub Security Advisories](https://github.com/suraciii/neha/security/advisories/new) 私密报告。
- **更新记录**：查看 [CHANGELOG.zh-CN.md](CHANGELOG.zh-CN.md)（[English](CHANGELOG.md)）与 [GitHub Releases](https://github.com/suraciii/neha/releases)。
- **行为准则**：阅读 [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md)。

## 参与开发

仓库结构：

- `crates/` — Rust 工作区（服务端、Bot 运行时、电脑守护进程、CLI、中继、P2P 桥接）
- `ui/` — Web 客户端（SolidJS、TypeScript），由 Space 直接提供服务
- `apps/` — 桌面端（Electron）与 Android 客户端外壳
- `deploy/` — Docker Compose 与 Kubernetes 部署清单

从源码构建并安装：

```bash
just doctor
just install
NEHA_HOME="$HOME/.local/state/neha" neha serve
```

运行 `just ci` 执行完整验证套件。提交 Pull Request 前请先阅读[构建与验证（英文）](docs/building.md)及 [CONTRIBUTING.md](CONTRIBUTING.md)。

## 许可证

Neha 基于 [GNU General Public License v3.0](LICENSE)（`GPL-3.0-only`）开源。
