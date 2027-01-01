# 在容器中运行 Space

[English](../container.md) | [简体中文](container.md)

本指南介绍如何在一台 Linux 主机或一台 Apple Silicon Mac 上使用 Docker Compose 部署**托管 Space**。用户通过公网 HTTPS 域名上的 Caddy 访问它；Space 及其托管电脑运行在不发布任何端口的容器中。

**本地 Space** 与此不同：桌面应用会在你的电脑上启动它，并在自己的进程中运行其托管电脑。如果你需要一个可供其他人通过网络访问的服务器，请使用本指南。

同一份 `compose.yml` 可在 `linux/amd64` 与 `linux/arm64` 上运行整个服务栈，默认拉取已发布的 `ghcr.io/suraciii/neha-*` 镜像。在 macOS 上，请叠加 `deploy/compose.macos.yml`，让可变数据存放在 Docker 虚拟机中的命名卷上，而不是 VirtioFS 绑定挂载。`deploy/compose.dev.yml` 则添加用于开发的源码构建。

## 运行组件

| 服务 | 作用 | 可访问来源 |
| --- | --- | --- |
| 初始化 | 一次性创建并拥有数据、工作区与 Space 目录的所有权，随后退出 | 无 |
| Postgres | PostgreSQL 17 数据库（`neha_owner` 模式所有者 + `neha_runtime` RLS 角色） | 仅私有 `database` 网络上的 Space；Worker 无法访问 |
| Caddy | TLS 与公网源站 | 互联网通过 80 与 443 端口访问 |
| Space | 记录、API、浏览器客户端、Bot 循环、通知、Worker 生命周期 | 私有 Docker 网络上的 Caddy 与 Worker |
| Supervisor | 通过 Docker API 管理 Workspace，并创建、启动、停止和移除 Worker | 私有网络上的 Space；不发布任何端口 |
| 电脑 Worker | 一台托管电脑的文件、工具与 Shell；主动向外连接 Space | 无网络监听端口 |

Space 会为每台托管电脑创建一个 Worker。一台电脑上的多个 Bot 共用该电脑的 Worker 及其工作目录，每个 Bot 各自拥有一个文件夹。Worker 只会将该电脑的工作目录根挂载到 `/workspace`。

Space 将 `caddy` 服务信任为其 TLS 代理（`compose.yml` 中的 `NEHA_TRUSTED_PROXIES=caddy`），因此登录限制会按每个客户端的转发地址计数。Caddy 仅与 Space 共享内部网络，并在该网络中拥有动态地址范围之外的固定地址；单独重建代理容器不会让 Space 继续指向过期地址。如果你在这个服务栈之外替换代理，请重启 Space。

## 环境要求

- 一台安装了 Docker Engine 与 Compose 插件的 Linux 主机（`amd64` 或 `arm64`），或一台装有 OrbStack、Docker Desktop 或 Colima 的 Apple Silicon Mac。macOS 服务栈需要 Compose 2.24.4 或更高版本，以支持 `deploy/compose.macos.yml` 中的 `volumes: !override` 合并。
- 一个 A 或 AAAA 记录指向该主机的 DNS 名称。多 Space 部署还需要泛域名 `*.<domain>` 记录与泛域名证书。
- 互联网可访问 80 与 443 端口，用于 Caddy 申请证书和转发流量。
- 为 PostgreSQL 与数据目录准备足够的磁盘空间。在 Linux 上，请将 Docker 卷与 Workspace 放在宿主机文件系统上，不要放在 NFS、SMB 或其他网络文件系统上。在 macOS 上，它们位于 Linux 虚拟机内部的 Docker 命名卷中。

## 拉取已发布镜像

`compose.yml` 会按 `NEHA_IMAGE_TAG` 拉取 `ghcr.io/suraciii/neha-space`、`neha-supervisor` 与 `neha-worker`。请在 `deploy/.env` 中设置它：

| 通道 | 标签 | 架构 | 保留策略 |
| --- | --- | --- | --- |
| Release | 不可变的 `:<version>`（如 `2026.12.3`），以及滚动的 `:latest` | `linux/amd64` 与 `linux/arm64` | 永久保留 |
| Nightly | 不可变的 `:nightly-YYYYMMDD-g<sha7>`，以及滚动的 `:nightly` | 仅 `linux/amd64` | 快照保留 14 天，且至少保留最新的 3 个版本 |

当前 Release 请使用 `latest`，生产环境请固定到精确的 Release 标签（如 `2026.12.3`），每日构建则使用 `nightly` 以跟随 `main`。Nightly 镜像仅在 `linux/amd64` 上运行；在 `linux/arm64` 主机上请使用 Release 镜像。`deploy/.env.example` 将 `NEHA_IMAGE_TAG` 默认设为 `latest`。请确保服务栈中的每个镜像（包括 `neha-worker`）都使用同一标签。

```bash
cd deploy
docker compose pull
docker compose up -d
```

`NEHA_IMAGE_REGISTRY` 默认为 `ghcr.io/suraciii`，仅在使用镜像源时覆盖它。如果部署在部署管理员升级之前不得变更，请固定到精确版本。

发布产物包含 `neha-space`、`neha-supervisor`、`neha-worker`、用于可选二进制注入的 `neha-worker-bin`、用于 Kubernetes Supervisor 的 `neha-supervisor-k8s`，以及用于自托管中继的 `neha-relay`（[运行 Neha 中继](../relay.md)）。此 Compose 服务栈将 Space 与 Supervisor 作为服务运行。托管电脑首次唤醒时，Supervisor 会在后台按需拉取 `neha-worker`，因此 `docker compose pull` 不会拉取 Worker 镜像。基础服务栈为此拉取设置了 `NEHA_WORKER_PULL_MISSING=true`。

## 构建镜像

源码构建用于开发和发布试用。在仓库根目录运行：

```bash
REGISTRY= TAG=dev PLATFORMS="linux/$(uname -m)" \
  docker buildx bake -f deploy/docker-bake.hcl --load
```

默认 bake 会并行构建 `neha-space:dev`、`neha-supervisor:dev`、`neha-worker:dev` 与 `neha-worker-bin:dev`，使用 `release-fast` 配置。`REGISTRY` 默认为 `ghcr.io/suraciii`；将其设为空即可使用这些本地名称，`deploy/compose.dev.yml` 正是使用它们。`TAG` 选择不可变的版本标签，`EXTRA_TAGS` 追加逗号分隔的通道标签（如 `latest` 或 `nightly`），`PLATFORMS` 默认为 `linux/amd64,linux/arm64`。配合 `--load` 使用 `PLATFORMS="linux/$(uname -m)"` 会为本机构建镜像并加载到本地 Docker 守护进程。传入 `CARGO_PROFILE=release` 可启用完整的 ThinLTO 优化，也可以使用 `docker build` 分别构建各个目标：

```bash
docker build -f deploy/space.Dockerfile -t neha-space:dev .
docker build -f deploy/space.Dockerfile --target worker -t neha-worker:dev .
docker build -f deploy/space.Dockerfile --target worker-bin -t neha-worker-bin:dev .
docker build -f deploy/space.Dockerfile --target supervisor -t neha-supervisor:dev .
```

Space 与 Worker 镜像以 UID 10001 运行。`deploy/space.Dockerfile` 的 `supervisor`、`worker` 与默认 `space` 目标各自只编译自己的二进制文件（分别为 `neha-supervisor-docker`、`neha-worker` 与 `neha`），并位于共享同一组 BuildKit Cargo 缓存挂载的目标阶段中。直接运行 `docker build` 时，`CARGO_PROFILE` 默认为 `release`。

`supervisor` 目标会跳过浏览器客户端构建，并以 `root` 身份运行 `neha-supervisor-docker --mode standalone`，以便管理 Docker socket 与工作目录。构建过程需要网络访问以下载 Rust 与浏览器依赖。首次构建需要几分钟；之后的构建会复用 BuildKit 层与 Cargo 缓存。

所有目标都会为 `linux/amd64` 与 `linux/arm64` 构建；bake 文件默认请求这两种架构，发布工作流会将它们推送到同一个清单下。在 Apple Silicon Mac 上运行 `docker build` 会生成 arm64 镜像。Worker 的 `uv` 下载会根据 BuildKit 的 `TARGETARCH` 选择架构，在 BuildKit 未设置时回退到 `dpkg --print-architecture`，并拒绝 `amd64` 或 `arm64` 以外的任何架构。

