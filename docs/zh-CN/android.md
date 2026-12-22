# Android 使用指南

[English](../android.md) | [简体中文](android.md)

Neha Android 版是将浏览器客户端封装在原生应用外壳中的客户端。它会连接到你已运行或已加入的 Space，所有页面均由 Space 直接提供，因此客户端与数据记录始终归属于你的 Space，应用本身不保存记录副本。

![Neha 移动端界面，展示交互式购物卡片与一键回复邮件卡片](../assets/zh-CN/mobile-cards.webp)

![Neha 移动端界面，展示 Bot 列表与 Q2 计划看板](../assets/zh-CN/mobile-workspace.webp)

## 安装

该应用以 APK 形式分发，未上架 Play Store。请从仓库的 [GitHub Releases](https://github.com/suraciii/neha/releases) 下载已签名的发布 APK（`Neha-<version>-release.apk`）。同一发布还会提供 `android-latest.json` 清单文件供应用内更新器读取，其中包含版本号、Android `versionCode`、最低 SDK、APK 文件名、大小及 SHA-256 摘要。你也可以在 Actions 中最新一次成功的 **Nightly installer** 工作流里下载 `neha-android-apk` 构建产物。首次安装时，Android 会提示你允许安装来自该来源的应用。当仓库配置了签名密钥时，每夜构建产物为已签名发布版，否则为调试预览版。

应用需要 Android 8.0（API 26）或更高版本，以及较新的 Android System WebView。仓库使用 Platform 37 与 Build-Tools 36.0.0 构建。

## 连接

首次启动时，输入 Space 的地址。它支持公开的 `https://` 地址或 Space 邀请链接；打开邀请页面后按提示设置用户名和密码即可。开发调试本机上的 Space 时，也支持回环 `http://` 地址。

后续启动会自动打开你上次使用的 Space，并借助 WebView Cookie 保持登录状态。在 Space 首页执行系统返回操作时，会进入 Spaces 列表页，显示此设备上保存的全部 Space、标出当前活跃的 Space，并提供切换与添加其他 Space 的入口。在 Spaces 列表页再次返回则退出应用。

在列表中选择移除只会在本机忘记该 Space。对于托管 Space，若 Space 可达，移除前还会将当前设备退出登录；对于直连 Space，移除会清除本机保存的配对信息，但电脑端仍会保留该设备记录，直到你在电脑端将其移除。这两种操作都不会退出你的成员资格，也不会删除该 Space；如需退出请在你的 Spaces 中选择离开 Space，如需彻底删除则需由所有者执行删除 Space。在添加其他 Space 表单或移除确认弹窗中按返回键会先退回列表页。

## 通过二维码连接

Android 浏览器无需手动输入地址即可连接 Space。扫描**账号与安全** → **连接手机**展示的二维码（托管部署位于控制台，本地部署位于**设置 → 个人**），或打开外部 `https://` 地址并点击**请求连接这台设备**。页面会显示一个 8 位连接码，在电脑端确认批准即可。

Neha Android 应用可直接扫描该二维码。打开应用，点击地址栏旁的扫描二维码入口，并在首次使用时授予相机权限。应用会打开 Space 的连接页面，在电脑端完成同样的批准流程即可登录手机。如果拒绝了相机权限，也可以直接手动输入地址。

## 直接连接到电脑

在电脑上打开桌面端的**远程访问设置…**，保持**直连访问**开启，在本地 Space 运行时点击**连接设备**，然后用手机上的 Neha 扫描显示的二维码。应用会在配对前请确认。以 `neha-connect/1:` 开头的配对码可直接通过局域网连接，无需公网地址或自建服务器。

当电脑同时配置了 Web 地址时，配对码可以是混合链接，例如 `https://home.example.com/connect?pair=…#p2p=…`。Neha 应用会读取其中的 `#p2p=` 片段并建立直连；手机浏览器则会忽略该片段并打开网页连接页。在地址栏中粘贴这种混合链接同样有效。Android 会使用配对码中携带的中继凭证（`signed_ticket` 模式的中继携带短期引导票据，配对完成后会获得有效期 30 天的授权）。应用会在线续期该授权：当已保存授权剩余不足 10 天时，应用会通过直连向电脑申请新的 30 天授权，保存后原地切换。续期失败不会中断已打开的 Space，应用会在下次连接时重试。外出跨网直连请使用 `signed_ticket` 模式的中继；静态 `token` 模式的中继不具备可续期授权。

直连 Space 会以自己的名称保存，打开时自动重新连接。Space 页面依然运行在纯净、无原生桥接的 WebView 中，绝不会接触到应用的原生插件。临时本地连接使用全新的门控 Cookie，仅对原生外壳可见，不会暴露给页面脚本。

## 后台运行与通知

直连仅在应用处于前台时运行。切到后台不到 20 秒时会保持连接；在后台停留超过 20 秒后，应用会停止直连并释放套接字。返回该 Space 时会自动重连。Neha 不会常驻后台前台服务。

直连 Space 同样支持 UnifiedPush。开启通知时，应用可能会建立一次短暂的前台连接，用于读取 Space 的推送设置并向已安装的分发器注册；操作完成后即停止连接。如果分发器在连接停止后才返回结果，Neha 会保留该端点，并在你下次打开该直连 Space 时完成订阅。点击通知会启动或唤醒 Neha 并重新连接到对应的 Space。与托管 Space 相同，此功能需要设备已安装 UnifiedPush 分发器。

## 应用行为说明

- 指向 Space 外部的链接会在系统默认浏览器中打开。
- 外部 OIDC 身份提供商登录会通过部署的 `/api/host/connect` 交接流程在 Chrome Custom Tabs 中打开，完成后经由 `neha://auth-done` 自动返回应用；MCP 登录则保留在应用内无桥接窗口中完成。
- 深层链接（`neha://join`、`neha://open`、`neha://auth-done`）以及从其他应用分享过来的纯文本 `https://` Space 链接或邀请链接会在 Neha 中打开，并在保存或兑换未知来源或加入码前弹出原生确认对话框。
- 聊天中的文件会下载到 Android 的 Downloads 目录。来自直连 Space 的文件会携带门控 Cookie 通过临时本地连接流式下载，不经过系统 DownloadManager；普通 HTTPS 下载保持原有行为。进行直连下载时请保持 Neha 处于前台，因为 20 秒后台回收机制可能会中断尚未完成的传输。
- 无法连接 Space 时会显示重试界面；应用不缓存离线消息。
- 安全区域、软键盘与手机返回键的表现与已安装的浏览器客户端一致：按返回键会优先关闭当前打开的聊天或资料库。
- 页面内容均由 Space 提供。Space 升级与 Neha 外壳升级相互独立，刷新 Space 不会安装新的 APK。

## 更新

Stable 正式版会在启动 5 秒后检查一次 Neha 外壳更新，之后每 12 小时最多检查一次。检查仅读取官方 GitHub 发布清单，不会自动下载 APK。当检测到较新的兼容版本时，Space 顶部会出现一行横幅，标明版本号（例如 `Neha v2026.12.1`）并提供更新与暂不更新按钮。点击暂不更新会隐藏该版本的横幅。Spaces 列表页也提供一个不打扰的更新入口。

发布版构建同样可以接收 Beta 预览更新。Spaces 列表页提供**接收 Beta 预览版**开关：Beta 构建默认开启，Stable 构建默认关闭。开启时，外壳会读取发布流并提供版本号最高的已发布版本（Beta 或 Stable）；关闭时仅读取 Stable 的 `latest` 清单，若尚未发布首个 Stable 版本则不提示更新。关闭该开关绝不会降级应用，待下一个 Stable 版本发布时会自动回归稳定通道。

发布版本号按公式 `(YYYY - 2000) * 10_000_000 + M * 100_000 + N * 100 + P` 映射为 Android `versionCode`，其中 `beta.1` 至 `beta.98` 的 `P` 为 `1` 到 `98`，Stable 正式版的 `P` 为 `99`。例如 `2026.12.0-beta.1` 对应 `261_200_001`，`2026.12.0` 对应 `261_200_099`。统一的包名 `ai.neha.android` 与发布签名密钥使 Beta 版可以直接覆盖旧 Beta，Stable 正式版也可以直接覆盖其 Beta 版，无需卸载。

点击更新后，应用会将 APK 下载到私有缓存目录并校验其文件大小与 SHA-256 摘要。随后 Android 会在需要时提示你允许由 Neha 安装应用，并弹出系统安装确认界面。取消系统确认会保留已校验的 APK，再次点击安装时无需重新下载。已保存的 Space 与登录 Cookie 均会完整保留。

开发构建与每夜构建不会自动更新，手动检查更新会直接打开官方 Releases 页面，你可以在该页面查看发布说明并下载 APK。正式发布采用日历版本号（如 `2026.12.0` 或 `2026.12.0-beta.1`）；每夜构建为 `0.0.<N>-ci.g<sha7>`；本地开发构建为 `0.0.0-dev`。

## 通知

由于 Android 系统 WebView 不支持浏览器 Web Push，Android 外壳通过 **UnifiedPush**（例如 ntfy 或 NextPush）提供原生推送通知。当设备安装了一个或多个 UnifiedPush 分发器时，Spaces 列表页底部会显示 UnifiedPush 通知区域，你可以在其中选择分发器并按 Space 启用通知；未安装分发器时该区域保持隐藏。

每个 Space 都有独立的 P-256 加密密钥对，收到推送时会先按 RFC 8291 `aes128gcm` 完成解密验证，再展示不含正文内容的本地通知。移除 Space 时会先尝试取消推送订阅再退出登录。服务端配置的 Space、Bot、群聊与看板静音规则会自动生效。如果不使用 UnifiedPush，也可以在 Space 的公网 HTTPS 地址上将浏览器客户端添加到主屏幕以使用 Web Push。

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

如果裁剪后的 arm64 动态库超过 10 MB，`just android-ffi` 会报错。生成的 APK 同时打包了供手机使用的 `arm64-v8a` 与供模拟器使用的 `x86_64`。不依赖 Android SDK 的 `python3 scripts/check_android.py` 会直接编译外壳的纯 Java 类并运行其 JUnit 测试，无需 Gradle 或原生库。
