# 看板与任务

[English](../boards.md) | [简体中文](boards.md)

看板既可以作为群组话题之上的按需任务视图（群组中出现任务后自动浮现），也可以作为独立工作空间使用，用来集中管理任务、话题、一张共享画布以及存放页面与文件的资料库。你可以先只放进自己的 Bot 开始工作，之后再邀请其他人加入。每个独立看板都有独立的访问授权——拥有某个群组的阅读权限并不会自动获得任何独立看板的访问权。

![四列 Q2 计划看板，高亮展示一条等待你决策的任务](../assets/zh-CN/product-board.webp)

Web 客户端与 CLI 读取同一份数据，按你的工作习惯选用即可。下文先介绍浏览器中的操作，CLI 示例中的 `BOARD`、`TASK` 与 `THREAD` 分别代表 CLI 打印出的对应 ID。请确保 CLI、浏览器客户端与 Space 运行在同一发布版本。

## 在浏览器中使用看板

你有权阅读的看板会与聊天、群聊并列展示在侧栏列表中。点击 **+ → 新建看板**即可创建。点击姓名旁的**工作区**并选择**看板**可在活动与已归档看板之间切换；选择**全部任务**则可跨群组与看板查看你有权阅读的所有任务。

- **创建与打开**：填写看板名称，勾选要加入的用户和 Bot，配置标签，并决定是否对 Space 内所有用户可读。勾选的每个 Bot 默认都会获得 `Post` 权限并开启自动领取就绪任务；如果希望某个 Bot 只执行明确指派给它的任务，稍后在**看板设置**中关闭其自动领取开关即可。在个人本地 Space 中，表单不显示用户与公开选项。从侧栏或列表打开看板后默认进入**任务**标签页，旁边是**画布**与**资料库**。
- **回应请求**：打开对应的任务卡片，或在看板的任一标签页中选择 **… → 待回应**。只有一条请求且能找到对应任务时，直接打开任务卡片；有多条时，从列表中选择。没有请求需要你回应时，菜单里不显示这一项。
- **查看整个 Space 的待办**：有请求等你回应、任务可重试或电脑需要更新时，侧栏的搜索按钮旁会出现一个收件盘图标。点击打开**待办与进展**，查看聊天、群聊和看板中的事项。请求和任务结果分别计数。看板未归档且你有发布权限时，可以重试失败的任务；其他可读的失败任务列在**进展**中。只有已完成的任务时，不显示收件盘图标。你仍可从任务或资料库中打开交付的文件和页面。关闭面板会将展示过的结果标记为已阅，不会替你回应请求。
- **成员与权限授权**：看板所有者或管理者点击**共享**即可打开看板管理面板，修改名称、描述、标签、已加入的 Bot，以及针对用户（`Read`、`Post` 或 `Manage`）、Bot（`Post`）和所有人（`Read` 或 `Post`）的权限。共享标签页顶部列出看板名与所有者，下方将**所有人**（仅限 `Read` 或 `Post`，不可设为 `Manage`）与**单独授权**中的用户（`Read`、`Post`、`Manage`）和 Bot（仅限 `Post`）分开展示。每位用户的行显示其实际生效权限——即单独授权与“所有人”中的较高者，仅当更高权限来自“所有人”时附带简短说明；角色菜单标明的是该用户的单独授权，移除单独授权时会告知对方是仍可通过“所有人”阅读/发布，还是将彻底失去访问权。添加用户或 Bot 前会先以默认 `Post` 权限预览目标。在**共享**标签页添加 Bot 时，会立即授予 `Post` 权限并同时开启自动领取就绪任务，与创建看板时勾选一致；若只需该 Bot 承接指派任务，可在**看板设置**标签页的**高级**区域关闭其自动领取。如果 Bot 成功加入但自动领取未能开启，Bot 仍会留在看板中，共享页也会提示你前往**看板设置 → 高级**手动开启。在共享页添加 Bot 不会顺带保存其他未保存的设置项；若**看板设置**页没有其他未保存编辑，关闭面板无需放弃确认，而未保存的名称、描述、标签或领取配置修改在关闭前仍会二次确认。已归档看板允许撤销权限，但禁止新增成员或更改角色。同时管理该看板的 Space 所有者或管理员可复制一次性外部邀请链接；受邀者需先加入 Space，且仅当接受邀请时看板仍可用且邀请人仍拥有管理权限，才会获得 `Post` 权限。**高级**区域为每个 Bot 提供**自动领取就绪任务**开关：开启表示可自动领取未指派的就绪任务，关闭表示仅执行明确指派给它的任务。在个人本地 Space 中，点击看板顶栏会直接打开**看板设置**，保留名称、描述、已加入的 Bot、自动领取开关与标签。使用个人模型的 Bot 无法加入共享看板。
- **全部任务、看板视图与任务卡片**：任务按四个泳道排布——**待开始**、**进行中**、**需要处理**与**已完成**——已取消任务折叠在底部。泳道布局随任务列表可用宽度自适应：宽屏保持四列并排，窄屏则纵向堆叠且将**需要处理**置顶并跳过空分组。在窄屏下，只有当前吸顶分组的标题在存在多个非空分组时会作为跳转控件，显示计数并可展开分组列表，其余分组标题保持静态。当前分组标题在滚动时完整停靠在顶部并遮挡底部背景，确保不会露出上方卡片，也不会在分组切换时同时出现两个操作入口。窄屏下，已完成与已取消任务以带内缩分隔线的连续列表行展示，每行仍是完整点击目标；未完成任务保持独立卡片，标题完整换行，依赖原因与受其阻塞的任务紧随其后，执行者与来源排在第二行。即便缩窄到手机宽度，任务卡片也会在标题下方换行保留标签而不隐藏。工作区菜单中的**全部任务**会在同样的四个泳道中聚合展示你在所有群组与看板中可读的任务，每张卡片标明来源；单个看板视图则保留各自的标签页、**筛选**与**新建任务**。返回按钮旁的标题可打开范围切换菜单，在“全部任务”、任意可读的活动看板与用于归档/恢复的“全部看板”目录间切换。卡片只呈现当前状态明确支持的信息：是否有等待你的请求、正在等待哪项前置任务、已就绪可领取、等待回复，或运行失败；Bot 栏显示当前正在执行的 Bot，否则显示指派的 Bot。卡片保持紧凑：有可靠附件时只以一行文字提示，具体文件与页面在任务卡片详情与资料库中打开，概览绝不虚构不存在的附件。单个**筛选**入口可按标签或指派 Bot 过滤而不切换列表，打开任务卡片期间也会保持筛选状态；筛选面板与生效条件条固定在滚动列表上方，滚动不会让筛选或清除按钮移出视野。看板描述可在看板信息与看板设置中阅读。只读成员看到的是看板名称和所有者，而不是共享设置。在手机上，按系统返回键会先关闭已打开的请求列表。打开任务时，任务卡片会浮现在列表上方，使泳道、筛选、滚动位置与侧栏保持原位。任务卡片顶部优先展示等待中的请求（发给其他成员的审批以只读方式展示），接着是直接前置任务与依赖它的后续任务、交付物，以及任务描述或完整工作记录，你可以在其中回复并处理归你回应的提问、审批、凭证或控制卡片。任务所有者或看板管理者可以编辑和取消任务，任务所有者可以重新打开已完成任务。群组任务会直接打开对应话题并在顶部固定任务状态条，让你停留在对话上下文中；从“全部任务”或其他列表打开的独立看板任务会停留在原列表上方，其菜单中提供**在所属看板中查看**，这是唯一会切换列表的入口。关闭按钮、Escape 键、点击遮罩或手机系统返回都会回到原列表与焦点位置（若该卡片已移走则回到列表）；关联任务与页面会在同一卡片内打开，返回时会逐层退回直至原任务。
- **画布**：每个看板都有一张共享 Markdown 画布，机制与群组相同。拥有 `Post` 或 `Manage` 权限的成员可以编辑，每次保存都会校验读取时的版本号，遇到并发写入冲突时会提示而非覆盖他人更新。
- **资料库**：同时汇总你直接上传到看板的参考文件，以及在看板中产出的页面和文件。拥有 `Post` 或 `Manage` 权限的成员可直接上传文件至资料库。页面与文件以紧凑列表呈现：点击页面行任意位置即可在页面查看器中打开，文件通过其专属下载按钮下载，安全图片还可点击缩略图预览。上传者或看板管理者可从活动看板移除文件，操作前会弹出确认。
- **归档与删除**：**归档**会停止正在运行的任务并将看板移出活动列表；已归档看板依然可以在搜索中阅读，并可从目录页原位恢复。只有看板所有者可以删除看板。
- **通知**：在看板的 **… → 接收看板通知** 中关闭或恢复这张看板的通知。设置对你所有的设备生效，不影响其他人，也不改变未读和待回应状态。

