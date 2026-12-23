# 页面

[English](../pages.md) | [简体中文](pages.md)

页面（Page）是 Bot 在聊天中为你生成的持久化 HTML 报告。与普通文件不同，页面拥有独立的标题、版本记录和共享设置。内容由 Bot 编写，但所有权归你，并由你决定谁可以阅读。

![Neha 桌面端界面，左侧为聊天中的自定义内联卡片，右侧为交互式页面](../assets/zh-CN/hero-desktop.webp)

如果只需要在对话中直接展示轻量的结构化摘要——例如指标卡片、键值详情、状态徽章、进度条、局部标签页、可折叠区块，以及复制、填入输入框或打开链接的快捷操作与对话中的图片——Bot 可以直接使用 `present_card` 发送声明式视图卡片。详情行与底部操作可以打开 `https:`、本机 `http:` 或 `mailto:` 链接，一张卡片最多可展示四张属于同一对话的 PNG、JPEG、WebP 或 GIF 图片；卡片不会嵌入远程图片，也不会执行代码。如果需要在消息、画布或卡片中直接嵌入图表或数据可视化，Bot 可以输出围栏代码块 ```` ```mermaid ````（支持 `flowchart`、`sequence`、`state`、`class`、`er`）或带内联 `data.values` 的 ```` ```vega-lite ```` JSON 图表；读者可以在渲染图形与源码之间切换或直接复制源码，语法无效或超大的代码块会自动回退为普通代码显示。当交付物需要多区块自定义 HTML、版本更新、独立共享或离线 HTML/PDF 导出时，使用页面最为合适。

## 请求生成页面

在聊天中直接让 Bot 生成一份报告：

```text
Make me a one-page Q3 report with the numbers in the table and a short summary.
```

Bot 会在自己的工作目录中编写 HTML，并通过 `neha page save` 保存。首次保存会在聊天中发出一条页面卡片，点击卡片即可打开该页面。

数据有变化时，直接让 Bot 更新同一份页面即可。Bot 保存新版本后，聊天中的卡片会提示**有新的更新**。点击卡片始终打开最新版本，而聊天记录本身不会被改写。

## 阅读页面

在宽屏设备上，页面会铺满主内容区，点击返回即可回到聊天；在手机上会全屏打开，同样通过返回控件回到聊天。

页面在严格的沙箱环境中运行。内联样式与脚本可以正常工作，但页面无法访问网络、无法调用 Space 接口、无法打开表单或弹窗，也不能跳转客户端页面。依赖外部站点资源的页面无法加载这些外部资源。

## 导出、演示或打印

所有读者都可以从页面查看器的导出菜单将当前版本下载为单个离线 `.html` 文件，或选择**打印或另存为 PDF**。所有者看到的是**共享与导出**按钮；非所有者读者看到的是**导出**按钮（仅含下载和打印）；在单人本地 Space 中，所有者的按钮同样显示为**导出**，并隐藏共享与公开链接区块。打印功能通过 Space 提供的专用打印文档（`/api/pages/<id>/print`）与受控打印触发器完成，从而只打印完整页面内容而不带入查看器控件。页面内容始终隔离在沙箱 iframe 中，客户端主文档绝不会直接渲染它。

全屏按钮会将页面切换为铺满视口的演示模式。按一次 `Escape` 先退出全屏演示，再按一次 `Escape` 关闭页面查看器。在宽屏设备上，查看器还可以停靠在聊天右侧形成分屏视图；聊天侧保留输入框与草稿，且 Bot 保存新版本时页面会原地刷新。窄屏设备则保持全屏浮层与返回操作。

所有者还可在 `…` 菜单中使用**重命名**与**删除**。非所有者读者仅显示返回、导出与全屏控件，不含重命名、删除或共享选项。

## 共享页面

在私聊中新建的页面默认仅所有者本人可见；在群聊中新建的页面默认拥有群组访问权限，该群组的所有成员均可阅读。

在页面查看器中点击**共享**（或**共享与导出**），可以选择以下范围之一：

- **私有** — 仅自己可见。
- **指定成员** — 你与所选的 Space 成员可见。
- **整个 Space** — Space 中的所有成员可见。

在个人本地 Space 中，页面查看器会隐藏共享入口和访问范围标签，但所有者仍可重命名与删除页面。

查看器与 `neha page share` 只提供上述三种范围，不提供“群组”选项。群聊中创建的页面初始为群组访问权限；一旦改选私有、指定成员或整个 Space，就会脱离群组权限，且客户端不支持再切回群组访问权限。

能够阅读来源聊天的人不会自动获得页面访问权，能够使用该 Bot 的其他成员也不会自动获得访问权。无权访问的用户在聊天中只会看到一张不显示标题的私有页面卡片。

共享变更在下次读取时立即生效；移除某人的访问权限会立刻关闭其正在打开的页面并拦截其 HTML 请求。

### 公开只读链接

托管部署（无论是单机部署还是集群部署，单 Space 还是多 Space）都可以允许页面所有者将当前版本发布为公开只读链接。部署必须通过 `NEHA_PUBLIC_PAGES_ORIGIN`（或 Space `config.toml` 中的 `[public_pages].origin`）指定一个独立的公开源地址；配置该源后，`allow_public_page_links` 默认为 `true`，除非显式设置 `NEHA_ALLOW_PUBLIC_PAGE_LINKS=false`（或 `allow_public_page_links = false`）；未配置独立源时，公开链接默认关闭。若未配置独立源、显式关闭开关，或在任何本地 Space 中，查看器都不会显示公开链接控件，CLI 命令也会拒绝开启。本地 Space 保留离线 HTML 与 PDF 导出能力，绝不会上传公开快照。