默认的 `REGISTRY` 是发布镜像仓库，因此直接运行 bake 会给镜像打上 `ghcr.io/suraciii/neha-*` 标签；设置 `REGISTRY=` 可使用本地 `neha-space:dev` 名称。使用开发覆盖文件启动源码构建的服务栈：

```bash
cd deploy
docker compose -f compose.yml -f compose.dev.yml up -d
```

在 macOS 上，请在这两个文件之后再叠加 `compose.macos.yml`。开发覆盖文件会构建 Space 与 Supervisor，并使用本地打标签的 Worker；未叠加时，基础文件会继续拉取已发布镜像。

## 配置部署

```bash
cd deploy
cp .env.example .env
```

编辑 `.env`：

| 设置项 | 配置内容 |
| --- | --- |
| `NEHA_DOMAIN` | 公网 DNS 名称，例如 `neha.example.com`，不含协议或路径 |
| `NEHA_DEPLOYMENT_MODE` | 在 Compose 中默认为 `standalone`；独立部署模式将模型目录缓存保存在内存中 |
| `NEHA_COMPUTE_POOL` | 在此 Compose 服务栈中必须为 `default`：它服务一个 SingleOrigin Space，其地址固定为 `default`，因此启动时会拒绝非默认的池。池名称须匹配 `[a-z0-9][a-z0-9-]{0,31}` |
| `NEHA_COMPUTE_POOLS` | 保持与 `NEHA_COMPUTE_POOL` 相同；此 SingleOrigin 服务栈使用 `default` |
| `NEHA_HOST_DATA_DIR` | Docker 宿主机上此 `deploy/data` 目录的绝对路径，例如在 `deploy/` 目录内使用 `$(pwd)/data`；Linux 绑定挂载需要该项，macOS 命名卷服务栈不使用它。指向不同的目录树会让 Docker 静默创建一个空目录 |
| `NEHA_SUPERVISOR_TOKEN` | Space 与 Supervisor 共享的长随机密钥 |
| `NEHA_POSTGRES_PASSWORD` | 内置 PostgreSQL 17 服务使用的 URL 安全长随机密码（例如 `openssl rand -hex 24`） |
| `NEHA_DATABASE_URL` | 可选的外部 PostgreSQL 运行时 URL（`NOSUPERUSER NOBYPASSRLS`）；默认使用内置的 `postgres` 服务 |
| `NEHA_PG_INIT_DATABASE_URL` | 可选的外部 PostgreSQL 模式所有者 URL；默认使用内置的 `postgres` 服务；当模式初始化在带外执行时，可设为空（`=`）以跳过所有者侧初始化 |
| `NEHA_IMAGE_REGISTRY` | 镜像仓库，默认为 `ghcr.io/suraciii`；仅在改用镜像源时修改 |
| `NEHA_IMAGE_TAG` | Release 填 `latest`，`main` 每日构建填 `nightly`，或填写一个精确的 Release（`2026.12.3`）或 Nightly（`nightly-YYYYMMDD-g<sha7>`）快照标签 |
| `NEHA_WORKER_IMAGE` | 可选的 Worker 镜像覆盖；默认由镜像仓库、标签与 `neha-worker` 组合而成，开发覆盖文件中为 `neha-worker:dev` |
| `NEHA_WORKER_PULL_MISSING` | 在 `compose.yml` 中默认为 `true`：托管电脑唤醒时，Supervisor 会拉取缺失的 Worker 镜像。仅当所有 Worker 镜像都已预先拉取时才设为 `false` |
| `NEHA_HOSTED_COMPUTERS_PER_USER` | 每位用户默认的托管电脑数量，`3`；管理员可以覆盖 |
| `NEHA_HOSTED_COMPUTERS_PER_SPACE` | 每个 Space 默认的托管电脑数量，`10`；管理员可以覆盖 |
| `NEHA_WORKER_CPUS` | 每个 Worker 的 vCPU 数量；默认为 `2.0`，按 Worker 运行的屏幕需求设定 |
| `NEHA_WORKER_MEMORY` | 每个 Worker 的内存；默认为 `2g` |
| `NEHA_WORKER_PIDS` | 每个 Worker 的进程与线程数；默认为 `2048`，因为仅 Chromium 就会占用约一百个线程，而 cgroup 的 `pids` 计数器按线程计数 |
| `NEHA_WORKER_SHM_SIZE` | 每个 Worker 的 `/dev/shm` 大小；默认为 `256m` |
| `NEHA_WORKER_ALWAYS_ON` | 设为 `0` 时在 Worker 有工作时唤醒它；设为 `1` 时让所有 Worker 保持运行并禁用工作目录归档 |
| `NEHA_WORKER_IDLE_SECONDS` | 无工作可做的 Worker 保持运行的时间；默认为 600 秒 |
| `NEHA_WORKER_WATCHER_IDLE_SECONDS` | 静默 Watcher 检查唤醒 Worker 且没有其他工作后，Worker 保持运行的时间；默认为 60 秒，且不超过 `NEHA_WORKER_IDLE_SECONDS` |
| `NEHA_MAX_ACTIVE_WORKERS` | 可选的并发活跃 Worker 数量上限；未设置该值的独立部署 Supervisor 会根据宿主机内存估算（至少 2），而本地 Supervisor 不设限制。容量满时会排队等待唤醒，而不是让宿主机过载；资源紧张时会优先让热空闲 Worker 休眠 |
| `NEHA_MAX_QUEUE_SIZE` | 可选的同时等待活跃名额的 Worker 数量上限；默认为 `NEHA_MAX_ACTIVE_WORKERS` 的两倍，且不低于 16。唤醒时若队列已满，会将托管电脑报告为繁忙 |
| `NEHA_WORKING_DIR_ARCHIVE_IDLE_DAYS` | 托管电脑的工作目录闲置达到该天数后，将其归档到 S3 并释放其卷；`0`（默认值）表示禁用，可接受 `0` 到 `3650`。只有同时具备 S3 存储与 Kubernetes Supervisor 的集群部署才会执行归档；Docker 与 Compose Supervisor 没有归档或恢复入口，若启用该功能但缺少 S3 存储或 Supervisor，启动会被拒绝 |
| `NEHA_WORKER_ORPHAN_DISCONNECT_SECONDS` | 无法连接任何 Space 的 Worker 在退出等待 Supervisor 替换前保持等待的时间；默认为 1800 秒 |
| `NEHA_CATALOG_CREDITS_PER_USD` | 当控制平面未指定比例时，多 Space 部署默认的目录积分比例（每 `$1` 内置美元目录参考价对应的积分，`1..=100000`；默认 `1000`，例如 `720` 大致相当于 `¥1 = 100` 积分）。`neha operator credit scale` 可在控制平面上设置该比例 |
| `NEHA_HOSTED_COMPUTE_RATE_CREDITS_PER_HOUR` | 当控制平面未指定费率时，多 Space 部署默认的托管计算每小时费率（单位：积分/小时）；`0` 表示免费。`neha operator compute price` 可在控制平面上设置该费率 |
| `NEHA_HOSTED_COMPUTE_RATE_USD_PER_HOUR` | 当控制平面未指定费率时，单 Space 托管部署默认的每小时费率（单位：美元/小时）（多 Space 部署会按该部署的目录积分比例缩放后作为回退值）；`0` 表示免费 |
| `NEHA_WORKER_EGRESS` | `auto`、`restricted` 或 `open`；[Worker 出网](#worker-出网)说明了其中的权衡 |
| `NEHA_LOG` | JSON 诊断级别；默认为 `info`，设为 `debug` 可获得更多细节 |
| `NEHA_LOG_FORMAT` | 默认为 `json`；设为 `text` 便于人工阅读容器输出 |
| `NEHA_ENV` | 每条日志中的 `deployment_environment` 值；默认为 `production` |
| `NEHA_METRICS_TOKEN` | 启用 `GET /metrics` 的 32 位以上字符令牌；留空则保持关闭 |

`NEHA_HOSTED_COMPUTERS_PER_USER` 与 `NEHA_HOSTED_COMPUTERS_PER_SPACE` 设置部署默认值；管理员可以在**设置 → 电脑 → 托管电脑**中覆盖这两项。`NEHA_WORKER_IMAGE` 是 Space 要求 Supervisor 运行的镜像。

Supervisor 的 `GET /metrics` 会向持有其 Bearer 令牌的部署管理员提供 Prometheus 文本指标：`neha_supervisor_workers_active`、`neha_supervisor_workers_limit`（0 表示不限制）、`neha_supervisor_queue_depth{priority}`、`neha_supervisor_queue_wait_seconds` 与 `neha_supervisor_queue_rejections_total`。Space 自身的 `GET /metrics`（由 `NEHA_METRICS_TOKEN` 启用）会报告 `neha_space_worker_pressure_evictions_total`，表示因容量压力而停止的热空闲 Worker 数量。

此 Compose 服务栈是 SingleOrigin 部署，其唯一的计算池必须为 `default`。Host 与 Gateway 的池设置（`NEHA_LOCAL_COMPUTE_POOLS`、`NEHA_COMPUTE_POOL_GATEWAYS` 与 `NEHA_GATEWAY_POOL_ONLY`）属于 Kubernetes 集群覆盖文件；见[运行多个计算池](../cluster.md#run-more-than-one-compute-pool)。

如果公网主机名不是 `NEHA_DOMAIN` 的值，请修改 `deploy/Caddyfile`；该文件使用 `{$NEHA_DOMAIN:localhost}`。

在 Linux 上，创建用于绑定挂载的数据目录，并将其所有者设为 Space 与 Worker 用户：

```bash
mkdir -p data/workspaces data/spaces
sudo chown -R 10001:10001 data
```

一次性 `init` 服务会在 Space 与 Supervisor 启动前再次完成目录与所有权设置。它会修复全新宿主机上 Docker 以 root 身份创建 `data/workspaces` 的问题，因此首次 `up` 之后不需要再运行第二次。

两种模式都使用统一的目录布局：每个工作目录位于 `data/spaces/<space_id>/workspaces` 下，并以读写方式挂载到 Supervisor 的 `/spaces`。Supervisor 是受信任的部署基础设施，负责管理该目录树；它会解析并校验某台电脑的工作目录，然后将校验后的路径映射到 `NEHA_HOST_DATA_DIR` 中的宿主机路径供 Docker 使用。它会以 UID/GID 10001 创建缺失的工作目录根，并在重置与删除时清空或移除工作目录。它绝不会将另一个 Space 的主目录传给 Worker。它之所以以 root 运行，只是因为 Docker socket 与工作目录管理需要该权限。

在 macOS 上，不要创建 `deploy/data`；覆盖文件会忽略 `NEHA_HOST_DATA_DIR`。Docker 引擎运行在 Linux 虚拟机中，从 Mac 发起的绑定挂载会经由 VirtioFS 到达虚拟机，而 VirtioFS 中文件所有权无法映射到 UID 10001，且在大目录树上文件锁性能会下降。覆盖文件将可变的 Space 与工作目录树迁移到虚拟机原生文件系统上的命名卷（PostgreSQL 已经使用 `postgres_data` 命名卷）：

| 卷 | 容器路径 | 内容 |
| --- | --- | --- |
| `neha-space-data` | `/data` | 本地 blob、日志、配置与文件密钥 |
| `neha-workspaces` | `/workspaces` | 单 Space 的电脑工作区 |
| `neha-spaces` | `/spaces` | 每个托管 Space 的工作区 |

`init` 会创建这些根目录并一次性将其所有者设为 UID 10001。Compose 会在首次 `up` 时创建这些卷；它们会在 `docker compose down` 后保留。

Supervisor 会在启动时检查命名卷模式：它通过 `GET /version` 询问 Docker 的 API 版本，并拒绝在低于 1.45（Docker Engine 26.0）的版本上运行，因为该版本尚不存在 `VolumeOptions.Subpath`。在此模式下，它只会将某台电脑经校验的子路径挂载到 Worker 中，绝不会挂载共享卷根，从而让不同电脑与 Space 的 Worker 保持隔离。

Space 容器仅将其自身的数据树挂载到 `/data`（Linux 上为宿主机目录，macOS 上为 `neha-space-data` 卷）；Worker 模式不会读写其下的工作目录路径。这些路径由 Supervisor 拥有。在滚动升级期间，不带 `keep_data` 的批量删除只会移除容器并保留工作目录数据；只有 `keep_data=false` 才会清除这些数据。

## 启动服务栈

在 Linux 上：

```bash
docker compose pull
docker compose up -d
docker compose logs -f space
```

默认的 Compose 服务栈是单 Space 的统一部署（Unified）。当 Space 尚无账号时，它会打印一条一次性初始化链接。

在 Apple Silicon macOS 上：

```bash
docker compose -f compose.yml -f compose.macos.yml pull
docker compose -f compose.yml -f compose.macos.yml up -d
docker compose -f compose.yml -f compose.macos.yml logs -f space
```

这两组命令都在 `deploy/` 目录中运行；第二组命令会从 `compose.yml` 读取镜像、网络与 TLS 设置，并在其上叠加卷覆盖配置。源码构建的服务栈需在 `compose.macos.yml` 之前加入 `compose.dev.yml`。首次启动前请先验证合并后的配置：

```bash
docker compose -f compose.yml -f compose.macos.yml config
```

在仓库根目录中，同样的组合写作 `docker compose -f deploy/compose.yml -f deploy/compose.macos.yml ...`。单独使用 `compose.macos.yml` 永远不是有效的服务栈：它省略了基础服务与 `init` 镜像，因此执行 `config` 与 `up` 都会失败。

```text
Setup: https://neha.example.com/setup#<secret>
Open in a browser: https://neha.example.com
```

打开该链接，使用邮箱、显示名称与密码创建 Space 所有者账号，并接入模型提供商。初始化会在同一步中创建默认 Space。Bot 能够回答之前必须先接入提供商。[快速上手](quickstart.md)介绍了首次对话流程。

如需多 Space 部署，请在 `.env` 中设置 `NEHA_MULTI_SPACE=1` 与 `NEHA_CADDYFILE=./Caddyfile.multi`，并提供泛域名 DNS 记录与证书。多 Space 根部署仍使用运维令牌初始化流程。

如果 Space 已有用户，日志会改为打印登录地址。首次启动可能需要几秒钟，因为 PostgreSQL 要初始化模式，浏览器客户端也要准备就绪。

检查公网源站与部署状态：

```bash
docker compose exec space neha deployment doctor --json
```

传入 `--public-url https://neha.example.com` 可端到端验证 DNS、TLS、反向代理转发与 `/api/*` 路由。在初始所有者初始化完成之前，`doctor` 会报告 `phase: "awaiting_setup"` 且 `healthy: true`，Space 的 `/api/*` 路由会返回 `503` 与 `{"error": "setup_required"}`。这是预期响应，而非代理或负载均衡器故障。

无需翻查容器日志即可获取当前有效的一次性初始化 URL：

```bash
docker compose exec space neha deployment setup-url
```

初始化令牌在容器重启后仍然有效，直到过期或初始化完成；仅当你希望使之前的链接失效并签发新链接时才传入 `--rotate`。在浏览器中创建所有者账号后，再次运行 `neha deployment doctor --json --public-url https://neha.example.com` 确认 `phase: "ready"`。

## 在已有反向代理或负载均衡后运行

当宿主机上的 80 与 443 端口已由其他 Caddy、Nginx 或上游负载均衡器占用时，请叠加 `deploy/compose.external-proxy.yml`，而不要编辑 `deploy/compose.yml`：

1. 先以只读方式检查宿主机（80 与 443 端口、现有代理站点、可用磁盘空间与运行中的服务），不要改动无关服务。
2. 在 `deploy/.env` 中设置 `NEHA_DOMAIN`、`NEHA_HOST_DATA_DIR`、`NEHA_SUPERVISOR_TOKEN`、`NEHA_POSTGRES_PASSWORD` 与 `NEHA_TRUSTED_PROXIES`（例如 Docker 宿主机桥接网关的 CIDR，如 `172.16.0.0/12`，或反向代理的精确 IP）。如果 `7337` 已被占用，可选设置 `NEHA_LISTEN_PORT`。
3. 可选地预先拉取 Worker 镜像，使第一台托管电脑唤醒时无需等待冷下载：

   ```bash
   docker pull "${NEHA_IMAGE_REGISTRY:-ghcr.io/suraciii}/neha-worker:${NEHA_IMAGE_TAG:-latest}"
   ```

4. 不启动内置 Caddy 服务来启动服务栈：

   ```bash
   docker compose -f compose.yml -f compose.external-proxy.yml pull
   docker compose -f compose.yml -f compose.external-proxy.yml up -d
   ```

5. 将现有的宿主机代理指向 `127.0.0.1:${NEHA_LISTEN_PORT:-7337}`，并转发原始的 `Host`、`X-Forwarded-For` 与 `X-Forwarded-Proto: https` 请求头（包括 WebSocket 升级请求）。如果 TLS 在上游负载均衡器处终止，并通过 80 端口以 HTTP 到达宿主机，请在宿主机代理上显式设置 `X-Forwarded-Proto: https`。
6. 验证本地与公网路由，然后将初始化 URL 交给所有者：

   ```bash
   docker compose -f compose.yml -f compose.external-proxy.yml exec space \
     neha deployment doctor --json --public-url https://neha.example.com
   docker compose -f compose.yml -f compose.external-proxy.yml exec space \
     neha deployment setup-url
   ```

7. 当 `doctor` 报告 `phase: "awaiting_setup"` 且 `next_actions` 仅包含需人工完成的初始化交接时，先停下并等待所有者在浏览器中完成 `/setup`。初始化完成后，再次运行 `doctor --json --public-url` 确认 `phase: "ready"`，然后验证登录、WebSocket 连接与托管电脑唤醒。

## 托管电脑

新 Bot 会从其所有者的默认电脑开始运行；默认电脑是一台共享的托管电脑，由 Space 在首次使用时创建。创建电脑时只会记录该电脑：Space 会在首次有工作需要使用它时要求 Supervisor 确保其工作目录根并创建 Worker——例如一次使用该电脑的运行、一次唤醒、被观看的屏幕、受管后台进程，或 `NEHA_WORKER_ALWAYS_ON=1`。从未有过工作的电脑不会占用容器，也不会占用工作目录磁盘空间。

向 Bot 发送消息后，模型回合会在没有 Worker 的情况下开始：

1. Space 运行模型；纯文本回合永远不需要电脑。
2. 首个电脑工具会记录运行需求，随后生命周期管理器启动 Worker。
3. Worker 在私有网络上连接到 Space。
4. 该工具以及本回合的其余部分都通过 Worker 运行；运行需求持续到回合结束。
5. 在 `NEHA_WORKER_IDLE_SECONDS`（默认 600 秒）内没有运行需求、被观看或控制的屏幕、受管后台进程或唤醒保持后，管理器会再次停止 Worker。仅由静默 Watcher 检查唤醒的 Worker 则会改为在 `NEHA_WORKER_WATCHER_IDLE_SECONDS`（默认 60 秒）后停止；任何交互性工作都会让它获得完整的 `NEHA_WORKER_IDLE_SECONDS` 窗口。

已停止的 Worker 会在下一个电脑工具需要它时重新启动。如果电脑通道断开时已有操作（Action）发出，该操作会按电脑契约记录为失败或未知；如果断开发生在两次操作之间，则会重新绑定通道并继续该运行。

每次唤醒前，Space 都会要求 Supervisor 协调 Worker。Supervisor 会复用镜像与资源符合当前配置的容器，并就地替换已停止但镜像或资源不同的容器，且沿用同一工作目录，因此重新构建的镜像或上文更改的默认值无需触碰文件即可应用到现有电脑。正在运行的 Worker 绝不会在 Bot 使用期间被替换；它会在空闲停止后的下一次唤醒时替换。

Worker 的 Shell 从 `/workspace` 下该 Bot 自己的文件夹启动，整台电脑的工作目录都可读写，因此同一台电脑上的 Bot 会共享文件。Worker 的 `/tmp` 是临时的，容器停止后就会消失。

重置托管电脑会清空其工作目录中的所有条目并保留根目录。重置前请先停止正在运行的 Worker；如果该容器仍在运行，Supervisor 会拒绝重置。Supervisor 会以 `202` 接受重置并返回其代次（generation）。Space 会等待该代次报告完成。删除托管电脑会要求 Supervisor 同时移除其 Worker 与工作目录。

由 Worker 承载的托管电脑拥有自己的屏幕与浏览器；[屏幕](../screen.md)介绍了 Bot 在屏幕上的操作，以及用户如何观看和控制屏幕。在由 Worker 承载的托管电脑上，凭证库条目会传递到 Bot 的 Shell 与技能脚本，但文件工具不会收到任何凭证库值。

在此部署中，每台托管电脑都是由 Worker 承载的托管电脑。浏览器客户端的**设置 → 电脑**列表可在配额内创建托管电脑、唤醒或停止它，并删除不包含任何 Bot 的托管电脑。[电脑环境](../computer.md#while-the-machine-is-offline)介绍了这些控制项。

上述环境变量值是默认值。管理员可以在**设置 → 电脑 → 托管电脑**中覆盖每位用户与每个 Space 的配额；实际生效的值会约束所有创建路径。管理员也可以在那里查看所有托管电脑，并强制停止必须下线的 Worker。强制停止会先终止在该电脑上运行的任务（记录为已取消），释放其屏幕与重连宽限期，然后清除其后台进程并停止 Worker，从而避免这次停止被需求重新拉起。Space 重启后重新连接的 Worker 会被接管而不是替换，并遵循相同的空闲停止规则。

## 通过内部 TLS 使用容器 MCP 服务器

Space 在任何部署中都不运行 `stdio` MCP 服务器，包括容器化的托管 Space。在 Space 旁启动的进程不会成为运行 Bot 的 Worker，而且 Space 本身也不再保留本地进程沙箱。请将每个 MCP 服务器配置为 `streamable-http`；[MCP](../mcp.md#plugin-servers)列出了脚本与机器本地工具的其他受支持路径。

MCP 端点仍必须是 HTTPS，或在 Space 容器自身回环地址上的 HTTP。标准模式是将 MCP 服务器运行在独立容器中，置于**不发布任何端口的专用 TLS 代理**之后，并仅将该代理连接到私有 Docker 网络。不要将 MCP 站点添加到 `compose.yml` 的公网 Caddy 中：该 Caddy 会在所有宿主机接口上发布 80 与 443 端口，而 `tls internal` 只是选择签名 CA——它不会认证任何客户端，也不会隐藏监听端口。添加在那里的站点即使使用私有证书，也仍然可以从互联网访问。

此模式使用两个私有网络：

| 网络 | 连接对象 | 用途 |
| --- | --- | --- |
| `mcp-edge` | Space 与 TLS 代理 | Space 解析 MCP 主机名，并且只能到达代理 |
| `mcp-internal` | TLS 代理与 MCP 服务器 | 代理可到达 MCP 服务器；Space 与 Worker 无法到达 |

该代理不发布任何 `ports`，因此宿主机与互联网上都没有为它监听的端口。请将本地覆盖文件及其 Caddyfile 置于版本控制之外（`deploy/compose.mcp.yml`、`deploy/Caddyfile.mcp` 与 `deploy/ca-bundle.pem` 是本地部署文件），以免升级 `deploy/` 时覆盖它们。

> **部署范围。** 此私有网络模式适用于**独立部署（Standalone）**，因为独立部署允许私有端点。**多 Space** 部署会设置 `allow_private_endpoints = false`：其 DNS 解析器与目标地址检查会拒绝 `mcp.neha.local` 之类的私有 Docker 别名，因此其 MCP 服务器必须通过公网 HTTPS 源访问。公网 Caddy 上只应放置 Space 自身的公网入口。

在服务栈文件之后（在 macOS 上还需在 `compose.macos.yml` 之后）叠加覆盖文件：

```yaml
# deploy/compose.mcp.yml
services:
  mcp-files:
    image: example/mcp-files:1.2
    restart: unless-stopped
    networks:
      - mcp-internal
      - mcp-egress

  mcp-proxy:
    image: caddy:2.10-alpine
    restart: unless-stopped
    # No `ports`: nothing outside the private networks can reach this proxy.
    volumes:
      - ./Caddyfile.mcp:/etc/caddy/Caddyfile:ro
      - mcp_proxy_data:/data
      - mcp_proxy_config:/config
    networks:
      mcp-edge:
        aliases:
          - mcp.neha.local
      mcp-internal:

  space:
    environment:
      # The Space trusts the MCP proxy's local root CA through this bundle.
      SSL_CERT_FILE: /etc/neha/ca-bundle.pem
    volumes:
      - ./ca-bundle.pem:/etc/neha/ca-bundle.pem:ro
    networks:
      - mcp-edge

networks:
  mcp-edge:
    name: neha-mcp-edge
    internal: true
  mcp-internal:
    name: neha-mcp-internal
    internal: true
  # A dedicated outbound network for the MCP server, if it needs the
  # internet. No Worker, the Space, or Caddy joins it.
  mcp-egress:
    name: neha-mcp-egress

volumes:
  mcp_proxy_data:
  mcp_proxy_config:
```

以下命令在 `deploy/` 目录中运行，并展示 macOS 的文件组合；在 Linux 上请省略 `-f compose.macos.yml`。

代理自己的 Caddyfile 只包含 MCP 站点：

```caddyfile
# deploy/Caddyfile.mcp
mcp.neha.local {
	tls internal
	reverse_proxy mcp-files:8080
}
```

`internal: true` 会让 `mcp-edge` 与 `mcp-internal` 没有默认路由。TLS 代理没有发布端口，因此只有 `mcp-edge` 上的 Space 能访问其 443 监听端口，也只有代理能访问 `mcp-internal` 上的 MCP 服务器。Worker 不在这些网络中的任何一个上。

如果 MCP 服务器自身需要访问互联网，可在 `mcp-internal` 之外再加入 `mcp-egress`（一个带出站 NAT 的独立桥接网络）。**不要**将其连接到 Worker、Space 或公网 Caddy 所在的任何网络：那会让明文 MCP 后端与普通 Worker 处于同一网络并绕过 TLS 代理。`mcp-egress` 为 MCP 服务器提供离开宿主机的路由，但不提供入站访问；其他任何组件都不会加入该网络。

代理的根 CA 会在首次运行时创建在 `mcp_proxy_data` 卷中。请先启动代理，导出根证书，并构建一个保留 Space 镜像公网根证书、同时加入代理根证书的证书包：

```bash
docker compose -f compose.yml -f compose.macos.yml -f compose.mcp.yml up -d mcp-proxy
docker compose -f compose.yml -f compose.macos.yml -f compose.mcp.yml \
  cp mcp-proxy:/data/caddy/pki/authorities/local/root.crt ./mcp-proxy-root.crt

# SSL_CERT_FILE replaces the platform store, so keep the image's public roots.
# Regenerate this bundle after upgrading the Space image.
docker run --rm --entrypoint cat neha-space:dev \
  /etc/ssl/certs/ca-certificates.crt > ./ca-bundle.pem
cat ./mcp-proxy-root.crt >> ./ca-bundle.pem

docker compose -f compose.yml -f compose.macos.yml -f compose.mcp.yml up -d
```

验证 Space 所在网络能够到达代理、CA 受信任，并且代理能够到达 MCP 服务器。该检查会打印 HTTP 状态码：2xx、3xx 或 4xx 响应表示 TLS 与路由正常，5xx 或完全没有状态码则视为失败。Space 镜像没有 HTTP 客户端，因此请在 `mcp-edge` 上使用一个一次性客户端：

```bash
status=$(docker run --rm --network neha-mcp-edge \
  -v "$PWD/ca-bundle.pem:/etc/neha/ca-bundle.pem:ro" \
  curlimages/curl -s -o /dev/null -w '%{http_code}' \
  --cacert /etc/neha/ca-bundle.pem https://mcp.neha.local/)
echo "MCP proxy HTTP $status"
case "$status" in
  2??|3??|4??) ;;
  5??) echo "the MCP backend failed with HTTP $status" >&2; exit 1 ;;
  *) echo "TLS or connection failure (no HTTP status)" >&2; exit 1 ;;
esac
```

验证代理**没有外部入站入口**。其端口绑定必须为空，宿主机上只允许发布 Caddy 的 80 与 443 端口：

```bash
for service in mcp-proxy mcp-files; do
  docker inspect -f '{{.Name}} {{json .HostConfig.PortBindings}}' \
    "$(docker compose -f compose.yml -f compose.macos.yml -f compose.mcp.yml ps -q "$service")"
done
# both print null or {} — no host port maps to either MCP service

docker compose -f compose.yml -f compose.macos.yml -f compose.mcp.yml \
  ps --format 'table {{.Service}}\t{{.Ports}}'
# caddy      ... 0.0.0.0:80->80/tcp, 0.0.0.0:443->443/tcp ...
# mcp-proxy  ... 443/tcp          (no host mapping)
# mcp-files  ... 8080/tcp         (no host mapping)

# The MCP backend is only on its two private networks and its egress network.
docker inspect -f '{{json .NetworkSettings.Networks}}' \
  "$(docker compose -f compose.yml -f compose.macos.yml -f compose.mcp.yml ps -q mcp-files)"
# {"neha-mcp-egress": {...}, "neha-mcp-internal": {...}}

docker network inspect neha-mcp-egress \
  --format '{{range .Containers}}{{.Name}} {{end}}'
# only this deployment's mcp-files container

# A normal Worker cannot resolve or reach the MCP backend directly.
docker run --rm --network neha-workers --entrypoint sh neha-worker:dev \
  -c 'getent hosts mcp-files || echo "not visible from a Worker"'
# not visible from a Worker
```

从另一台机器出发，使用部署主机的公网地址并固定解析结果，同时提供已知的 CA 证书包来请求 MCP 主机名，以免将 DNS 失败或缺少信任库误认为隔离生效：

```bash
# Replace with the deployment host's public IPv4 address and the CA that signs
# its public certificate (the OS bundle for a public name).
PUBLIC_IP=<deployment-host-public-ip>
curl -sS --max-time 3 \
  --resolve "mcp.neha.local:443:$PUBLIC_IP" \
  --cacert /etc/ssl/certs/ca-certificates.crt \
  -o /dev/null -w '%{http_code}\n' https://mcp.neha.local/
```

预期结果是 Caddy 返回 4xx（通常是 `421`）或 TLS 握手错误，因为公网 Caddy 上没有 MCP 站点；请求绝不能到达 MCP 服务器。此时出现 DNS 失败或一般性连接失败并不能证明隔离是否生效——权威检查是上文 `HostConfig.PortBindings` 为空。

在 Space 中，将 MCP 服务器的地址配置为精确的 streamable-http URL，例如 `https://mcp.neha.local/mcp`。切勿为了让私有部署工作而禁用证书校验（`NODE_TLS_REJECT_UNAUTHORIZED=0`、`curl -k` 或未启用 TLS 的 Caddy 站点）：请改为在使用它的机器上信任该部署的 CA。如果删除 `mcp_proxy_data` 卷，代理会创建新的根证书；请重新导出并信任它。

### 私有或局域网 Space 入口

上文的 MCP 代理与 Space 自身的公网入口相互独立。如果该入口本身要为私有或局域网名称使用 Caddy 的内部 CA，请在**公网** Caddy 上为 Space 站点设置 `tls internal`，并在 `NEHA_DOMAIN` 中使用同一主机名：

```caddyfile
neha.local {
	tls internal
	encode zstd gzip
	reverse_proxy space:7337
}
```

该 Caddy 的根 CA 会创建在 `caddy_data` 卷中。请将其导出，并在每个通过 `https://neha.local` 打开 Space 的客户端上信任它：

```bash
docker compose -f compose.yml cp \
  caddy:/data/caddy/pki/authorities/local/root.crt ./caddy-root.crt

# macOS
sudo security add-trusted-cert -d -r trustRoot \
  -k /Library/Keychains/System.keychain ./caddy-root.crt

# Debian or Ubuntu
sudo cp ./caddy-root.crt /usr/local/share/ca-certificates/neha-caddy-local.crt
sudo update-ca-certificates

# Fedora or RHEL
sudo cp ./caddy-root.crt /etc/pki/ca-trust/source/anchors/neha-caddy-local.crt
sudo update-ca-trust
```

Space 的公网入口是有意发布在 80 与 443 端口上的；客户端通过操作系统信任库信任其 CA。MCP 代理的 CA 与之独立，只在 Space 容器内部受信任。在多 Space 部署中，Space 完全不得使用私有 MCP 别名；见上文的部署范围说明。

## 在容器旁运行本地电脑

运行容器服务栈的同一台机器也可以作为所有者的本地电脑加入其 Space。Space 及其 Worker 绝不会挂载宿主机工作目录：本地电脑是一个独立的 `neha computer` 进程，通过配对码流程与电脑通道向外连接。由 Worker 承载的托管电脑与本地电脑随后可并排运行。

请使用与 Space 同一发布的 CLI，然后进行配对：

```bash
# Public HTTPS deployment
neha computer pair --space https://neha.example.com

# Local or LAN deployment using Caddy's internal CA
neha computer pair --space https://neha.local --pairing-code
```

对于回环地址或本地名称，`--pairing-code` 会强制使用配对码流程。容器化的 Space 看到请求经由 Caddy 与 Docker 桥接到达，绝不会来自宿主机回环地址，因此本地票据流程会返回 `403`。

以所有者身份登录 Space，打开**设置 → 电脑**（如果页面提供**我的电脑**与**托管电脑**，请选择**我的电脑**）。选择**添加自己的电脑**（宽屏上为 **+**），然后选择**命令行配对**。输入 CLI 打印的配对码并选择**添加电脑**。在电脑详情中使用**选择 Bot** 授予访问权限。本地电脑归属于配对它的用户；其他成员（包括管理员）无法列出、唤醒或调度它。

在前台或进程管理器中启动通道：

```bash
neha computer run
```

不传 `--space` 时，`neha computer run` 会服务所有已保存的配对；传入 `--space <url>` 时只服务该配对。在 Space 中，当 Bot 需要这台机器的文件、GPU、屏幕或 Mac 应用时，请为该 Bot 选择此电脑；不受信任的工作请留在由 Worker 承载的托管电脑上。移动 Bot 会保留其记录并更改其电脑选择，但工作文件不会迁移：旧电脑会保留这些文件，新电脑则会在其自己的工作目录中为 Bot 提供一个全新的目录（[电脑环境](../../specs/computer/README.md)）。

三点实用说明：

- 本地电脑首次驱动应用或其屏幕时，macOS 会请求辅助功能与屏幕录制权限。请在**系统设置 → 隐私与安全性**中批准这两项。
- 如果路由器不会将公网名称回环到本机，请在配对前将该名称以 `127.0.0.1` 添加到宿主机的 `/etc/hosts`。另一台设备上的浏览器仍需要公网 DNS 记录。
- 本地电脑的 Shell 以该机器用户身份、按其执行策略原生运行。它不是容器，Space 只能通过该出站通道看到宿主机。

## 使用自定义工具镜像

使用一体化 Worker 时，请保持 `NEHA_WORKER_BIN_IMAGE` 未设置。如需独立提供工具，请将 `NEHA_WORKER_IMAGE` 设为你的工具镜像，并将 `NEHA_WORKER_BIN_IMAGE` 设为与 Space 同一发布中受信任的 `ghcr.io/suraciii/neha-worker-bin`。请固定其摘要（digest）：该镜像提供在降权前安装网络规则的程序。重建 Supervisor 与 Space，然后在现有 Worker 排空时替换它们。

Supervisor 会将静态 Worker、其 `neha` 链接、`tini` 与 `nft` 安装到名为 `neha-worker-bin-<digest>` 的 Docker 卷中。Worker 会将其以只读方式挂载到 `/opt/neha/bin`。工具镜像必须支持 UID/GID 10001，包含 Shell 与受信任的 CA 根证书，并提供 Bot 所需的程序。它不需要 Neha 入口程序。Worker 会报告它找到的显示、浏览器与办公工具。归档、恢复与重置使用受信任的二进制镜像，而不是工具镜像。

**升级前**，请检查是否有 Space 请求了不同的 Worker 镜像。两种 Supervisor 现在默认只接受 `NEHA_WORKER_IMAGE`。要授权额外镜像，请在 Supervisor 上设置 `NEHA_WORKER_IMAGE_ALLOWLIST`，值为逗号分隔的镜像前缀，例如 `registry.example.com/team/`。匹配会在仓库、标签或摘要边界处停止；使用末尾斜杠可授权一个命名空间。包含空路径段或 `.`/`..` 路径段的镜像引用会被拒绝。不要授予其他租户可以在其下发布镜像的前缀：这些镜像提供 Bot 运行的程序。不带斜杠的前缀只能匹配不带斜杠的本地名称。白名单绝不会用于选择二进制镜像。

## Worker 出网

`NEHA_WORKER_EGRESS` 决定 Worker 如何访问网络：

| 取值 | Worker 可访问的范围 |
| --- | --- |
| `auto` | Space、Docker 的 DNS 与公网互联网。链路本地地址、云元数据地址、宿主机网关，以及 RFC 1918、CGNAT 与 ULA 网段均被拒绝。这是默认值。 |
| `restricted` | 仅 Space 与内部网络上的其他容器。无法访问互联网。 |
| `open` | 未经过滤的 Docker 桥接路由：Space、互联网、宿主机、其局域网以及云元数据。仅当 Worker 必须访问局域网时使用；Supervisor 启动时会记录警告。 |

在 `auto` 模式下，Supervisor 会以 root 身份启动 Worker，并仅授予其防护程序所需的能力（`NET_ADMIN`、`SETUID`、`SETGID` 与 `SETPCAP`）；Worker 的第一步是在自己的网络命名空间内应用 nftables `OUTPUT` 策略：保持回环地址、已建立连接、Docker 内嵌 DNS（`127.0.0.11:53`）以及解析出的 Space 地址可达，同时丢弃 `169.254.0.0/16`、`fd00:ec2::254/128`、`fe80::/10`、容器默认网关、`10.0.0.0/8`、`172.16.0.0/12`、`192.168.0.0/16`、`100.64.0.0/10` 与 `fc00::/7`。该集合与集群 NetworkPolicies 保持一致。nft 步骤有超时限制，因此卡住的 `nft` 会被终止并使容器退出。随后 Worker 会在守护进程启动前降权到 UID 10001 并清空能力集。防护程序采用失败即关闭（fail closed）策略：如果无法解析 Space、安装规则或降权，容器会退出，Supervisor 会移除它并报告启动失败，不会有未受防护的 Worker 提供服务。`auto` 规则集适用于普通 Bot；它不能替代相互敌对的用户之间的虚拟机或 gVisor 边界。

在单镜像模式下，Supervisor 为 `auto` 要求镜像带有 `org.neha.egress-guard=1` 标签：较旧的 Worker 会忽略防护请求。使用注入时，Supervisor 不信任工具镜像上的标签。Worker 会通过只读挂载中的绝对路径运行随附的 `nft`，绝不会使用镜像的 `PATH`。二进制包缺失或可写都会阻止启动。

更改模式不会迁移现有 Worker。请移除该电脑的 `neha-worker-*` 容器并让生命周期管理器重新创建它，或重建整个服务栈。

## 数据与备份

Linux 部署的所有持久化数据由 PostgreSQL（`postgres_data` 卷）与 `deploy/data` 组成：

```text
data/
  secrets/            the master key (when no KEK is configured)
  blobs/              local File bytes, when the Space uses local storage
  workspaces/<computer-id>/<bot-folder>/   each Bot's files
  spaces/<space-id>/workspaces/<computer-id>/   a multi-Space deployment's Bot files
```

Worker 不是 Compose 服务，因此 `docker compose stop` **不会**停止它们。请先停止 Space 与 Supervisor（这样生命周期管理器就无法唤醒或创建 Worker），然后停止所有 Worker，并在复制数据目录的同时生成一致的 PostgreSQL 转储：

```bash
docker compose stop space supervisor
docker ps -aq --filter label=neha.worker=1 | xargs -r docker stop
docker compose exec -T postgres pg_dump -U "${NEHA_POSTGRES_OWNER_USER:-neha_owner}" -Fc "${NEHA_POSTGRES_DB:-neha}" > /safe/neha-db.dump
sudo tar -C data -czf /safe/neha-data.tgz .
docker compose start supervisor space
```

该 Worker 过滤器会覆盖此 Docker 宿主机上的所有 Worker。如果一台宿主机服务多个部署，请改为按本部署所拥有的 Space 的 `neha.space_id` 标签进行过滤。

恢复时必须使用空的数据目录和全新的 PostgreSQL 数据库，绝不要覆盖现有数据。停止服务栈与所有 Worker，将当前目录移到一旁，解压到新目录，将所有权恢复为 UID 10001，恢复数据库转储，然后重新启动：

```bash
docker compose stop space supervisor
docker ps -aq --filter label=neha.worker=1 | xargs -r docker rm -f
mv data data.before-restore
mkdir -p data/workspaces data/spaces
sudo tar -C data -xzf /safe/neha-data.tgz
sudo chown -R 10001:10001 data
docker compose up -d --wait postgres
docker compose exec -T postgres psql -U "${NEHA_POSTGRES_OWNER_USER:-neha_owner}" -d postgres \
  -c "DROP DATABASE IF EXISTS \"${NEHA_POSTGRES_DB:-neha}\";" \
  -c "CREATE DATABASE \"${NEHA_POSTGRES_DB:-neha}\" OWNER \"${NEHA_POSTGRES_OWNER_USER:-neha_owner}\";"
docker compose exec -T postgres pg_restore --no-owner -U "${NEHA_POSTGRES_OWNER_USER:-neha_owner}" \
  -d "${NEHA_POSTGRES_DB:-neha}" < /safe/neha-db.dump
docker compose up -d
```

在恢复后的 Space 响应 `healthz` 之前，请保留 `data.before-restore`，确认后再删除。Worker 会在下次唤醒时重新创建；删除旧 Worker 可让替换立即生效，并丢弃其旧的密封令牌。

如需部署级备份，请使用 `neha deployment backup` 与 `neha deployment restore`；它们会校验每个摘要并使旧凭证失效。手动复制目录会保留密封的 Worker 令牌，因此现有 Worker 会保留其令牌。部署恢复会清除这些令牌，因此请删除旧 Worker 并让 Supervisor 重新创建它们。

在 macOS 上，非数据库数据位于命名卷中，数据库位于 `postgres_data` 卷中。请停止 Space、Supervisor 与所有 Worker，转储 PostgreSQL，并使用一次性容器归档每个卷：

```bash
docker compose -f compose.yml -f compose.macos.yml stop space supervisor
docker ps -aq --filter label=neha.worker=1 | xargs -r docker stop
docker compose -f compose.yml -f compose.macos.yml exec -T postgres \
  pg_dump -U "${NEHA_POSTGRES_OWNER_USER:-neha_owner}" -Fc "${NEHA_POSTGRES_DB:-neha}" > "$PWD/neha-db.dump"
for volume in neha-space-data neha-workspaces neha-spaces; do
  docker run --rm -v "$volume":/src -v "$PWD":/backup alpine \
    tar -C /src -czf "/backup/$volume.tgz" .
done
docker compose -f compose.yml -f compose.macos.yml start supervisor space
```

恢复时必须使用**空的新卷**和全新的 PostgreSQL 数据库，不要覆盖旧卷。停止并移除服务栈与所有 Worker，确认转储与归档都存在后移除三个旧卷，重新创建空卷，解压各个归档，恢复数据库转储，然后重新启动服务栈。`init` 会在 Space 启动前修复根目录所有权：

```bash
docker compose -f compose.yml -f compose.macos.yml stop space supervisor
docker ps -aq --filter label=neha.worker=1 | xargs -r docker rm -f
docker compose -f compose.yml -f compose.macos.yml down
docker volume rm neha-space-data neha-workspaces neha-spaces
docker volume create neha-space-data
docker volume create neha-workspaces
docker volume create neha-spaces
docker run --rm -v neha-space-data:/dst -v "$PWD":/backup alpine \
  tar -C /dst -xzf /backup/neha-space-data.tgz
docker run --rm -v neha-workspaces:/dst -v "$PWD":/backup alpine \
  tar -C /dst -xzf /backup/neha-workspaces.tgz
docker run --rm -v neha-spaces:/dst -v "$PWD":/backup alpine \
  tar -C /dst -xzf /backup/neha-spaces.tgz
docker compose -f compose.yml -f compose.macos.yml up -d --wait postgres
docker compose -f compose.yml -f compose.macos.yml exec -T postgres psql -U "${NEHA_POSTGRES_OWNER_USER:-neha_owner}" -d postgres \
  -c "DROP DATABASE IF EXISTS \"${NEHA_POSTGRES_DB:-neha}\";" \
  -c "CREATE DATABASE \"${NEHA_POSTGRES_DB:-neha}\" OWNER \"${NEHA_POSTGRES_OWNER_USER:-neha_owner}\";"
docker compose -f compose.yml -f compose.macos.yml exec -T postgres pg_restore --no-owner \
  -U "${NEHA_POSTGRES_OWNER_USER:-neha_owner}" -d "${NEHA_POSTGRES_DB:-neha}" < "$PWD/neha-db.dump"
docker compose -f compose.yml -f compose.macos.yml up -d
```

在 PostgreSQL 转储与卷归档都已保存到其他位置之前，切勿执行 `docker volume rm` 或删除数据库；它们共同保存着 Space 记录、凭证库值、本地 blob 与 Workspace 的唯一副本。

如果希望在重建后保留证书，也请备份 Caddy 卷：

```bash
docker compose -f compose.yml -f compose.macos.yml stop caddy
docker run --rm -v neha_caddy_data:/data -v "$PWD":/backup alpine \
  tar -C /data -czf /backup/caddy-data.tgz .
docker compose -f compose.yml -f compose.macos.yml start caddy
```

上述卷名是 `compose.macos.yml` 中显式的 `name:` 值，而不是 Compose 添加项目前缀后的名称。

## 升级

拉取部署要运行的发布版本，然后重新创建服务：

```bash
cd deploy
docker compose pull
(set -a && . ./.env && set +a && docker pull "${NEHA_IMAGE_REGISTRY:-ghcr.io/suraciii}/neha-worker:${NEHA_IMAGE_TAG:-latest}")
docker compose up -d
```

在默认的独立部署 PostgreSQL 配置下（已配置 `NEHA_DEPLOYMENT_MODE=standalone`、`NEHA_PG_INIT_DATABASE_URL` 与 `NEHA_PG_RUNTIME_ROLE`），新的 Space 容器会在启动时自动跨多个模式版本升级并收缩数据库模式（如有需要，会短暂等待上一个容器的心跳过期）。如果你将 `NEHA_PG_INIT_DATABASE_URL` 留空以在带外管理迁移，请在启动新镜像前停止 Space 容器，并使用所有者连接与 `NEHA_PG_RUNTIME_ROLE` 运行 `neha deployment migrate-schema --offline`。

`docker compose pull` 会拉取 Space、Supervisor 与 Caddy 镜像，但不会拉取 `neha-worker`，因为它不是 Compose 服务。请如上文所示显式拉取 Worker 镜像，使升级不依赖 Supervisor 的按需拉取，并按照[每次升级](#每次升级)中的说明移除旧 Worker，让下次唤醒从新镜像启动。

容器永远不会自行更新。请勿在生产环境中针对 `:latest` 运行 Watchtower 或其他自动更新器：

- Watchtower 会替换 Space，而不会先停止服务栈来执行 `pg_dump` 或 `neha deployment backup`。
- Watchtower 看不到不是 Compose 服务的 `neha-worker`，因此 Worker 可能仍停留在较旧的镜像上。
- 如果新 Space 迁移了数据库，将镜像标签改回旧版本不会回退模式；请改为恢复备份。

对于 Kubernetes，请将 Kustomize 覆盖文件中的每个镜像固定到不可变的 Release 标签（如 `2026.12.3`）；随附的覆盖文件使用 `:dev` 占位符。请遵循[扩展与收缩模式滚动发布](../cluster.md#expand-and-contract-schema-rollouts)与[发布版本上线](../cluster.md#roll-out-a-release)：先运行 expand Job，再发布新的 Pod，最后运行 contract Job。contract 完成后，将镜像标签改回旧版本不会恢复旧模式；请改为恢复备份。

如果部署跟随某个通道（`latest` 或 `nightly`），或必须停留在某一个精确版本，请在拉取前设置 `NEHA_IMAGE_TAG`。使用 `latest` 的服务栈跟随 Release；使用 `nightly` 的服务栈跟随 `main` 在 `linux/amd64` 上的每日构建。生产环境请固定到精确的 Release 版本。

对于源码构建的服务栈，请改用开发覆盖文件重新构建。在仓库根目录运行：

```bash
REGISTRY= TAG=dev PLATFORMS="linux/$(uname -m)" \
  docker buildx bake -f deploy/docker-bake.hcl --load
cd deploy
docker compose -f compose.yml -f compose.dev.yml up -d
```

`docker compose -f compose.yml -f compose.dev.yml build space supervisor` 只会重建这两个固定服务；Worker 目标需另行使用 `docker build` 构建。仅运行 `up` 不会根据变更后的 Dockerfile 重建镜像。

在 macOS 上，本节中的每条 `docker compose` 命令都应使用完整的组合 `docker compose -f compose.yml -f compose.macos.yml ...`；源码构建的服务栈则再加上 `compose.dev.yml` 组成三文件组合。单独使用 `compose.macos.yml` 不是完整的服务栈：它没有 `init` 镜像，也省略了基础服务，因此只指定该文件的命令会在 `config` 与 `up` 阶段失败。

### 在固定代理地址之前创建的服务栈

本次发布更改了内部网络与代理地址。请在首次 `up` 之前完成迁移：正在运行的 Worker 会占用旧网络，而已停止的旧 Worker 也不能留着按旧网络启动。

```bash
# 1. Stop the Compose services. Host data and named Caddy volumes are kept.
docker compose down
# 2. Remove this deployment's workers, including stopped ones.
docker ps -aq --filter label=neha.worker=1 --filter name=neha-worker- | xargs -r docker rm -f
# 3. Remove the network the old workers held.
docker network rm neha-internal
# 4. Start the new stack.
docker compose up -d
```

如果 Compose 报告 `neha-internal` 仍在使用，请列出其上的容器（`docker ps -a --filter network=neha-internal`），移除剩余的 `neha-worker-*` 容器，然后再重复移除网络的操作。如果 `172.28.0.0/24` 与 Docker 宿主机上的某个网络冲突，请在首次启动前修改 `compose.yml` 中的子网与 Caddy 地址；Caddy 的地址应保持在 `ip_range` 之外。

### 每次升级

```bash
docker compose up -d --force-recreate space supervisor caddy
```

Worker 不是 Compose 服务，因此 `up` 不会替换它们。请移除仍在使用旧镜像的 Worker；生命周期管理器会为需要它们的电脑从新镜像创建新的 Worker：

```bash
docker ps -aq --filter label=neha.worker=1 --filter name=neha-worker- | xargs -r docker rm -f
```

Worker 镜像应与 Space 和 Supervisor 使用同一发布版本，不要依赖跨版本协商。本地电脑守护进程则使用受支持的兼容窗口（见[电脑环境](../computer.md#pair-the-machine)）。仍在运行的 Worker 即使处于空闲状态也会保留旧容器；请将其移除，让下次启动使用新镜像，如果服务栈依赖之前的拉取结果，请重新拉取新镜像。

升级前请备份数据目录。模式迁移会在 Space 启动时运行；[升级 Space](../upgrading.md)介绍了版本检查与回滚预期。

## 故障排查

| 现象 | 检查内容 |
| --- | --- |
| 初始化或邀请链接无法打开 | DNS 指向该主机、80 与 443 端口已开放，且 `docker compose logs caddy` 显示已获得证书。在 macOS 上，检查 Docker Desktop 或 OrbStack 是否在 Mac 上发布了 80 与 443 端口。 |
| 部署在启动时退出 | `data` 必须可由 UID 10001 写入；检查其所有权（命名卷则检查 `init` 服务的输出）。`space.start.failed` 日志行会指出失败阶段以及 `data/logs` 下的私有报告；[诊断](../diagnostics.md)介绍了该报告。 |
| Supervisor 在启动时退出 | 在命名卷模式下，它需要 Docker API 1.45 或更高版本（Engine 26.0）；日志会写明它读取到的版本。在绑定模式下，如果 `NEHA_HOST_DATA_DIR` 未设置或为相对路径，它就会退出。 |
| 托管电脑一直离线 | `docker compose logs supervisor` 会显示 Docker API 错误。其中可能出现 Worker 镜像缺失、Docker socket 不可用、Docker API 过旧，或工作目录路径超出 `/workspaces` 或 `/spaces`。错误的 `NEHA_HOST_DATA_DIR` 会让 Docker 创建缺失的宿主机目录，因此请查找 Worker 权限错误，并检查该值是否为 `deploy/data` 的绝对路径。 |
| Worker 启动后立即退出 | 查看 `docker compose logs <worker container>`。日志会指出 `auto` 出网防护失败（`nft`、Space DNS 或降权），或显示 Supervisor 注入的 Space URL 与公网 `Host` 值。 |
| Supervisor 返回 `502` 并指出缺少出网防护标签 | `NEHA_WORKER_IMAGE` 比 Supervisor 旧。请重新构建或拉取与 Space 和 Supervisor 同一版本的 Worker 镜像；`auto` 会拒绝不带 `org.neha.egress-guard=1` 的镜像。 |
| macOS 上出现 `/data` 权限或卷挂载错误 | 使用了绑定挂载的 `deploy/data` 而不是命名卷。请同时带上 `-f compose.yml -f compose.macos.yml` 启动，并确认合并后的 `config` 显示 `/data` 使用了卷。 |
| MCP 服务器 URL 被拒绝或 TLS 失败 | URL 必须是 `https://`，且 Space 必须信任 `SSL_CERT_FILE` 中的 CA；检查证书包包含公网根证书与 Caddy 的根证书，并确认 Caddy 的内部网络别名可以解析。 |
| `neha computer pair` 在本地名称上返回 403 | 使用 `--pairing-code`：容器化的 Space 无法通过 Caddy 接受本地票据流程。 |
| Bot 无法安装系统软件包 | Worker 的根文件系统是只读的。工作目录可写，但操作系统不可写。 |
| Bot 需要访问互联网但设置了 `restricted` | 使用 `auto`（默认值），它可以访问互联网但会拒绝局域网与元数据地址。仅在 Bot 必须访问局域网时使用 `open`。 |

Space、Supervisor 与 Worker 的日志是首要证据。三者都是普通的 Docker 日志。

## 清理孤儿 Worker

Supervisor 会创建名为 `neha-worker-<computer-id>` 的容器，并在记录丢失时不会删除它们。如果你在未移除 Worker 的情况下删除或替换了 `data`，请列出并移除残留容器：

```bash
docker ps -a --filter label=neha.worker=1 --format '{{.Names}}'
docker rm -f <name>
```

随后生命周期管理器可以为每台有记录的电脑创建新的 Worker。

## 安全限制

- Supervisor 控制宿主机的 Docker 守护进程并管理工作目录树。任何能获取其令牌的人都可以创建具有宿主机权限的容器。请将令牌保存在 `.env` 中，让 Supervisor 留在内部网络上，并且不要发布 8787 端口。
- 命名卷模式只会将某台电脑经校验的子路径挂载到 Worker 中；Supervisor 会拒绝低于 1.45 的 Docker API，而不是挂载卷根。共享卷仍然保存着每台电脑的文件，因此请备份该卷，并相应地限制对 Docker socket 的访问。
- Worker 共享宿主机内核。Worker 是本次发布提供的隔离边界；虚拟机或 gVisor 等更强的单电脑边界不在本次发布范围内。
- 公网源站由 Caddy 提供；不要发布 Space 的 7337 端口。
- 同一台电脑上的 Bot 共享其工作目录，彼此之间没有隔离。
- 配对到 Space 的本地电脑归其所有者所有，对其他成员（包括管理员）不可见；Space 及其 Worker 绝不会挂载宿主机工作目录，本地电脑只能通过其出站通道到达 Space。
- Caddy 的内部根 CA 是部署凭证：请将 `caddy_data` 卷保持私有，并且只向客户端分发根证书，绝不分发其私钥。

## 本部署不提供的能力

- 只要仍有另一个 Bot 在使用，移除托管电脑上的最后一个 Bot 并不会移除其 Worker 或工作目录根；删除电脑会要求 Supervisor 在该电脑的 Bot 迁出后同时移除两者。
- 在由 Worker 承载的托管电脑上，凭证库条目会传递到 Bot 的 Shell 与技能脚本；文件工具不会收到任何凭证库值。该电脑的用户可以观看并控制其屏幕（[屏幕](../screen.md)）。
- `auto` 模式下的 Worker 出网是固定的允许/丢弃集合，而不是可针对每个目标配置的策略；`open` 不做任何过滤。两者都不能替代相互敌对的用户之间的虚拟机或 gVisor 边界。
- Kubernetes 与多主机调度不在本指南范围内。在另一台机器上配对本地电脑请使用[电脑环境](../computer.md)中的 CLI 流程；本指南只涵盖同一台机器的情况。