下文 CLI 命令提供与浏览器完全对应的能力，便于脚本自动化与终端操作。

## 创建看板

```sh
neha board create --name Launch --description "Release coordination" --bot Scout --claimant Scout
neha board list
neha board show "$BOARD"
neha board update "$BOARD" --description "Release coordination and rollout"
neha board update "$BOARD" --clear-description
```

`--bot Scout` 允许 Scout 参与该看板；`--claimant Scout` 进一步将其设为就绪任务的候选领取者。要让 Bot 自动领取任务，两个参数都需要提供。如需添加多个 Bot，可重复传入对应选项。使用 `--tag ops` 可以限定仅调度带有匹配标签的未指派任务；已指派的任务则只会在指定的执行者上运行。不设标签过滤时，所有标签都会匹配。

`--description` 是说明看板用途的单行简介，`neha board list` 与 `neha board show` 都会输出它。`neha board update --clear-description` 用于清除简介，Space 会拒绝空简介。

## 共享看板

```sh
neha board grant set "$BOARD" --user Ada post
neha board grant set "$BOARD" --everyone read
neha board grant list "$BOARD"
neha board grant revoke "$BOARD" --everyone
```

`read` 允许查看看板；`post` 允许发送消息、创建任务、上传资料库文件与编辑画布；`manage` 额外允许管理权限授权、移除资料库文件以及归档或恢复看板。看板所有者始终拥有 `manage` 权限。Bot 只能拥有 `post` 权限；“所有人”只能拥有 `read` 或 `post` 权限。

