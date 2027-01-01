<div align="center">

<img src="ui/public/icons/icon-512.png" alt="Neha" width="72" />

# Neha

**有 Neha 在**

[![Release](https://img.shields.io/github/v/release/suraciii/neha?include_prereleases&style=flat&label=Release&labelColor=525252&color=1f1f1f)](https://github.com/suraciii/neha/releases)
[![License: GPL-3.0](https://img.shields.io/badge/License-GPL--3.0-1f1f1f?style=flat&labelColor=525252)](LICENSE)
[![Clients](https://img.shields.io/badge/Clients-Web%20%C2%B7%20Desktop%20%C2%B7%20Android%20%C2%B7%20CLI-1f1f1f?style=flat&labelColor=525252)](#快速开始)

**简体中文** · [English](README.en.md)

Neha 是开源、可自托管的 AI 助手，运行在你自己的电脑或服务器上，使用你自己的模型。它不只回答问题：Bot 会把结果做成能点、能看的卡片和页面，也能直接操作你的电脑，把事情做完。

[快速开始](#快速开始) · [文档](docs/zh-CN/README.md) · [愿景](specs/VISION.md)

</div>

![Neha 桌面端画面：左侧聊天中为降噪耳机对比卡片，右侧并排打开了对应的飞行降噪耳机精选页面](docs/assets/zh-CN/hero-desktop.webp)

## 它能做什么

- **生成式界面（GenUI）**：卡片、页面、图表与动态视图（实验性）把结果直接做成能看、能点的界面；页面有版本、可分享、可导出，卡片上的按钮能复制内容、把后续问题填回输入框或打开链接。
- **真实电脑**：Bot 在托管电脑、本地电脑或 SSH 电脑上运行命令、读写文件和使用浏览器，也能调用 Claude Code、Codex、`pi` 等编程智能体；你可以实时观看屏幕，并在支持时控制屏幕。
- **一直在线**：Bot 会在不同对话间保留记忆，支持按日程运行的自动化与命令监听；触及发送邮件、付款等边界操作时，会先征求你的同意。
- **个人与团队**：默认从与主 Bot 的一对一聊天开始；需要多人协作或并行推进时，可扩展到群组、看板、任务与共享 Bot。
- **模型与多端**：支持主流模型提供商、自定义接口与本地模型；可通过 MCP 服务器、技能与插件扩展能力；提供 Web、桌面端、Android、`neha` CLI 以及微信与 Telegram 接入。

可以这样说：

- 「把这份表格做成能筛选、能点开的报告。」
- 「帮我修好这个仓库的失败测试，跑完再告诉我。」
- 「把 Q2 计划拆成任务，让调研助手和邮件助手并行推进。」

## 快速开始

本机体验可下载桌面端（macOS/Windows，实验性）、Android 应用或 Linux 压缩包；需要常驻运行并从手机远程连接时，使用 Docker Compose。完整安装说明、发布通道与下载校验见[安装指南](docs/zh-CN/install.md)。

Linux 压缩包启动：

```bash
VERSION=2027.1.0
tar -xzf "neha-v${VERSION}-linux-x86_64.tar.gz"
cd "neha-${VERSION}-linux-x86_64"
NEHA_HOME="$HOME/.local/state/neha" ./neha serve
```

打开启动时打印的一次性 `Setup:` 链接，创建所有者账号并连接模型提供商即可开始。

## 文档

- [安装指南](docs/zh-CN/install.md) — 部署方式、发布通道、下载校验与已知限制。
- [快速上手](docs/zh-CN/quickstart.md) — 启动 Space、接入模型提供商并开始使用你的第一个 Bot。
- [卡片、页面与动态视图](docs/zh-CN/pages.md) — 生成式界面与动态视图。
- [桌面端](docs/zh-CN/desktop.md)与 [Android](docs/zh-CN/android.md) 使用指南。
- [全部文档索引](docs/zh-CN/README.md)。

## 参与开发

从源码构建并运行：

```bash
just doctor
just install
NEHA_HOME="$HOME/.local/state/neha" neha serve
```

运行 `just ci` 执行完整验证。详见[构建与验证](docs/building.md)与 [CONTRIBUTING.md](CONTRIBUTING.md)；产品规范与领域语言见 [specs/](specs/) 与 [CONTEXT.md](CONTEXT.md)。问题与建议请到 [GitHub Issues](https://github.com/suraciii/neha/issues)；安全漏洞请按 [SECURITY.md](SECURITY.md) 私密报告。

## 许可证

Neha 基于 [GNU General Public License v3.0](LICENSE)（`GPL-3.0-only`）开源。
