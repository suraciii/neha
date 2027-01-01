# 从手机或其他电脑远程访问本地 Space

[English](../remote-access.md) | [简体中文](remote-access.md)

本地 Space 运行在你的电脑上。你可以在这台电脑上继续使用它，同时也能通过 HTTPS 从手机远程访问。本指南面向单台电脑上的单个本地 Space；如果需要部署多个 Space，请参阅[绑定域名对外提供服务](../deploying.md)。Neha 会同时监听本地与外部两个地址，手机可通过三种路径之一访问该 Space：Neha 中继、Tailscale Serve 或自建反向代理。

本指南对比这几种方式，说明 `NEHA_TRUSTED_PROXIES` 配置、二维码配对流程以及常见故障排查。

## 直连访问

本地 Space 默认启用直连访问，且独立于远程访问。另一台电脑或桌面应用可以通过一次性配对码（`neha-connect/1:…`）或携带 `#p2p=…` 片段的链接完成配对。桌面端在**添加 Space** 中同时支持这两种格式；它会启动一个本地 `neha bridge` 子进程并加载该桥接进程的回环地址，从而让设备直接经由局域网或 Tailscale 访问该 Space，无需开放公网 Web 地址，也无需开启远程访问。桥接进程的配对码、配对状态与会话全部保存在其精确回环源的私有文件与 Cookie 中，每个直连 Space 的 Cookie 都隔离在独立的持久化 Electron 会话分区内，绝不会出现在命令行参数或日志里。桌面端为每个已保存的直连 Space 维护一个桥接进程：在应用退出或桥接退出后重新打开该 Space 时，会使用已保存的配对信息自动重启桥接；移除该 Space 或退出应用时则停止桥接。

如需从桌面端配对另一台设备，打开**远程访问设置…**，在本地 Space 运行时保持**直连访问**开启并点击**连接设备**。这会打开本地 Space 的**账号与安全**配对视图，展示二维码和一次性配对码，全程无需开启远程访问或配置 Web 地址。

如果需要在不同网络之间使用自托管中继进行直连访问，请使用 `neha serve --direct --direct-relay https://relay.example.com` 启动 Space（按中继要求附带 CA 指纹或令牌文件），或在桌面端的**直连访问**开关下方填写**外出访问时的中继（可选）**。中继地址必须是 `https://` 源，对应 `--direct-relay` 参数；可选的中继证书指纹是中继 CA 证书 SHA-256 的 64 位十六进制字符，对应 `--direct-ca-sha256` 参数，仅在填写了中继地址时生效，清空地址后会一并清除。桌面端不会为此中继传递静态令牌，因此该中继必须运行在 `signed_ticket` 模式并信任该 Space 的端点密钥。当对等端点就绪后，Space 会输出 `Direct access: ready <slug>`。

### 从命令行配对

在运行 Space 的电脑上为另一台机器生成配对码：

```bash
neha connect-qr                 # QR and link or direct code; --watch waits
```

当 Space 同时拥有 Web 地址和直连访问时，生成的链接格式为 `https://<web-host>/connect?pair=<nonce>#p2p=<direct-code>`：浏览器会忽略 `#p2p=` 片段并走网页配对流程，而 Neha 应用会读取 `#p2p=` 建立直连。没有 Web 地址时，`neha connect-qr` 会直接打印 `neha-connect/1:…` 配对码，并在终端中显示对应的二维码：既可用手机上的 Neha 应用扫码，也可在另一台电脑上通过 `neha login --connect` 粘贴配对码。纯配对码仅可使用一次，10 分钟后过期，过期后重新运行命令即可生成新码。在无 Web 地址时，加上 `--watch` 会等待对方完成配对，打印 `Connected.` 后退出；若先过期则会提示过期。

在另一台电脑上运行：

```bash
neha login --connect            # or: neha login --connect-stdin < code.txt
```