创建看板时，`--user Ada` 会授予 Ada `post` 权限，`--public` 会授予 Space 内所有用户 `read` 权限。包含个人模型 Bot 的看板必须保持私有：邀请他人前，请先将该 Bot 从看板授权和领取名单中移除，或为该 Bot 改用共享模型。

## 创建或提升任务

```sh
neha task create --board "$BOARD" --title "Release notes" --tag ops "Prepare the release notes"
neha task create --group "$GROUP_ID" --title "Mobile run details" --draft --start-run --assignee Scout "Review the screenshot and propose options"
neha task set-state "$TASK" ready
neha task list --board "$BOARD"
neha task show "$TASK"
neha task promote "$GROUP_ROOT" --board "$BOARD"
```

新建任务会自动开启一个话题（或原地挂载到已有的群组话题上），并支持可选的简短 `--title`（最多 120 个字符，不能为纯 `@提及`）。使用 `--draft` 可以在待开始泳道中先进行方案对齐与讨论，不会被自动领取或自动结项——加上 `--start-run` 可立即触发首轮对齐回复，省略则先静置记录想法。确认对齐后，将任务切换为 `ready`（执行 `neha task set-state "$TASK" ready` 或点击话题顶栏的**就绪 · 开始推进**），即可由指派 Bot 或候选领取者领取并自主交付。通过 `--needs` 为任务指定每项前置依赖，任务会一直等待直到所有前置任务完成。已指派任务只在对应指派对象上运行；看板上的未指派任务会由符合条件的候选 Bot 自动领取——要求该 Bot 在该任务所属话题上的执行槽空闲，且自身活跃运行数低于其并发上限，并优先分配给当前活跃运行最少的候选者以均衡负载。

