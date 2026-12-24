# 桌面端使用指南

[English](../desktop.md) | [简体中文](desktop.md)

Neha 桌面端将 Neha 以本地优先的应用形式带到 macOS 与 Windows。它可以直接在你的电脑上运行本地 Space、连接托管 Space 或其他机器上的 Space，并将当前设备配对为本地电脑，让 Bot 协助处理本地文件与工具。

## 安装

在浏览器中打开 Space 账号菜单里的「获取应用」，选择本机对应的安装包即可。安装完成后，同一个对话框可以把该 Space 直接在应用中打开。你也可以从 [GitHub Releases](https://github.com/suraciii/neha/releases) 下载对应平台的安装包：

- **macOS**：`Neha-<version>-mac-arm64.dmg`（Apple Silicon）或 `Neha-<version>-mac-x64.dmg`（Intel），需要 macOS 13 或更高版本。打开磁盘镜像后将 **Neha** 拖入 **Applications（应用程序）**。
- **Windows**：`Neha-Setup-<version>.exe`。运行安装程序即可为当前用户安装 Neha。

若实验性预览安装包未做代码签名，macOS Gatekeeper 或 Windows SmartScreen 可能会在首次打开时要求确认。请仅从官方 Releases 页面下载，并按[校验下载包](install.md#校验下载包)中的步骤验证构建来源。

## 首次启动

首次打开 Neha 时会进入欢迎页（**有 Neha 在**）：

- **在这台电脑上开始** — 在本机创建并存储一个本地 Space，自动完成账号初始化并登录。如果之后需要从其他浏览器或终端登录，可在**设置 → 设备与安全 → 密码与登录**中设置密码。
- **连接到远程 Neha** — 粘贴服务器或其他电脑上 Space 的 `https://` 地址、邀请链接或直连访问配对码（`neha-connect/1:…`）即可加入。

## 切换 Space

Neha 桌面端把你的本地 Space 与连接过的其他 Space 统一保存在同一列表中。

- 点击侧栏顶部的 **Spaces** 切换条，或按 `Cmd+Shift+K`（Windows 为 `Ctrl+Shift+K`）打开 Space 列表。
- 选择**添加 Space…** 输入新的托管地址、邀请链接或直连配对码。
- 重命名已保存的 Space 只会在本机设置个人备注名，不会为其他成员改名。
- 选择**从此应用移除**会在本机退出登录并忘记该 Space，不会退出成员资格，也不会删除该 Space。

打开其他 Space 不会自动启动你的本地 Space。

## 你的本地电脑

在 Neha 桌面端中打开本地 Space 时，Neha 会自动启动并将当前设备配对为一台本地电脑：

- **默认先征求同意**：新配对的本地电脑默认处于**首次确认**模式。当 Bot 首次尝试在你的电脑上运行命令或使用文件工具时，Neha 会在聊天中弹出确认卡，让你选择仅允许该 Bot（**仅允许 `<Bot>`**）或允许你的全部 Bot（**允许我的所有 Bot** / **允许此电脑上的所有 Bot**）。你随时可在**设置 → 审批**或**设置 → 电脑**中调整策略。
- **工作目录**：本地电脑上的 Bot 默认在 `~/.neha/local`（macOS）或 `%USERPROFILE%\.neha\local`（Windows）下各自独立的文件夹中工作。你可以在**设置 → 电脑**中更改工作目录根路径。
- **把本机添加到托管 Space**：打开目标托管 Space，进入**设置 → 电脑**，选择**添加这台电脑**，Neha 会在确认后完成配对。
- **运行状态**：**本地电脑**菜单及菜单栏/系统托盘图标会实时显示本机是否在线、空闲，或正在被 Bot 观看/操作。

关于执行策略与安全边界的完整说明，见[电脑环境](../computer.md#the-execution-policy)与 [SECURITY.md](../../SECURITY.md#a-local-computer-runs-with-the-machine-users-rights)。

## 后台运行与托盘

默认情况下，关闭 Neha 窗口会将其隐藏到 macOS 程序坞/菜单栏或 Windows 系统托盘，使你的本地 Space、自动化任务与本地电脑继续在后台运行。

- 点击程序坞图标、菜单栏图标或系统托盘图标即可重新呼出窗口。
- 在菜单或托盘中选择**退出 Neha**会彻底停止本地 Space 并将本地电脑下线。
- 如果希望关闭窗口即立刻退出应用，可开启**Neha → 关闭窗口时退出**。

## 远程访问与直连访问

如需从手机或其他笔记本访问桌面端的本地 Space：

1. 在应用菜单或托盘菜单中打开**远程访问** → **远程访问设置…**。
2. **直连访问**默认开启，同一局域网或 Tailscale 网络内的另一台 Neha 客户端可直接扫描一次性配对码连接，无需暴露任何 Web 端口。
3. 打开**开启远程访问**开关，即可通过自托管的 [Neha 中继](../relay.md)、反向代理或 Tailscale Serve 以 HTTPS 方式对外提供本地 Space，再用手机扫码配对。
4. 建议保持开启**远程访问开启时让这台电脑保持唤醒**，这样在屏幕休眠时手机依然可以连接。

完整配置与排查见[从手机或其他电脑远程访问本地 Space](remote-access.md)。

## 更新与发布通道

打包发布的桌面端会自动检查 [GitHub Releases](https://github.com/suraciii/neha/releases) 的新版本，并在菜单与 **Spaces** 底部提示更新。

- 安装更新前，Neha 会平稳停止本地 Space 与本地电脑，并自动备份本地数据库。
- 准备就绪后点击**重启以更新**；关闭窗口不会触发意外安装。
- 在 **Spaces** 底部可通过**接收 Beta 预览版**开关随时加入或退出 Beta 通道。关闭 Beta 不会降级当前应用，只会在下一个 Stable 版本发布时自动切换回稳定通道。

## 语言、时区与日志

- **语言与时区**：在**设置 → 偏好设置 → 此应用**中切换界面语言（英文或简体中文）和时区，桌面端会在重启与更新后保留这些偏好。
- **在浏览器中打开**：在菜单或托盘中选择**在浏览器中打开本地 Space**，可用系统默认浏览器访问本地 Space。
- **日志**：选择**Neha → 打开日志文件夹**可查看 `neha-desktop.log` 以排查启动或连接问题。日志仅保存在本地，绝不上传。日志路径与脱敏诊断报告生成方式见[诊断与监控](../diagnostics.md#desktop-logs)。