该命令会完成本机配对，保存稳定的对等源地址及其直连目标，此后每条 CLI 命令都会自动拉起私有本地桥接。如需添加另一台本地电脑，运行 `neha computer pair-token --direct`，或在**添加自己的电脑 → 命令行配对**中选择**生成直连码**。然后在目标电脑上运行 `neha computer pair --connect`，详见[电脑环境](../computer.md#pair-over-encrypted-direct-access)。

### 用于直连访问的自托管中继

当两台电脑不在同一局域网内时，直连端点可以通过中继转发：

```bash
neha serve --direct \
  --direct-relay https://relay.example.com \
  --direct-relay-token-file /run/secrets/neha-relay-token \
  --direct-ca-sha256 <64-hex-CA-SHA-256>
```

令牌文件与 CA 指纹均为可选项。不提供令牌时，Space 会采用 `signed_ticket` 模式——这也是自托管中继的推荐模式。该模式先用短期签名引导票据完成首次配对，随后签发 30 天授权；中继需要信任该 Space 的端点密钥。`NEHA_DIRECT_RELAY` 与 `NEHA_DIRECT_RELAY_TOKEN` 分别是中继地址和静态令牌对应的环境变量。在桌面端中，同样的中继地址与指纹填在**外出访问时的中继（可选）**下，见[直连访问](#直连访问)。Space 的局域网与 Tailscale 地址提示仍保留在配对码中，因此中继故障不会中断同一局域网内的直连会话。中继二进制、配置、TLS 证书与部署步骤见[自托管 Neha 中继服务](../relay.md#self-hosted-p2p-relay)。

30 天授权支持在线自动续期，已配对设备无需每个月重新配对。在自身授权过期前 10 天，Space 会签发新的 30 天授权并原地切换，无需重启，也不会中断现有连接。已配对的 CLI、桌面应用、本地电脑与 Android 设备在保存的授权剩余不足 10 天时也会执行同样的流程：通过直连向 Space 申请新授权、保存并原地切换。续期失败不会影响当前会话，设备会在下次连接时重试。静态令牌没有需要续期的授权，两种模式的差异见[自托管 Neha 中继服务](../relay.md#self-hosted-p2p-relay)。

## 开始之前

开始前请准备：

- 已安装的 Neha 及其内置浏览器客户端；安装方式见[安装指南](install.md)。
- 供手机访问的主机名，例如中继子域名、Tailscale 名称，或 DNS 已指向反向代理的域名。
- 一种让手机抵达 Space 的通道：你自建或信任的 [Neha 中继](../relay.md)、Tailscale Serve，或能将原始 `Host`、`Origin` 与 WebSocket 升级请求转发到 `http://127.0.0.1:7337` 的 TLS 反向代理。

## 选择连接方式

1. **Neha 中继**（推荐）。电脑主动向你自托管的中继发起出站隧道，中继为其分配 `https://<slug>.<relay-domain>`。电脑无需开放入站端口、配置端口转发或拥有公网 IP。服务端与证书部署见[自托管 Neha 中继服务](../relay.md)；客户端用法见 [Neha 中继](#neha-中继)。
2. **Tailscale Serve**。手机与电脑加入同一个 Tailscale 网络，由 Tailscale 使用电脑的 tailnet 主机名对外提供 HTTPS 访问。无需公网 DNS 或中继。
3. **通用反向代理**。由你维护的 Caddy 或 Nginx 代理监听公网 HTTPS 端口，并将流量转发至 Space 的回环监听地址。适合已经为其他站点终止 TLS 的环境。

## Neha 中继

自托管是 Neha 中继的正式支持路径：传入你自建中继的 HTTPS 地址（`--relay https://relay.example.com`）。桌面端和 CLI 均不会预填官方托管中继地址。

将中继的邀请令牌保存到仅属主可读的文件中：

```bash
install -d -m 0700 ~/.config/neha
read -rsp 'Relay invite token: ' RELAY_TOKEN; echo
printf '%s\n' "$RELAY_TOKEN" > ~/.config/neha/relay-token
chmod 0600 ~/.config/neha/relay-token
unset RELAY_TOKEN
```

使用中继地址与该令牌文件启动本地 Space：

```bash
NEHA_HOME=/srv/neha/home neha serve \
  --relay https://relay.example.com \
  --relay-token-file ~/.config/neha/relay-token
```

CLI 不提供 `--relay-token` 参数，请通过 `--relay-token-file` 传入令牌文件路径。也可以使用环境变量 `NEHA_RELAY_URL` 指定中继地址、`NEHA_RELAY_TOKEN` 直接传入令牌值，从而避免令牌留在 Shell 历史记录中。中继地址必须是 `https://` 源，仅输入裸主机名会被视作 `https://relay.example.com`。`--relay` 仅适用于本地单 Space，不可与 `--domain`、`NEHA_PUBLIC_URL` 或非空的 `NEHA_TRUSTED_PROXIES` 同时使用。中继服务器、令牌文件与信任边界见[自托管 Neha 中继服务](../relay.md)。

Space 会在标准输出打印中继连接状态：

```text
Relay status: connected https://<slug>.<relay-domain>
Relay status: disconnected
Relay status: auth_failed
```

`connected` 表示已就绪并列出 Space 对外服务的外部地址；`auth_failed` 表示中继拒绝了令牌，此时 Space 会停止重试；`disconnected` 表示正在按退避策略重试连接。无论处于何种状态，回环地址始终可用，且二维码弹窗与 `neha connect-qr` 都会输出完整的中继地址。

在桌面端中，打开应用菜单或托盘菜单并选择**远程访问设置…**，开启远程访问，保持**中继服务**（默认项，不预填官方地址），输入你的中继地址（裸主机名如 `relay.example.com` 会自动补全为 `https://relay.example.com`）与邀请令牌后保存。桌面端会将邀请令牌以仅属主可读的权限保存在 `$NEHA_HOME/host/relay-token`，以 `--port 0` 与中继参数启动本地 Space，并实时展示连接中、已连接、重连中或令牌被拒等状态。连接成功后，应用会对分配到的中继地址进行最多 15 秒的连通性探测；只有在探测通过后才会显示手机配对二维码入口，若探测失败则会给出排查提示，而不是展示无法访问的二维码。更改中继地址时必须提供新中继的邀请令牌，已保存的令牌也可以手动清除。仅桌面端受信任的设置窗口可修改远程访问设置，Space 网页无法修改。

## Tailscale Serve

先在 Tailscale 管理控制台开启一次 HTTPS 证书功能，再将机器的 Tailscale 名称传给 `--domain` 启动 Space，并配置 Tailscale Serve：

```bash
NEHA_HOME=/srv/neha/home neha serve --port 7337 --domain my-pc.my-tailnet.ts.net
```

```bash
tailscale serve --bg --https=443 http://127.0.0.1:7337
```

不建议使用 Tailscale Funnel：它会将 Space 暴露给整个公网，而二维码配对并不需要这种暴露面。

## 通用反向代理

将公网主机名通过 `--domain`（或通过 `NEHA_PUBLIC_URL` 传入完整 HTTPS 源）传给 Space，保持 Space 仅监听回环地址，再在前面放置一个监听该主机名 HTTPS 流量的反向代理。

Caddy 会自动申请证书、保留 `Host` 并透传 WebSocket 升级：

```bash
caddy reverse-proxy --from phone.example.com --to http://127.0.0.1:7337
```

Nginx 需要原样转发 `Host`、处理 WebSocket 升级、用客户端真实连接地址覆盖 `X-Forwarded-For`，并对上传流式转发。在 `http` 块中定义升级映射：

```nginx
map $http_upgrade $connection_upgrade {
    default upgrade;
    ''      close;
}
```

然后在 Space 对应的 `server` 或 `location` 块中配置以下指令：

```nginx
proxy_set_header Host $http_host;
proxy_set_header X-Forwarded-For $remote_addr;
proxy_http_version 1.1;
proxy_set_header Upgrade $http_upgrade;
proxy_set_header Connection $connection_upgrade;
client_max_body_size 110m;
proxy_read_timeout 3600s;
proxy_request_buffering off;
```

110m 请求体上限为 100 MB 附件上传预留了头部余量；1 小时读取超时可防止大文件上传和 WebSocket 长连接中断；`proxy_request_buffering off` 让上传数据流式发往 Space，而不在 Nginx 本地缓冲。

启动 Space：

```bash
NEHA_HOME=/srv/neha/home neha serve --port 7337 --domain phone.example.com
```

启动后会同时打印本地与远程地址：

```text
Neha is listening on http://127.0.0.1:7337
Local browser: http://neha-<hash>.localhost:7337
Remote browser: https://phone.example.com
```

保持进程运行。也可以使用 `NEHA_PUBLIC_URL` 以完整 URL 形式指定相同的外部源：

```bash
NEHA_HOME=/srv/neha/home NEHA_PUBLIC_URL=https://phone.example.com neha serve --port 7337
```

启动时会拒绝任何非规范 HTTPS 源的值，包括非 `https` 协议、带有路径/查询参数/片段/凭证的地址，以及与回环源相同的地址。

回环地址始终保持启用。外部地址是额外叠加的，而不是替代本地地址，因此本机上的本地电脑配对与桌面应用始终不受影响。

在桌面端使用中继时，保持**中继服务**并输入中继地址与邀请令牌保存即可；应用会保留本地回环端口并主动外连中继。由于中继或 TLS 反向代理都能看到解密后的流量和 Cookie，请务必自行部署或只使用你完全信任的运维方。如需改用 Tailscale Serve 或自建代理，打开**远程访问设置…**，开启远程访问，在**连接方式**下选择**自有 HTTPS 代理**（默认为**中继服务**），填写外部 HTTPS 地址（如 `https://my-pc.tailnet.ts.net`）。除非本地端口 `7337` 已被其他程序占用，否则保持默认即可。使用代理模式时，应用会在该固定端口重启本地 Space；若端口被占用，应用会明确提示你换一个端口，绝不会静默回退到随机端口。屏幕熄灭时仍能保持手机访问，见[让电脑保持在线](#让电脑保持在线)。在 macOS 与 Windows 上，关闭 Neha 窗口会将其隐藏到菜单栏或系统托盘以保持本地 Space 运行；要停止服务请选择退出 Neha，或勾选**关闭窗口时退出**。菜单栏/托盘中会显示当前远程访问状态，并提供**连接手机…**（打开本地 Space 的账号与安全设置及二维码弹窗）与关闭远程访问的快捷入口。

## 让电脑保持在线

桌面端为本机提供两档电源控制开关。只有桌面端的菜单、托盘菜单和启动器可以修改它们；手机或网页端只能在**设置 → 电脑**中只读查看当前状态，无法开启其中任何一档。

- **保持电脑在线（防自动睡眠）**：插电且远程访问正在提供运行中的本地 Space，或本机有任一已配对的 Space 在线时，防止电脑自动进入睡眠。该档默认开启，因此即使未开启远程访问，已配对的 Space 也能保持在线；使用电池时自动暂停。
- **保持桌面不自动锁屏**：插电时保持屏幕不自动锁屏，让在这台电脑上工作的 Bot 仍可使用桌面应用。该档默认关闭，使用电池时自动暂停，且仅在插电时生效。手动锁屏（Windows 的 Win+L 或 macOS 的 Control-Command-Q）仍会立即锁屏。仅建议在安全的私人环境开启。

开启防自动锁屏期间，托盘提示和菜单顶部会显示**已开启防自动锁屏**；使用电池时菜单会显示**使用电池时已自动暂停**，重新插电后自动恢复。

## 信任反向代理

当 Space 位于 Tailscale Serve 或自建反向代理之后时，请设置 `NEHA_TRUSTED_PROXIES`，让 Space 按每台手机的真实地址分别计数。对于运行在同一台机器上的代理，可设为 `127.0.0.1,::1`：

```bash
NEHA_HOME=/srv/neha/home NEHA_TRUSTED_PROXIES=127.0.0.1,::1 \
  neha serve --port 7337 --domain phone.example.com
```

留空或不信任任何代理是安全默认值。未配置时，Space 会把所有请求都记在代理地址名下，导致某一台手机登录失败过多时连带触发所有手机的限流。

如果代理运行在另一台机器上，请填写该机器的 IP 地址或 CIDR 网段，而不是 `127.0.0.1`。在桌面端对话框中清空受信任代理字段表示不信任任何代理，在不确定代理地址时保持留空最为安全。

反向代理必须用真实客户端地址覆盖 `X-Forwarded-For`，而不是透传上游发来的链条。Space 只会采信来自 `NEHA_TRUSTED_PROXIES` 中代理的最后一个地址；若代理原样转发了客户端伪造的旧请求头，就会绕过按地址限流。正确覆盖请求头的 Nginx 配置见[终止 TLS](../deploying.md#terminate-tls)。

通过中继连接的 Space 不使用 `NEHA_TRUSTED_PROXIES`：中继会通过隧道传递访问者地址，且 Space 只接受中继分配的 `Host`。在中继模式下请将 `NEHA_TRUSTED_PROXIES` 保持为空。

只填写你自己控制的代理地址，切勿将 7337 端口直接暴露到网络中：回环监听并非公网端点，所有外部请求都应经由代理进入。

## 两个访问来源

启用远程访问的本地 Space 会同时提供两个浏览器源：

| 来源 | 地址 | 用途 |
| --- | --- | --- |
| 回环地址 | `http://neha-<hash>.localhost:<port>` | 桌面应用、本地电脑配对以及本机直接访问 |
| 外部地址 | `https://<slug>.<relay-domain>` 或 `https://<host>` | 手机或其他电脑经由中继或反向代理访问 |

两个来源访问的是同一个 Space 及其 API，但各自维护独立的浏览器 Cookie，因此在其中一个来源登录不会自动让另一个来源登录。普通退出登录仅注销发起请求的浏览器会话；如需同时注销另一个来源，请选择全部设备退出登录、修改密码或撤销对应会话。

外部来源绝不会替代回环来源。这样本机在断网时依然可以正常使用，本地电脑配对也始终走回环地址。

## 使用二维码连接手机

1. 在电脑上通过回环地址登录 Space。
2. 在本地 Space 中打开**设置 → 账号与安全**（个人本地 Space 中为**设置 → 设备与连接**）并选择**连接手机**，或在终端中运行 `neha connect-qr`。对于托管 Space，该入口位于控制台的**账号与安全**下。
3. 用手机相机扫描二维码。手机会打开 `https://<host>/connect?pair=<nonce>`，其中 `<host>` 为你的中继子域名或反向代理主机名。
4. 在手机页面点击**请求连接这台设备**，手机会显示一个 8 位连接码。
5. 电脑端会显示手机名称与相同的连接码。核对一致后点击**同意**。
6. 手机随即完成登录。新会话会出现在账号的会话列表中，你可以像管理其他会话一样随时撤销它。

二维码链接有效期为 5 分钟。无法扫码的手机也可以直接打开外部地址并在页面上发起连接请求，再将手机上的连接码输入到电脑弹窗中或执行 `neha device approve <code>` 完成批准。

即使配对链接泄露，攻击者最多只能在电脑弹窗中触发一条连接请求；未经你在电脑端批准，链接本身不会授予任何权限。

### 从终端连接

`neha connect-qr` 会以二维码和纯文本形式打印配对链接，本身不会自动批准任何请求：不带 `--watch` 时，需另行执行 `neha device approve <code>` 批准手机；加上 `--watch` 后，终端会等待手机发起请求，显示设备名与连接码并询问 `Approve <client> (CODE)? [y/N]`，输入 `y` 即可让手机登录。

### 将页面添加到主屏幕

手机连接并登录后，打开 Space 并将其添加到主屏幕，即可获得全屏体验并接收推送通知：

- 在 iPhone 和 iPad 上，用 Safari 打开 Space，轻点分享图标，然后选择**添加到主屏幕**。
- 在 Android 上，用 Chrome 打开 Space，打开菜单，然后选择**安装应用**或**添加到主屏幕**。

请添加 Space 页面本身，不要添加登录页。多 Space 部署中请分别在各个 Space 自己的地址上添加：每个 Space 会安装为独立应用，在 iPhone 和 iPad 上可以将图标放进同一个主屏幕文件夹。不要把部署控制台添加到主屏幕。在 iPhone 和 iPad 上，Web Push 仅在主屏幕应用中可用（需要 iOS 16.4 或更高版本）：请从主屏幕图标打开 Space，再进入**设置 → 偏好设置 → 通知**开启推送，详见[消息通知](../notifications.md)。

主屏幕图标名称与 Space 名称一致（本地 Space 默认使用电脑名称）。在 iPhone 和 iPad 上，iOS 会在添加时固定图标名称；如果之后重命名了 Space，请刷新或重新打开它，删除旧的主屏幕图标后再重新添加以更新名称。

## 故障排查

| 现象 | 排查方向 |
| --- | --- |
| `Relay status: auth_failed` | 中继拒绝了邀请令牌。请核对令牌是否与中继端的 `NEHA_RELAY_TOKEN` 或 `tokens.toml` 配置一致。 |
| 持续输出 `Relay status: disconnected` | 电脑无法连接到中继地址。检查 URL、DNS、443 端口以及 `https://relay.example.com/healthz` 是否可达。 |
| 返回 `403` 并提示 Host 错误 | 反向代理修改或丢弃了 `Host` 请求头。请原样转发原始主机名。 |
| 返回 `403` 并提示 Origin 错误 | 页面来源与 Space 解析的地址不一致。请通过外部 `https://` 地址访问，并确认 `--domain` 与该主机名一致。 |
| 页面能打开，但登录失败 | 反向代理转发了明文 HTTP 或改写了 `Host`，导致浏览器 `Origin` 不匹配。请使用外部 HTTPS 地址，规则见[两个访问来源](#两个访问来源)。 |
| 浏览器提示证书警告 | 代理提供了其他域名的证书或尚未签发证书。请为与 `--domain` 完全一致的主机名申请证书。 |
| 中继子域名出现证书警告或 `503` | 中继因隧道未在线而对 Caddy 按需证书校验返回了 `403`，或 DNS 缺少泛解析 `A` 记录。详见[自托管 Neha 中继服务](../relay.md#troubleshooting)。 |
| `neha connect-qr` 提示 Space 没有远程地址 | Space 既未开启直连访问，也未配置 Web 地址。请带上 `--direct`，或配合 `--relay`、`--domain`、`NEHA_PUBLIC_URL` 启动，并在隧道地址变化后重启。 |
| 手机提示电脑可能离线或已休眠 | 本地 Space 未运行或电脑进入休眠。重新打开桌面应用或启动 `neha serve` 后再试。 |
| `--relay official` 被拒绝 | 未配置官方托管中继，请改为传入你自托管的中继地址。 |
| 电脑弹窗中始终看不到手机请求 | 二维码链接 5 分钟后已过期，或手机打开了之前运行遗留的旧链接。请重新生成新的二维码。 |
