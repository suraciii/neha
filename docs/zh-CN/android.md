# Android 使用指南

[English](../android.md) | [简体中文](android.md)

Neha Android 版是将浏览器客户端封装在原生应用外壳中的客户端。它会连接到你已运行或已加入的 Space，所有页面均由 Space 直接提供，因此客户端与数据记录始终归属于你的 Space，应用本身不保存记录副本。

![Neha 移动端界面，展示交互式购物卡片与一键回复邮件卡片](../assets/zh-CN/mobile-cards.webp)

![Neha 移动端界面，展示 Bot 列表与 Q2 计划看板](../assets/zh-CN/mobile-workspace.webp)

## 安装

该应用以 APK 形式分发，未上架 Play Store。在浏览器中打开 Space 账号菜单里的「获取应用」并选择 Android 应用即可；在电脑上，同一个对话框会显示二维码供手机扫描。当运维配置了分发目录或镜像时，安装包由该部署直接提供，否则指向官方发布。你也可以直接从仓库的 [GitHub Releases](https://github.com/suraciii/neha/releases) 下载已签名的发布 APK（`Neha-<version>-release.apk`）。同一发布还会提供 `android-latest.json` 清单文件供应用内更新器读取，其中包含版本号、Android `versionCode`、最低 SDK、APK 文件名、大小及 SHA-256 摘要。你也可以在 Actions 中最新一次成功的 **Nightly** 工作流里下载 `neha-android-apk` 构建产物。首次安装时，Android 会提示你允许安装来自该来源的应用。当仓库配置了签名密钥时，每夜构建产物为已签名发布版，否则为调试预览版。

应用需要 Android 8.0（API 26）或更高版本，以及较新的 Android System WebView。仓库使用 Platform 37 与 Build-Tools 36.0.0 构建。

## 连接

首次打开 Neha，点**扫码连接**，扫描电脑上的二维码。找不到二维码时，点下方的**在哪里找到二维码？**查看指引。

如果手里有地址或邀请链接，点**输入地址或邀请链接**，粘贴后点**继续**。邀请链接会打开加入 Space 的页面。公网地址须以 `https://` 开头；在本机开发调试时也可使用 `http://` 回环地址。

下次启动会直接打开上次使用的 Space。在 Space 首页按系统返回键，进入**选择 Space**。点列表中的名称即可切换，点**添加 Space**可连接另一个。再按返回键退出应用。

多 Space 子域名部署的根地址（不带 Space 子域的域名，例如 `https://neha.example.com`）是账号入口而不是 Space。粘贴该地址会在应用内打开该部署的控制台，不会保存任何 Space：登录后点「你的 Space」中目标 Space 的**打开**，应用会直接进入该 Space，而不是把它交给浏览器。

点名称旁的更多按钮，选择**移除此 Space**，再点**移除**。移除托管 Space 时，手机会尝试退出登录；移除直连 Space 时，手机会清除配对信息，电脑端的设备记录需另行移除。这两种操作都不会退出成员资格或删除 Space。

## 通过二维码连接

在已登录的网页上，打开**账号与安全 → 连接手机**。托管部署的入口在控制台，本地部署的入口在设置中，个人本地 Space 则是**设置 → 设备与连接 → 连接手机**。

首次扫码时，Neha 会请求相机权限。扫码后在电脑端确认即可登录手机。拒绝授权也能手动输入地址。若使用手机浏览器，可扫描同一个二维码，或打开外部 `https://` 地址，点**请求连接这台设备**，再核对页面显示的 8 位连接码。

## 直接连接到电脑

在电脑上打开桌面端的**远程访问设置…**，保持**直连访问**开启，在本地 Space 运行时点击**连接设备**，然后用手机上的 Neha 扫描显示的二维码。应用会在配对前请确认。以 `neha-connect/1:` 开头的配对码可直接通过局域网连接，无需公网地址或自建服务器。

当电脑同时配置了 Web 地址时，配对码可以是混合链接，例如 `https://home.example.com/connect?pair=…#p2p=…`。Neha 应用会读取其中的 `#p2p=` 片段并建立直连；手机浏览器则会忽略该片段并打开网页连接页。在地址栏中粘贴这种混合链接同样有效。Android 会使用配对码中携带的中继凭证（`signed_ticket` 模式的中继携带短期引导票据，配对完成后会获得有效期 30 天的授权）。应用会在线续期该授权：当已保存授权剩余不足 10 天时，应用会通过直连向电脑申请新的 30 天授权，保存后原地切换。续期失败不会中断已打开的 Space，应用会在下次连接时重试。外出跨网直连请使用 `signed_ticket` 模式的中继；静态 `token` 模式的中继不具备可续期授权。

直连 Space 会以自己的名称保存，打开时自动重新连接。Space 页面依然运行在纯净、无原生桥接的 WebView 中，绝不会接触到应用的原生插件。临时本地连接使用全新的门控 Cookie，仅对原生外壳可见，不会暴露给页面脚本。

## 后台运行与通知

直连仅在应用处于前台时运行。切到后台不到 20 秒时会保持连接；在后台停留超过 20 秒后，应用会停止直连并释放套接字。返回该 Space 时会自动重连。应用不会在后台维持直连对端连接。

通知与这条连接相互独立。开启内置通知并打开**实时接收**时，应用会运行一个前台服务并显示一条低干扰的常驻通知，让托管 Space 在 Neha 处于后台时也能送达消息。关闭实时接收后会去掉常驻通知，改为通过 WorkManager 大约每 15 分钟检查并确认一次消息。配置自定义 Push Relay 后，直连 Space 也能通过中继在后台收到通知，无需保持 P2P 连接；点击通知会打开该 Space 并在前台重新连接。如果系统的电池优化仍在限制 Neha，Android 还可能延迟后台任务；通知面板会显示该状态并提供跳转到系统电池设置的入口。

通知传输统一在同一面板中管理。对于托管 Space，Android 应用会在部署自带的内置 Push Relay 上为每个 Space 创建能力通道（托管部署在 `GET /api/push` 中以 `relay_url` 宣告该中继），并把共享同一中继的所有 Space 复用到一条加密 SSE 长连接上，无需安装任何第三方应用。如果设备已安装 ntfy、NextPush 等 UnifiedPush 分发器，它会与**内置通知（推荐）**并列出现在**通知方式**中；将某个 Space 关闭后再开启即可切换方式。本机回环与直连 Space 需要使用**自定义 Push Relay**（在**应用设置 → 通知 → 自定义 Push Relay** 中填写中继地址与邀请令牌；使用 `neha serve --relay https://relay.example.com` 或 `NEHA_PUSH_RELAY_URL` 启动的本机 Space 也会宣告 `https://relay.example.com/api/push-relay`）或 UnifiedPush／浏览器 Web Push。为直连 Space 启用任一传输时，应用可能会建立一次短暂的前台连接，用于读取 Space 的推送设置并完成注册，操作完成后即停止连接；此后后台通知通过中继或分发器送达，不再占用 P2P 连接。如果分发器在连接停止后才返回结果，Neha 会保留该端点，并在你下次打开该直连 Space 时完成订阅。点击任一传输的通知都会启动或唤醒 Neha 并打开对应 Space，直连 Space 会在前台重新连接。

## 应用行为说明

- 指向 Space 外部的链接会在系统默认浏览器中打开。
- 外部 OIDC 身份提供商登录会通过部署的 `/api/host/connect` 交接流程在 Chrome Custom Tabs 中打开，完成后经由 `neha://auth-done` 自动返回应用；MCP 登录则保留在应用内无桥接窗口中完成。
- 深层链接（`neha://join`、`neha://open`、`neha://auth-done`）以及从其他应用分享过来的纯文本 `https://` Space 链接或邀请链接会在 Neha 中打开，并在保存或兑换未知来源或加入码前弹出原生确认对话框。指向多 Space 子域名部署根地址（不带 Space 子域的域名）的链接无需确认，因为它不会保存任何 Space：应用会打开该部署的控制台，或链接指定的根页面（例如设备审批、重置密码）。
- 聊天中的文件会下载到 Android 的 Downloads 目录。来自直连 Space 的文件会携带门控 Cookie 通过临时本地连接流式下载，不经过系统 DownloadManager；普通 HTTPS 下载保持原有行为。进行直连下载时请保持 Neha 处于前台，因为 20 秒后台回收机制可能会中断尚未完成的传输。
- 无法连接 Space 时会显示重试界面；应用不缓存离线消息。
- 安全区域、软键盘与手机返回键的表现与已安装的浏览器客户端一致：按返回键会优先关闭当前打开的聊天或资料库。
- 页面内容均由 Space 提供。Space 升级与 Neha 外壳升级相互独立，刷新 Space 不会安装新的 APK。

## 更新

Stable 正式版会在启动 5 秒后检查一次更新，之后每 12 小时最多检查一次。检查仅读取官方 GitHub 发布清单，不会自动下载 APK。有兼容的新版本时，Space 顶部会显示版本号和更新按钮。点**暂不更新**可隐藏该版本的横幅。要手动检查更新，点连接页或 Space 列表右上角的齿轮。

如果尚未保存任何 Space，齿轮会直接打开**版本与更新**。已保存 Space 时，齿轮会打开**应用设置**，再点**版本与更新**。其中的**接收 Beta 预览版**开关在 Beta 版默认开启，Stable 版默认关闭。开启时，应用会提供版本号最高的已发布版本（Beta 或 Stable）；关闭时仅读取 Stable 的 `latest` 清单，若尚未发布首个 Stable 版本则不提示更新。关闭开关不会降级应用，下一个 Stable 版本发布时会自动回归稳定通道。

发布版本号按公式 `(YYYY - 2000) * 10_000_000 + M * 100_000 + N * 100 + P` 映射为 Android `versionCode`，其中 `beta.1` 至 `beta.98` 的 `P` 为 `1` 到 `98`，Stable 正式版的 `P` 为 `99`。例如 `2026.12.0-beta.1` 对应 `261_200_001`，`2026.12.0` 对应 `261_200_099`。统一的包名 `ai.neha.android` 与发布签名密钥使 Beta 版可以直接覆盖旧 Beta，Stable 正式版也可以直接覆盖其 Beta 版，无需卸载。

点击更新后，应用会将 APK 下载到私有缓存目录并校验其文件大小与 SHA-256 摘要。随后 Android 会在需要时提示你允许由 Neha 安装应用，并弹出系统安装确认界面。取消系统确认会保留已校验的 APK，再次点击安装时无需重新下载。已保存的 Space 与登录 Cookie 均会完整保留。

开发构建与每夜构建不会自动更新，手动检查更新会直接打开官方 Releases 页面，你可以在该页面查看发布说明并下载 APK。正式发布采用日历版本号（如 `2026.12.0` 或 `2026.12.0-beta.1`）；每夜构建为 `0.0.<N>-ci.g<sha7>`；本地开发构建为 `0.0.0-dev`。

## 通知

Android 系统 WebView 不支持浏览器 Web Push，因此由 Android 外壳自行投递原生通知。在 Space 列表右上角打开应用设置，再点**通知**。对于已保存的托管 HTTPS Space，**内置通知（推荐）**开箱可用，无需安装额外应用：在**通知方式**中选中后，按 Space 打开开关即可。如果设备安装了 ntfy 或 NextPush 等 UnifiedPush 分发器，它们会与内置通知并列出现在同一个**通知方式**选择器中，可按当前选择的方式为任意 Space 开启通知。关闭某个 Space 的通知会同时清理它的内置订阅/通道与既有 UnifiedPush 注册。

**实时接收**（默认开启）会显示一条最低优先级的低干扰常驻通知，同时维持加密中继长连接，并在手机切换网络时自动重连。关闭实时接收即进入省电模式：不显示常驻通知，改为通过 WorkManager 大约每 15 分钟拉取并确认一次消息。托管 Space 的内置通知优先使用其部署宣告的中继；部署未宣告中继时，以及本机与直连 Space，则使用同一面板中配置的**自定义 Push Relay**（例如开启 `[push]` 的自建 `neha-relay`）。未配置任何中继时，面板仍会说明 UnifiedPush 与浏览器主屏幕两种方式。尚未保存任何 Space 时，齿轮仍直接打开**版本与更新**。

每个 Space 都有独立的 P-256 加密密钥对，收到推送时会先按 RFC 8291 `aes128gcm` 完成解密验证，再展示不含正文内容的本地通知。关闭某个 Space、移除它或退出登录时，应用会删除内置中继通道并取消 Space 订阅；会话被拒（401/403）或通道过期（410）会显示为**请重新登录**或**需重新连接**，而不是无限重试。移除 Space 时会先尝试取消订阅再退出登录。服务端配置的 Space、Bot、群聊与看板静音规则会自动生效。也可以在 Space 的公网 HTTPS 地址上将浏览器客户端添加到主屏幕以使用 Web Push。

## 自行构建

工具链、构建命令、签名变量与每夜构建说明见 [Android 外壳 README](../../apps/android/README.md)。

构建支持直连访问的 APK 还需要安装包含 `aarch64-linux-android` 与 `x86_64-linux-android` 目标的 Rust、`cargo-ndk` 4.x 以及 Android NDK `28.2.13676358`。在仓库根目录运行：

```bash
export ANDROID_HOME=/path/to/android-sdk
export ANDROID_NDK_HOME=/path/to/android-sdk/ndk/28.2.13676358
export CARGO_TARGET_DIR=/path/outside/the/repository/target-android
just android-ffi     # build and package libneha_p2p_ffi.so for both ABIs
just android-check   # chooser, Biome, and JVM tests; no native build required
just android-apk     # depends on android-ffi
```

如果裁剪后的 arm64 动态库超过 10 MB，`just android-ffi` 会报错。Debug APK 同时打包供手机使用的 `arm64-v8a` 与供模拟器使用的 `x86_64`，Release APK 仅打包 `arm64-v8a`。不依赖 Android SDK 的 `python3 scripts/check_android.py` 会直接编译外壳的纯 Java 类并运行其 JUnit 测试，无需 Gradle 或原生库。