在单机单源（SingleOrigin）部署中，公开链接路径为 `/p/<token>`；在多 Space 子域名部署与所有集群部署中，路径为 `/p/<space_id>/<token>`，其中 `<space_id>` 是不可变的 Space ID：即使日后更改 Space 地址，已发布的链接也不会失效，且公开源通过 Space 目录直接路由到拥有该快照的 Space，无需维护跨 Space 的令牌索引。在集群部署中，每个网关优先读取 `NEHA_GATEWAY_PUBLIC_PAGES_ORIGIN`（未设置时回退到共享的 `NEHA_PUBLIC_PAGES_ORIGIN`）。公开源的主机名必须与部署根域名不同，在多 Space 部署中还必须位于 `<address>.<domain>` 泛域名之外；启动时会拒绝域名冲突的配置，确保公开页面绝不会与控制台或 Space 共享 Cookie。独立源与反向代理配置见[存储配置](../storage.md#public-page-origin)。

部署开启该能力后，**共享与导出**弹窗中会出现**公开只读链接**区块：点击**开启公开链接**会发布当前快照并展示链接、复制按钮和二维码；点击**关闭公开链接**经二次确认后会立即删除已发布的副本。任何拿到链接的人无需登录即可阅读该快照。每次所有者开启公开链接或 Bot 保存新版本时，链接对应的快照都会更新为最新版本；页面被关闭链接或删除后会立即停止响应。如果成员离开 Space 且共享页面转移给所有者，其公开链接会随转移一并撤销。

原始令牌只存在于公开链接及所有者的加密 Space 密钥存储中，绝不会出现在聊天记录、命令返回或日志里。开启操作只返回页面写入结果而不直接返回链接，客户端随后通过 `page_show` 读取链接。公开源仅开放公开快照路由，不提供任何 Space API、Cookie 或已登录路由；其响应在沙箱中运行、标记 `noindex`/`nofollow`、不发送 Referer，也不访问数据库或 Cookie。Space 自身域名绝不会提供公开快照路由。

公开 Bot 模板链接共用同一个独立公开源与隔离边界，路径位于 `/t/<token>`（单机单源部署）或 `/t/<space_id>/<token>`（多 Space 子域名或集群部署），并提供 `/download` 用于下载 `.neha-bot` 文件。它只提供模板的只读快照而不暴露来源 Space，所有者可随时原地更新、撤销链接或通过删除 Bot 使其失效。详见[Bot 模板](../bot-templates.md)。

## 重命名或删除

所有者可在查看器或 `…` 菜单中重命名页面。重命名仅修改标题，不会新增版本。

删除页面会立即让所有读者失去访问权，撤销所有共享与公开链接，清除公开快照与加密令牌，并使聊天中的卡片变为不可用。Space 内部保留已存储的 HTML，但任何读者都无法再访问。

## 在 Bot 的资料库中查看

点击聊天顶栏的 Bot 名称打开概览侧栏，然后切换到**资料库**。这里列出了你有权阅读的所有页面以及 Bot 在你的聊天中交付的文件。可按全部、页面、文件或已共享筛选（个人本地 Space 不显示“已共享”筛选）。

可将常用条目置顶以固定在列表最上方。置顶状态归属于你本人，而非页面或 Space：它会跟随你的账号同步到所有设备与 CLI，单个资料库最多可置顶 50 项。置顶不会长于原条目生命周期：页面或文件被删除，或你失去访问权限时，它会自动从置顶列表中移除。其余条目按今天、本周与更早分组展示。从资料库打开页面同样使用页面查看器并展示最新版本。

当资料库中至少有一项内容时，顶部会显示独立的搜索框，支持在保持当前类型筛选的同时按页面标题或文件名过滤已加载条目；清空搜索词后恢复置顶与时间分组视图。

## 从 CLI 管理

```bash
neha page list --bot "$BOT_ID"
neha page list --bot "$BOT_ID" --json
neha page show "$PAGE_ID"
neha page show "$PAGE_ID" --json
neha page get "$PAGE_ID" --out report.html
neha page get "$PAGE_ID" > report.html
neha library pin --bot "$BOT_ID" --page "$PAGE_ID"
neha library unpin --bot "$BOT_ID" --page "$PAGE_ID"
neha library pin --board "$BOARD_ID" --file "$FILE_ID"
neha page share "$PAGE_ID" --people "$USER_ID"
neha page share "$PAGE_ID" --space
neha page share "$PAGE_ID"
neha page share "$PAGE_ID" --public
neha page share "$PAGE_ID" --revoke-public
neha page rename "$PAGE_ID" "Q3 report"
neha page delete "$PAGE_ID"
```

用户凭证可以读取、下载（`neha page get` / 别名 `download`）并管理页面；只有 Bot 的 Shell 环境可以创建或更新页面内容（`neha page save`）。`neha page list` 与 `neha page show` 默认输出人类可读格式，加上 `--json` 则输出 JSON（`neha page list --bot --json` 中会包含你的置顶状态）。`neha page get` 通过 `--out <PATH>` 写入目标路径（传入 `-` 或省略时，用户端直接将原始 HTML 输出到标准输出，Bot Shell 中则写入工作区）。`neha library pin` 与 `neha library unpin` 需通过 `--bot` 或 `--board` 指定资料库，并通过 `--page` 或 `--file` 指定条目；加上 `--json` 可输出 JSON 结果。

## 限制

- 单个页面版本大小上限为 2 MiB。
- 页面标题长度上限为 200 字节。
- 页面不支持主动选择群组共享，也不提供历史版本查看器。
- 单个资料库中每位用户最多可置顶 50 项。
