# Neha

[English](README.md) | [简体中文](README.zh-CN.md)

[![CI](https://github.com/suraciii/neha/actions/workflows/ci.yml/badge.svg)](https://github.com/suraciii/neha/actions/workflows/ci.yml)
[![License: GPL-3.0](https://img.shields.io/badge/license-GPL--3.0-blue.svg)](LICENSE)

*有 Neha 在。*

开源的 Grok Bot 替代方案。既可以在自己电脑上纯本地运行，也可以自托管给团队使用——自带模型与电脑、在手机或微信里继续工作，并把你的 Bot 分享给他人。

[快速开始](#快速开始) · [核心特点](#核心特点) · [实际效果](#实际效果) · [工作原理](#工作原理) · [支持平台](#支持平台) · [隐私与安全](#隐私与安全) · [文档导航](#文档导航) · [产品愿景](specs/VISION.md)

![Neha 移动端展示自定义购物对比卡片与一键邮件回复确认卡片](docs/assets/zh-CN/mobile-cards.webp)

## 核心特点

- **纯本地或自托管**：在个人电脑上零配置单机运行，也可以用 Docker Compose 或 Kubernetes 自托管部署给团队。
- **自带模型与电脑**：自由接入主流、自定义或本地模型提供商，让 Bot 在容器沙箱、你的本地电脑或 SSH 主机上工作，并可随时[实时观看并接管屏幕](docs/screen.md)。
- **手机随时接着干**：[Android 应用](docs/zh-CN/android.md)可在局域网或 Tailscale 下直连本机；外出时也可通过 Tailscale Serve、自托管中继或自有域名，从手机应用或浏览器继续处理。
- **微信与 Telegram 直接对话**：不用切换应用，直接在[微信或 Telegram](docs/zh-CN/channels.md) 里找 Bot 干活、接收结果并确认审批。
- **把 Bot 分享给他人**：从个人一对一聊天起步，按需扩展到共享[群聊](docs/zh-CN/groups.md)与[看板](docs/zh-CN/boards.md)，或通过离线文件与公开链接分享脱敏的 `.neha-bot` [Bot 模板](docs/bot-templates.md)。
- **交互卡片、页面与安全护栏**：用一目了然的卡片和带版本管理的[交互页面](docs/zh-CN/pages.md)替代长文字墙；支持[语音](docs/voice.md)、Office 文档、MCP 服务器、技能与插件；密钥保存在[凭证库](docs/vault.md)中不进模型上下文，不可逆操作先经你确认。
- **完整 CLI 能力与中英双语界面**：Web 与桌面端的每项操作均可通过 `neha` CLI 执行，便于脚本化与自动化；界面原生支持简体中文与英文。

## 实际效果

| 行内自定义卡片与交互页面 | 邮件草稿审阅与一键拍板 |
| --- | --- |
| 对话里直接呈现带标签切换与一键动作的卡片，需要深入时并排打开完整[交互页面](docs/zh-CN/pages.md)。 ![Neha 桌面端界面：左侧 Bot 列表、中间自定义对比卡片，右侧并排打开交互式飞行降噪耳机精选页面](docs/assets/zh-CN/hero-desktop.webp) | 发信或执行重要操作前先呈现清晰草稿与一键确认选项（[邮件集成](docs/zh-CN/email.md)、[审批机制](docs/approvals.md)）。 ![邮件助手展示回复陈莎拉的草稿卡片与两项一键发送确认卡片](docs/assets/zh-CN/email-card.webp) |

| 团队成员与 Bot 同群协作 | 自动推进的四泳道看板 |
| --- | --- |
| 在共享[群聊](docs/zh-CN/groups.md)中 `@` 提及 Bot，在独立话题内输出结构化调研卡片。 ![产品讨论群聊与右侧展开的用户访谈结构化调研卡片](docs/assets/zh-CN/team-group.webp) | Bot 在[看板](docs/zh-CN/boards.md)上自动推进就绪任务，需要拍板时自动停留在**需要处理**列等你回应。 ![Q2 计划四泳道看板，突出显示需要处理列中正在等待回应的决策任务](docs/assets/zh-CN/product-board.webp) |

## 快速开始

前往 [GitHub Releases](https://github.com/suraciii/neha/releases) 下载发布包、使用 Docker Compose 在服务器自托管部署、从源码构建，或让你的 AI Agent 为你介绍 Neha。

### 通过 AI Agent 了解 Neha

将下面的提示词粘贴给你的 AI Agent：

> 阅读 `https://raw.githubusercontent.com/suraciii/neha/main/llms.txt`，向我介绍 Neha。

### 桌面端与 Android

- **macOS**（Apple Silicon 与 Intel）：下载 `Neha-<version>-mac-arm64.dmg` 或 `Neha-<version>-mac-x64.dmg`，首次启动选择**在这台电脑上开始**即可运行本地 Space，或选择**连接到远程 Neha** 加入已有 Space。详见[桌面端使用指南](docs/zh-CN/desktop.md)。
- **Windows**：下载 `Neha-Setup-<version>.exe`，同样支持本地 Space 或远程连接。详见[桌面端使用指南](docs/zh-CN/desktop.md)。
- **Android**：安装 `Neha-<version>-release.apk`，扫描 Space 二维码即可配对连接。详见[Android 使用指南](docs/zh-CN/android.md)。

### Linux 单文件二进制

```bash
VERSION=2026.12.0
tar -xzf "neha-v${VERSION}-linux-x86_64.tar.gz"
cd "neha-${VERSION}-linux-x86_64"
NEHA_HOME="$HOME/.local/state/neha" ./neha serve
```

打开启动日志中打印的一次性 `Setup:` 链接，创建账号并接入模型提供商。

### 服务器自托管（Docker Compose）

部署带自动 HTTPS（Caddy）、PostgreSQL 与容器隔离托管电脑的常驻 Space：

```bash
git clone https://github.com/suraciii/neha.git
cd neha/deploy
cp .env.example .env
# 填写 NEHA_DOMAIN、NEHA_HOST_DATA_DIR、NEHA_SUPERVISOR_TOKEN 和 NEHA_POSTGRES_PASSWORD
docker compose pull && docker compose up -d
docker compose exec space neha deployment doctor --json
docker compose exec space neha deployment setup-url
```

打开 `neha deployment setup-url` 返回的一次性初始化链接创建 Owner 账号并接入模型提供商。若宿主机已有其他反向代理或负载均衡占用 80/443 端口，请叠加 `deploy/compose.external-proxy.yml` 而非手改 `compose.yml`。完整部署路径、发布通道与 [Kubernetes 集群部署](docs/cluster.md) 见[安装指南](docs/zh-CN/install.md)。

### 从源码构建

编译并将 `neha` 及其 Web 客户端安装到 `~/.local`：

```bash
git clone https://github.com/suraciii/neha.git
cd neha
just doctor && just install
NEHA_HOME="$HOME/.local/state/neha" neha serve
```

完整工具链要求见[构建与验证（英文）](docs/building.md)。

### 校验下载包

每个发布压缩包、桌面安装包与 Android APK 都附带 GitHub 构建来源证明（Linux 压缩包同时附带 `.sha256` 校验文件）：

```bash
VERSION=2026.12.0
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

运行 `just ci` 执行完整校验。提交 PR 前请阅读 [构建与验证（英文）](docs/building.md) 与 [CONTRIBUTING.md](CONTRIBUTING.md)。如发现中文文档翻译可改进之处，欢迎提交 Pull Request。

## 开源协议

Neha 采用 [GNU General Public License v3.0](LICENSE)（`GPL-3.0-only`）协议开源。
