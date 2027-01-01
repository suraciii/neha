# 文档目录

[English](../README.md) | [简体中文](README.md)

面向 Neha 安装者、日常用户与自托管部署管理员的产品指南。英文文档为权威源；常用入门与日常指南已提供简体中文版，其余深度运维与高级参考文档暂链向英文原文。

产品愿景与架构契约见 [specs/](../../specs/) 与 [CONTEXT.md](../../CONTEXT.md)（英文）；贡献指南与安全策略见 [CONTRIBUTING.md](../../CONTRIBUTING.md) 与 [SECURITY.md](../../SECURITY.md)。

## 快速入门

- [安装指南](install.md) — 对比桌面安装包、Android APK、Linux 压缩包、Docker Compose 与源码构建，以及下载校验与隐私说明。
- [快速上手](quickstart.md) — 启动 Space、接入模型提供商、与主 Bot 对话并完成首个工具任务。
- [桌面端使用指南](desktop.md) — 在 macOS 与 Windows 上运行本地 Space、切换 Space、管理本地电脑与远程访问。
- [Android 使用指南](android.md) — 安装 APK、通过二维码或直连访问配对，并配置 Hosted Space 内置的 Push Relay 或 UnifiedPush 推送。

## 日常使用

- [群组协作](groups.md) — 共享聊天记录、成员管理、`@` 提及、话题回复、多 Bot 并行与群组审批。
- [看板与任务](boards.md) — 使用个人或共享看板协同推进并行任务、任务话题、共享画布与资料库。
- [交互页面与视图](pages.md) — 让 Bot 生成交互式页面与视图、预览、导出与分享。
- [语音输入与朗读（英文）](../voice.md) — 语音输入、口语润色、朗读回复以及实时语音对话。
- [收发文件（英文）](../files.md) — 在聊天中发送文件、下载交付文件并让 Bot 处理文件。
- [Bot 模板（英文）](../bot-templates.md) — 将 Bot 分享为模板、发布公开只读模板链接以及导入为新 Bot。
- [记忆管理（英文）](../memory.md) — 理解 Bot 工作指令、准则与笔记，以及查看或清理记忆。
- [用量、计费与配额（英文）](../usage.md) — 查看 Token 用量与费用、折叠运行轨迹，以及配置成员限额或托管积分。

## 电脑环境、工具与安全

- [电脑环境（英文）](../computer.md) — 管理托管电脑、配对本地电脑、添加 SSH 电脑，以及配置工作目录与执行策略。
- [让 Bot 在电脑上工作（英文）](../tools.md) — 了解 Shell 与文件工具、按 Bot 隔离的工作目录及执行限制。
- [联网搜索与网页阅读（英文）](../web-search.md) — 让 Bot 搜索网页并读取你发来的页面链接，选择自动、DeepSeek 搜索、Tavily、Brave、SearXNG 等专用后端、模型自带搜索或关闭，配置部署级托管搜索，并了解费用、审批与限制。
- [观看与控制 Bot 屏幕（英文）](../screen.md) — 实时观看电脑屏幕、使用键鼠或触控控制屏幕，并查看后台进程。
- [审批机制（英文）](../approvals.md) — 在 Bot 执行动作前审查确认、设置审批方式与付款确认、管理自定义偏好、已保存的权限和审批规则，并选择每台电脑的执行方式。
- [凭证库（英文）](../vault.md) — 将密钥安全保存在模型上下文之外、响应凭证请求，并管理 MCP 服务器凭证。

## 自动化与集成

- [邮件集成](email.md) — 接入 IMAP/SMTP、Fastmail 或 Gmail 邮箱，在发送前审核草稿并打造每日摘要。
- [聊天渠道](channels.md) — 绑定微信（ClawBot）与 Telegram 账号，在手机聊天软件中对话并处理审批。
- [自动化（英文）](../automations.md) — 配置一次性或重复运行的自动化、监听命令变更并查看触发记录。
- [技能（英文）](../skills.md) — 为 Bot 编写可复用工作流与配套脚本。
- [MCP 服务器（英文）](../mcp.md) — 接入 Model Context Protocol 服务器并向 Bot 授权其工具。
- [插件（英文）](../plugins.md) — 安装并管理精选插件或外部插件，扩展技能与 MCP 工具。
- [消息通知（英文）](../notifications.md) — 开启 Web Push 或桌面原生通知，并按 Bot、群组、看板或 Space 静音。
- [实验性功能开关（英文）](../features.md) — 在设置中开启实验性功能以及配置部署级特性开关。

## 多人协作与远程访问

- [从手机或其他电脑远程访问本地 Space](remote-access.md) — 通过直连访问、自托管中继、Tailscale Serve 或反向代理远程连接，并用二维码配对。
- [与他人共享 Space（英文）](../users.md) — 邀请成员、管理所有者/管理员/成员角色并共享 Bot。
- [自托管 Neha 中继服务（英文）](../relay.md) — 部署中继服务器以提供公网 HTTPS 访问与跨网直连。

## 自托管与运维

- [绑定域名对外提供服务（英文）](../deploying.md) — 在 Space 前配置 Caddy 或 Nginx、使用 systemd 托管并设置资源限制。
- [容器化部署](container.md) — 使用 Docker Compose、Caddy、PostgreSQL 与隔离 Worker 部署托管 Space。
- [单套部署托管多个 Space（英文）](../multi-space.md) — 开启多 Space 模式、通过控制台管理 Space 并导入导出数据。
- [运行 Neha Kubernetes 集群（英文）](../cluster.md) — 部署多节点高可用集群、计算池、节点排空与备份。
- [存储配置（英文）](../storage.md) — 配置本地存储、S3 兼容对象存储、PostgreSQL 与 Space 加密密钥。
- [升级与回滚（英文）](../upgrading.md) — 备份、校验、升级、回滚以及在 Release、Beta 与 Nightly 发布通道间切换。
- [诊断与监控（英文）](../diagnostics.md) — 查看结构化日志、开启 Prometheus 指标、导出脱敏诊断报告，并用 `neha run diag` 诊断运行或聊天。

## 构建与贡献

- [构建与验证（英文）](../building.md) — 工具链要求、`just` 命令、打包流程与本地测试套件。