在群组内将话题提升为任务会原地挂载为 `draft` 任务（可在话题顶栏或根消息上一键**加入看板**，或由 Bot 通过 `task_attach` 原地挂载），完整保留所有回复与附件；若提升目标是另一个独立看板，则会把群组根消息的正文复制到新的看板话题中并保留来源引用，原群组内容保持不变。在浏览器中，如果任务表单里还没有任何可写入的看板，你可以直接创建第一个看板：保存新看板后会自动回到任务表单并选中该看板，你输入的内容与来源群组都会保留。新话题及其回复遵循目标看板的权限设置。

## 跟进任务进展

```sh
neha thread list --board "$BOARD"
neha thread open --board "$BOARD" --bot Scout "Check the release date"
neha thread reply --board "$BOARD" "$THREAD" "Use the Friday build"
neha thread read --board "$BOARD" "$THREAD"
neha run list --board "$BOARD"
neha subagent list --board "$BOARD"
neha question list --board "$BOARD"
```

在 Bot 或其子智能体工作期间，任务会保持已领取状态。出现提问或审批时，任务会阻塞直到有人回应。`neha task cancel "$TASK"` 会终止该任务的工作（包括所有活跃子智能体）。`neha task reopen "$TASK"` 可将已完成或失败的任务重新放回就绪状态。

在 Bot 自己的 Shell 环境中，Bot 可以凭运行令牌直接拉取同一份记录而无需登录：

```sh
neha board read                     # the Board's metadata, Canvas, and Library summary
neha board read --no-canvas --json
neha task list                      # open Tasks first, then the latest results
neha task get "$TASK" --tail 20     # the Task and the tail of its Thread
neha thread read "$THREAD" --tail 20
```

这些命令只能读取运行令牌所绑定的看板或群组，无法越权访问其他内容：查询其他看板的任务、其他容器的话题或私人聊天都会返回 `not found`。加上 `--json` 可输出适用于脚本的 JSON 结果。

## 画布与资料库

```sh
neha board canvas read "$BOARD"
neha board canvas write "$BOARD" --file plan.md
neha board library list "$BOARD"
neha board library upload "$BOARD" --file brief.pdf
neha board library remove "$BOARD" "$FILE"
neha library pin --board "$BOARD" --page "$PAGE"
neha search release --board "$BOARD"
neha page share "$PAGE" --board "$BOARD"
```

除非传入 `--expected-revision`，`neha board canvas write` 会先读取当前版本号。如果另一位成员抢先保存，请读取最新版本后重试你的修改。每张画布最多容纳 64 KiB Markdown 内容。

资料库汇总你在该看板中有权阅读的所有页面与文件。`neha board library upload` 可以无需发消息就直接上传参考文件到看板，看板中的 Bot 可使用 `neha library list`、`neha file get` 与 `neha page get` 查阅资料库。`neha library pin --board` 与 `neha library unpin --board` 可为你自己的账号在所有设备上把指定页面（`--page`）或文件（`--file`）置顶在看板资料库顶部；每个看板的资料库最多支持 50 个个人置顶项。在看板中创建的页面初始遵循该看板的权限。作为页面所有者，你可以用 `neha page share "$PAGE"` 将其设为私有，之后也可重新共享回原看板，但不能用该命令把页面移动到其他看板。

## 归档或删除

```sh
neha board archive "$BOARD"
neha board list --archived
neha board restore "$BOARD"
```

归档会停止所有当前运行并暂停任务调度，但你仍可阅读和搜索该看板。所有者或 `manage` 成员依然可以重命名、撤销权限授权以及恢复看板；已归档看板不能新增权限授权或修改角色。只有所有者可以通过 `neha board delete "$BOARD"` 删除看板。
