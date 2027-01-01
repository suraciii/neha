# 安装 Neha

[English](../install.md) | [简体中文](install.md)

Neha 既可以在你的个人电脑上本地运行，也可以自托管部署到你掌控的服务器上。本指南对比各种安装路径，说明发布通道与下载校验方式，并明确列出 Neha 的隐私策略与已知限制。

每次升级前请先备份数据；备份、校验与回滚步骤见[升级与回滚](../upgrading.md)。

## 选择安装方式

| 方式 | 适用场景 | 支持级别 |
| --- | --- | --- |
| [Docker Compose](#docker-compose) | Linux 服务器（或 Apple Silicon Mac），需要自动 HTTPS、PostgreSQL 与隔离的托管电脑 | 正式支持 |
| [Linux 压缩包](#linux-压缩包) | 不使用 Docker 的 Linux 服务器、单二进制本地运行或安装 `neha` CLI | 正式支持 |
| [Android APK](#android-apk) | 手机或平板连接本地或托管 Space | 正式支持 |
| [macOS 安装包（实验性）](#macos-安装包实验性) | 在 Mac 上运行本地 Space、桌面客户端与本地电脑 | 实验性 |
| [Windows 安装包（实验性）](#windows-安装包实验性) | 在 Windows 电脑上运行本地 Space、桌面客户端与本地电脑 | 实验性 |
| [从源码构建](#从源码构建) | 二次开发、定制构建或源码审计 | — |

多节点 Kubernetes 集群部署见[运行 Neha 集群](../cluster.md)。

## 发布通道

浏览器客户端也会提供安装包：在 Space 的账号菜单中打开「获取应用」，或在 iPhone 上选择「添加到主屏幕」，即可安装桌面应用、Android 应用或浏览器应用本身。自托管的部署也可以直接分发自己的副本，相关设置见英文版 [Serve a Space on a domain](../deploying.md#client-app-downloads)。

[GitHub Releases](https://github.com/suraciii/neha/releases) 是正式版（`YYYY.M.N`，如 `2026.12.3`）的不可变来源。官方客户端从官方 CDN（`https://dl.neha.bot/releases`）读取正式版更新；容器镜像使用不可变正式版标签与滚动 `:latest` 标签。

Beta 预览版（`YYYY.M.N-beta.K`）以 GitHub 预发布（prerelease）形式发布，容器镜像发布到 `:beta`。已有的 Beta 桌面端与 Android 安装包会继续跟随 Beta 通道；两个应用都没有 Beta 开关，因此新安装请使用正式版或 Nightly。离开 Beta 的步骤见[升级与回滚](../upgrading.md#leave-beta-or-nightly)。

Nightly 构建来自 `main`，桌面端版本为 `0.0.<N>-ci.g<sha7>`，并将 `linux/amd64` 容器镜像发布到 `:nightly` 与不可变的 `:nightly-YYYYMMDD-g<sha7>` 标签。Nightly 桌面端从官方 Nightly Feed（`https://dl.neha.bot/nightly/`）更新；未签名的 macOS 构建不会自动更新。Nightly Feed 不提供目录列表：请读取 `https://dl.neha.bot/nightly/` 下的 `latest.yml`（Windows）或 `latest-mac.yml`（macOS），将其中 `path` 或 `files[].url` 指定的安装包文件名拼在同一地址后面下载。未签名或未公证的 macOS 每日构建不发布 `latest-mac.yml`，请改为从 Actions 中最新一次成功的 **Nightly** 工作流运行下载 DMG 构建产物。Linux `x86_64` 压缩包与 Android APK 仍作为 GitHub Actions 构建产物保留 5 天。

Nightly 构建用于测试 `main` 上尚未发布的改动，并停留在 Nightly 通道。如需回到正式版，请安装兼容的正式版或恢复备份。

## 校验下载包

每个发布压缩包、桌面安装包与 Android APK 都附带 GitHub 构建来源证明（attestation）。Linux 压缩包同时附带 `.sha256` 校验文件。

安装前可按如下方式校验下载包：

```bash
sha256sum -c neha-v<version>-linux-x86_64.tar.gz.sha256
gh attestation verify neha-v<version>-linux-x86_64.tar.gz --repo suraciii/neha
```

macOS `.dmg`/`.zip`、Windows `.exe` 与 Android `.apk` 同样可使用 `gh attestation verify <file> --repo suraciii/neha` 进行校验。

## Docker Compose

适用于已安装 Docker Engine、Compose v2、具备公网域名并开放 80 与 443 端口的 Linux 服务器。基础 `compose.yml` 会从 `ghcr.io/suraciii` 拉取已发布的多架构镜像（`linux/amd64` 与 `linux/arm64`）。

1. 从 [GitHub Releases](https://github.com/suraciii/neha/releases) 下载源码压缩包，或克隆仓库并切换到对应发布标签。
2. 进入 `deploy/`，将 `.env.example` 复制为 `.env` 并填写必填项：
   - `NEHA_DOMAIN` — 你的公网域名。
   - `NEHA_HOST_DATA_DIR` — Docker 宿主机上 `deploy/data` 的绝对路径（例如在 `deploy/` 目录内使用 `$(pwd)/data`）。
   - `NEHA_SUPERVISOR_TOKEN` — Space 与 Supervisor API 之间使用的长随机共享密钥。
   - `NEHA_POSTGRES_PASSWORD` — 内置 PostgreSQL 服务使用的 URL 安全长随机密码。
   - `NEHA_IMAGE_TAG` — 正式版填 `latest`，Beta 预览版填 `beta`，每日构建填 `nightly`（仅 `linux/amd64`），或填写具体版本号（如 `2026.12.3`）。
3. 在 `deploy/` 目录下拉取镜像、启动并验收服务栈：

   ```bash
   docker compose pull
   docker compose up -d
   docker compose exec space neha deployment doctor --json
   docker compose exec space neha deployment setup-url
   ```

   如果宿主机已有其他反向代理或负载均衡占用 80 与 443 端口，请叠加 `-f compose.yml -f compose.external-proxy.yml` 而非手改 `compose.yml`，详见[在已有反向代理或负载均衡后运行](container.md#在已有反向代理或负载均衡后运行)。

4. 打开 `neha deployment setup-url` 返回的一次性初始化链接，创建 Space 所有者账号并接入模型提供商。初始化完成前，`doctor` 返回 `phase: "awaiting_setup"`（`healthy: true`），Space `/api/*` 路由返回 `503` 与 `{"error": "setup_required"}`，均属预期状态。完成初始化后再运行 `neha deployment doctor --json --public-url https://<your-domain>` 确认进入 `phase: "ready"`。

关于 TLS 配置、macOS 与外部反向代理 Compose 覆盖文件、Worker 出网控制、备份与升级见[容器化部署](container.md)；公网加固清单见 [SECURITY.md](../../SECURITY.md#harden-a-deployment-on-the-internet)。

## Linux 压缩包

发布版本提供适用于 `x86_64` 与 `aarch64`（`arm64`）的预编译 Linux 压缩包：`neha-v<version>-linux-x86_64.tar.gz` 与 `neha-v<version>-linux-aarch64.tar.gz`。每个压缩包包含 `neha` 二进制文件及其内置浏览器客户端（位于 `./ui`）。

1. 下载与 `uname -m` 匹配的压缩包并校验：

   ```bash
   sha256sum -c neha-v<version>-linux-x86_64.tar.gz.sha256
   tar -xzf neha-v<version>-linux-x86_64.tar.gz
   ```

2. 指定独立数据目录并启动 Space：

   ```bash
   cd neha-<version>-linux-x86_64
   NEHA_HOME="$HOME/.local/state/neha" ./neha serve
   ```

3. 打开启动日志中打印的一次性 `Setup:` 链接。

如需在 Caddy 或 Nginx 后配合 systemd 常驻运行，见[绑定域名对外提供服务](../deploying.md)。如需在 Linux 上为进程内托管电脑启用沙箱隔离，请安装 `bubblewrap`（见[构建与验证](../building.md#a-computer-sandbox)）。

## Android APK

Android 应用可连接到你运行的或加入的任意本地或托管 Space。

1. 从 [GitHub Releases](https://github.com/suraciii/neha/releases) 下载 `Neha-<version>-release.apk`，按系统提示允许安装来自该来源的应用。
2. 输入你的 Space `https://` 地址、粘贴邀请链接，或点击**扫描二维码**与本地或托管 Space 配对。
3. 后续更新会在应用内顶部横幅提示；应用会在调用系统安装前自动校验下载包大小与 SHA-256 摘要。

关于通过部署内置的 Push Relay 或 UnifiedPush（如 ntfy 或 NextPush）接收原生推送、直连访问及完整操作说明，见[Android 使用指南](android.md)。

## macOS 安装包（实验性）

macOS 桌面应用打包了桌面客户端、本地 Space 运行时与本地电脑守护进程，需要 macOS 13 或更高版本。

1. 从 [GitHub Releases](https://github.com/suraciii/neha/releases) 下载 `Neha-<version>-mac-arm64.dmg`（Apple Silicon）。
2. 打开 `.dmg` 镜像，将 **Neha** 拖入 **应用程序（Applications）**。
3. 首次启动选择**在这台电脑上开始**即可立即打开本地 Space，或选择**连接到远程 Neha** 加入已有 Space。

本地电脑授权、托盘后台运行、远程访问与自动更新详见[桌面端使用指南](desktop.md)。

## Windows 安装包（实验性）

Windows 桌面安装包打包了桌面客户端、本地 Space 运行时与本地电脑守护进程。

1. 从 [GitHub Releases](https://github.com/suraciii/neha/releases) 下载 `Neha-Setup-<version>.exe`。
2. 运行安装程序。若未签名的预览构建触发 Windows SmartScreen 提示，请在确认文件来自官方 Releases 页面后再点击**更多信息** → **仍要运行**。
3. 首次启动选择**在这台电脑上开始**以运行本地 Space，或选择**连接到远程 Neha** 加入已有 Space。

完整桌面端说明见[桌面端使用指南](desktop.md)。

## 自托管与更新 Feed

官方客户端与 Space 默认使用官方更新 Feed：桌面端与 Android 应用通过官方正式版 Feed（由 GitHub Releases 发布、经官方 CDN `https://dl.neha.bot/releases` 提供）检查正式版与 Beta 更新，Nightly 桌面端通过官方 Nightly Feed（`https://dl.neha.bot/nightly/`）检查更新，Space 从 `ghcr.io/suraciii` 拉取镜像。自托管部署不需要自建更新 Feed。

- **Space 安装包。** [绑定域名对外提供服务](../deploying.md#client-app-downloads)介绍了 `NEHA_CLIENT_DOWNLOADS_DIR`、`NEHA_CLIENT_DOWNLOADS_BASE_URL` 与 `NEHA_CLIENT_DOWNLOADS_MODE`。`neha deployment downloads sync` 默认镜像当前正式版，可用 `--channel beta` 或指定 `--version` 镜像 Beta，但不镜像 Nightly。
- **容器镜像仓库。** 使用私有仓库时，设置 `NEHA_IMAGE_REGISTRY`，并同步服务栈使用的全部镜像，包括 `neha-worker`，以及实际使用的 `neha-worker-bin`、`neha-supervisor-k8s`、`neha-relay`。所有镜像须保持同一标签。
- **电脑更新。** `NEHA_COMPUTER_RELEASES_DIR` 与 `NEHA_COMPUTER_UPDATE_UPSTREAM` 为配对的电脑镜像正式版更新。`neha update --trust-space-builds`（或 `NEHA_COMPUTER_TRUST_SPACE_BUILDS=1`）信任 Space 自身构建；完整说明见[绑定域名对外提供服务](../deploying.md#computer-update-sources)。

如希望在自托管部署中使用 Nightly 且不自建 Feed：

1. 在 `deploy/.env` 中设置 `NEHA_IMAGE_TAG=nightly`（或固定 `nightly-YYYYMMDD-g<sha7>`）；Nightly 镜像仅支持 `linux/amd64`。升级前先备份，按[升级](container.md#升级)步骤显式拉取 `neha-worker:nightly` 并清理旧 Worker。
2. 从官方 Nightly Feed（`https://dl.neha.bot/nightly/`）安装 Neha 桌面端（如何找到当前安装包见[发布通道](#发布通道)）。桌面端会自动跟随该 Feed 更新；自托管 Space 不提供 Nightly Feed。
3. 独立 CLI 或本地电脑连接 Nightly Space 时，在 Space 设置 `NEHA_COMPUTER_ALLOW_TRUSTED_SPACE_BUILD=1`，并在电脑端通过 `neha update --trust-space-builds`、`NEHA_COMPUTER_TRUST_SPACE_BUILDS=1` 或 `computer.json` 中的 `trust_space_builds: true` 显式信任。

无法访问官方 Feed 的纯离线内网不建议使用 Nightly。此类环境请使用正式版部署，配合 `NEHA_CLIENT_DOWNLOADS_DIR`、`NEHA_COMPUTER_RELEASES_DIR` 与私有容器镜像仓库。

## 从源码构建

检查本地构建工具、编译 `neha` 及前端客户端并安装到 `~/.local`：

```bash
just doctor
just install
NEHA_HOME="$HOME/.local/state/neha" neha serve
```

若未安装 `just`，可运行 `python3 scripts/install.py`。请将 `NEHA_HOME` 与 `~/.local/share/neha` 保持分开，`just install` 会将 Web 客户端安装到 `~/.local/share/neha/ui`。

安装到自定义前缀、拉取代码后更新或卸载（不会删除 `NEHA_HOME` 数据）：

```bash
just install "$HOME/opt/neha" release
git pull && just install
just uninstall
```

完整工具链要求与测试套件见[构建与验证](../building.md)；首次对话引导见[快速上手](quickstart.md)。

## 升级

升级步骤为：停止服务、创建并校验备份、替换为新版本并重新启动。Docker Compose 部署除了运行 `docker compose pull` 外，还需同步拉取对应版本的 `neha-worker` 镜像，确保新创建的 Worker 使用更新后的镜像。完整步骤与回滚指南见[升级与回滚](../upgrading.md)。

## 隐私说明

Neha 不收集任何遥测、使用分析或崩溃报告。诊断信息仅以本地 JSON 日志输出到 stderr，可选的 `GET /metrics` 端点默认关闭。

Neha 只发起运行所需或你配置的出站连接：打包的桌面端与 Android 应用默认检查更新，模型目录默认每 24 小时刷新一次。下方清单列出所有出站连接及关闭方式：

- **模型提供商**：仅在 Bot 使用已配置的模型提供商运行时调用；移除提供商即停止调用。
- **MCP 服务器**：仅在 Bot 调用其工具时连接；停用或移除服务器即停止连接。
- **对象存储（S3）**：仅在配置了 S3 兼容存储用于文件或归档工作区时调用；留空则全部文件保存在本地。
- **邮件发送**：仅在配置 `NEHA_MAIL_URL` 或 `NEHA_SMTP_URL` 用于邮箱验证、邀请、密码重置或邮箱 OTP 时调用。
- **外部身份提供商（OIDC）**：仅在 `[auth]` 中配置并用于登录时连接。
- **模型目录（`models.dev`）**：默认每 24 小时后台刷新一次。在 Space 的 `config.toml` 中将 `[catalog]` 下的 `refresh_hours = 0` 即可关闭自动刷新。
- **更新检查**：打包发布的桌面端与 Android 应用会通过官方更新 Feed（GitHub Releases 与 `dl.neha.bot`）检查是否有新版本，且不上传任何账号或聊天数据。
- **本地电脑运行时与自动化辅助工具**：启用或配对本地电脑时，Neha 会下载对应平台的应用控制助手（macOS 与 Windows `x64` 为 `dsh-cua`，其余平台及回退路径为 `agent-desktop`）并按内置校验和验证。Neha 桌面端在准备本地办公工具时，还会在 `~/.neha/runtime/` 中下载受管的本地 Python 办公运行时（`uv`、Python 3.12 及文档/PDF/图表依赖包）。
- **自托管中继与 P2P 中继**：仅在你为远程访问或直连访问配置了中继地址时连接。
- **推送通知**：仅在你于设备上开启通知后，才向浏览器厂商的 Web Push 服务（或 Android 上你选定的 UnifiedPush 分发器）发送端到端加密载荷。
- **聊天渠道**：仅在你在**设置 → 消息通道**中绑定账号后，才向外连接微信或 Telegram。
- **外部插件**：仅在管理员从明确允许的来源安装或更新插件时连接。
- **Bot 命令**：遵循该 Bot 所在电脑配置的网络访问策略（托管电脑遵循 Worker 出网规则，本地电脑使用你机器的网络）。

Space 提供的 Web 客户端不加载任何第三方脚本或外部字体，也不发送任何统计埋点。完整安全边界与漏洞上报方式见 [SECURITY.md](../../SECURITY.md)。

## 已知限制

- **不支持降级**：升级会就地向前迁移 Space 数据；更新前请务必先备份。
- **容器而非虚拟机**：由 Worker 承载的托管电脑提供容器级隔离而非虚拟机隔离。每个 Bot 都有自己的工作目录，但同一台电脑上的 Bot 可以互相读取和修改文件。
- **非流式聊天回复**：Bot 工作期间界面会实时展示进度、计划与工具调用步骤，完成后呈现最终回复。
- **搜索窗口**：搜索按类型返回最新 20 条匹配结果；浏览器客户端的搜索中可点击**加载更多**继续加载更早的匹配，CLI 可用 `neha search --older` 将每种类型的匹配放宽到 100 条。
- **远程屏幕剪贴板**：剪贴板同步为手动触发——使用**粘贴**（`Ctrl/Cmd+Shift+V`）将文本发送到 Bot 屏幕；屏幕内文本不会自动同步回本地剪贴板。
- **凭证库作用范围**：凭证库中的密钥可供 Shell 命令与技能脚本使用，不会直接注入内置文件工具。
- **进程内托管电脑**：在未装 Docker 的 Linux 单二进制安装上，托管电脑在进程内运行，不提供按需启停或实时屏幕观看。
- **桌面端平台**：macOS 与 Windows 桌面安装包目前为实验性支持；实验性安装包是否包含代码签名取决于发布签名配置。
