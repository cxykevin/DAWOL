# 05 后端服务：`dawd` 与 `daw-render`

> 目标：两个独立 Go 服务，一个守数据与网关，一个只算音频；共享契约、不共享实现。本文只定接口与取舍，不含实现代码。
> 核实口径：2026-12-07 查询 `proxy.golang.org` 与 GitHub API；无标签/无官方声明的标「未核实」。

## 0. 决策摘要

| # | 决策 | 取舍理由 |
|---|---|---|
| D1 | `dawd` 与 `daw-render` 同仓、同 `go.work`、**两个 module** | 可独立发版与扩缩容，又能在 CI 里一次跑完契约测试 |
| D2 | `dawd` 绝不合成音频，`daw-render` 绝不碰用户凭据 | 权限边界即攻击面边界；渲染机被攻破也拿不到 WebDAV 密码 |
| D3 | 渲染默认跑 **Rust 核的 wasm32-wasi 产物（wazero）**，而非 Go 原生合成 | 与浏览器同一份 DSP，一致性靠产物相同，不靠两套实现对齐 |
| D4 | 任务队列用 **Postgres `SKIP LOCKED` 自建**，不引入 Redis 队列 | 幂等键、状态、产物登记同事务；少一个组件。代价是调度逻辑自写 |
| D5 | WebDAV 的 `LOCK` 语义由 `dawd` 租约表实现，不透传上游 | 各服务器 `LOCK` 支持参差；单写者必须自己可信 |
| D6 | 网关强制 `If-Match`、自算强 ETag | 上游弱 ETag / 忽略条件头会让并发写静默覆盖 |
| D7 | MCP 工具清单是唯一契约文件，服务端 `go:embed`，前端同源拉取 | 工具名/schema 漂移是这类系统最贵的 bug |
| D8 | 版本化用 URL 主版本 `/v1` + 日期头，不做内容协商版本 | 浏览器/CLI 都好调试；DAW 的破坏性变更本就该显式 |
| D9 | 协作 v1 = 在场 + 变更通知，不做实时共编 | 与 02 的单写者模型一致；CRDT 成本远超收益 |
| D10 | 缓存只信内容哈希，不信 mtime/路径 | 渲染产物与资产必须跨机器、跨重启可复现 |

## 1. 仓库、Go module 与二进制边界

```
backend/
  go.work
  dawd/go.mod          # cmd/dawd, internal/{http,dav,auth,mcp,jobs,collab,static,cache}
  render/go.mod        # cmd/daw-render, internal/{engine,pool,artifact}
  shared/go.mod        # protocol(任务规格/错误码/BlobRef), blob, obs, config
contracts/             # openapi/dawd.v1.yaml, mcp/tools.v1.json, schema/project.v3.json
crates/                # 03 的 DSP 核；CI 产出 dawcore.wasm（wasm32-wasi）
```

- 依赖方向单向：`dawd → shared`、`render → shared`；**禁止** `dawd ↔ render` 互相 import。
- 版本锁步：两二进制注入同一 `buildinfo`（`gitSha`、`engineVersion`、`contractsVersion`），`/v1/version` 回显；渲染任务记录 `engineVersion`，不一致直接拒绝执行。
- `dawd` 允许依赖：HTTP/WebDAV/SQL/对象存储/静态站点；禁止依赖任何 DSP、SF2 解析、采样重采样代码。
- `daw-render` 允许依赖：wasm 运行时、blob 客户端、任务协议；禁止依赖 `database/sql` 用户表、`Authorization` 解析、WebDAV 客户端。
- 唯一跨进程输入是**任务规格 JSON**（引用而非内联工程），唯一输出是**内容寻址产物 + sidecar**。

## 2. HTTP API

| 方法与路径 | 用途 | 备注 |
|---|---|---|
| `GET /v1/version`、`/livez`、`/readyz`、`/v1/me` | 构建信息、健康、身份 | readyz 探 PG/Redis/blob 可写 |
| `GET/POST/DELETE /v1/mounts` | 挂载 CRUD | 凭据只写不读 |
| `ANY /dav/{mount}/*` | WebDAV 反向代理 | 见 §3 |
| `POST /v1/assets/{sha256}/parts/{n}`、`POST …/complete` | 分片上传、校验合并 | 2GB 上限，见 02 §8 |
| `POST /v1/jobs`、`GET /v1/jobs/{id}` | 提交/查询渲染 | 见 §5 |
| `GET /v1/jobs/{id}/events` | SSE 进度 | `Last-Event-ID` 续传 |
| `GET /v1/jobs/{id}/artifacts` | 产物清单 + 签名下载 | 15min TTL |
| `POST /v1/mcp` | MCP Streamable HTTP | 单端点 JSON-RPC |
| `GET /v1/ws` | 在场、变更提示 | 不承载音频/编辑流 |
| `GET /s/{token}/*` | 只读分享 | 02 §9 的 JWT |
| `GET /*` | 静态站点 | `go:embed`，SPA 回退 |

- **REST 约定**：资源名复数、`POST` 返回 `201 + Location`、幂等删除返回 `204/202`、列表用游标（`cursor`+`limit`，稳定排序 `(createdAt,id)`）。所有时间 RFC3339 UTC，ID 用 ULID。
- **错误模型**：`application/problem+json`（RFC 9457），字段 `type/title/status/code/detail/requestId/retryable/errors[]`。`code` 是稳定字符串，前端只匹配 `code`，不解析 `detail`。

| code | HTTP | 触发 |
|---|---|---|
| `E_UNAUTHENTICATED` / `E_FORBIDDEN` | 401 / 403 | 会话失效 / scope 不足 |
| `E_NOT_FOUND` / `E_ESCAPE` | 404 / 400 | 资源不存在 / 路径越出挂载根 |
| `E_CONFLICT` | 412 | `If-Match` 不匹配（并发写） |
| `E_IDEM_MISMATCH` | 409 | 同一幂等键换了请求体 |
| `E_VALIDATION` / `E_UNSUPPORTED` | 422 / 415 | schema/版本/媒体类型 |
| `E_QUOTA` / `E_RATE_LIMIT` | 429 | 配额或限流，带 `Retry-After` |
| `E_UPSTREAM` / `E_ENGINE` | 502 / 500 | 上游 WebDAV / 渲染失败，含 `stage` |

- **鉴权**：浏览器只持 `HttpOnly; Secure; SameSite=Lax` 会话 Cookie（BFF 模式，token 不进 JS）；CLI/Agent 用 PAT（`Authorization: Bearer`，scope 细分）；分享用短 JWT；渲染机用 `dawd` 签发的 5 分钟任务令牌（HMAC，绑定 `jobId`+`engineVersion`）。写操作校验 `Origin` + 双提交 CSRF token。
- **版本化**：`/v1` 内只加字段不改语义；响应带 `Dawol-Version: 2026-12-07`；弃用走 `Deprecation` + `Sunset` 头，至少保留两个版本。`project.json` 的版本归 02，网关只校验不解释。
- **SSE**：每 15s 心跳注释帧；单用户最多 6 条；事件含 `seq`，断线按 `Last-Event-ID` 重放最近 512 条（存 Redis Stream，无 Redis 时退化为「重连取快照 + 继续」）。
- **WebSocket**：仅 `/v1/ws`，消息 `{type: presence|project.changed|job.changed, …}`；服务端不保存编辑状态，客户端收到 `project.changed` 自行 `PROPFIND`。无 Redis 时单实例广播，多实例必须 Redis Pub/Sub。

## 3. WebDAV 网关

| 后端 | 实现 | 关键差异 |
|---|---|---|
| `local` | `os` + `io/fs`，自实现 DAV 方法 | 单二进制开箱即用；mtime 不可信，ETag 用内容哈希 |
| `upstream` | `emersion/go-webdav` v0.8.0（client）+ 自写方法映射 | 需处理弱 ETag、`MKCOL` 405、`If-Match` 被忽略 |
| `s3` | `minio-go/v7` v7.4.1（兼容 AWS/MinIO） | 无目录；`MOVE`=Copy+Delete；条件写兼容性未核实 |

- 统一接口 `dav.Backend{Stat,List,OpenRange,Put,Move,Delete}`；**不实现 `LOCK` 透传**，租约在 PG（`leases(path,owner,expires)`，30s 心跳，过期可抢）。
- **ETag**：一律 `"sha256:<前16字节>"`，上游 ETag 只记在 sidecar 供调试；写请求必须 `If-Match`（新建 `If-None-Match: *`），缺失即 428，不匹配 412。
- **CORS**：默认同源（前端由 `dawd` 托管），无需 CORS。允许跨域时用显式 origin 白名单 + `Allow-Credentials: true`，暴露 `ETag/DAV/Content-Range`，允许 `PROPFIND/PUT/MOVE/COPY/DELETE/LOCK/UNLOCK`，`Max-Age: 600`；**绝不** `*` + credentials。
- **认证转发**：剥掉客户端 `Authorization/Cookie/Proxy-*`，按 mount 注入上游凭据（Basic/Digest/Bearer，密文存 PG，密钥来自 `DAWOL_MASTER_KEY`）；401 在服务端完成重试，不回传 `WWW-Authenticate`。响应剥 `Set-Cookie`。
- **SSRF/越权**：上游域名白名单 + 禁私网/回环（可显式放开）；`canonical` 路径 NFC 化后必须仍在挂载根内，拒绝 `..`、`%2F`、反斜杠、尾随点空格。
- **缓存**：`PROPFIND` 结果与 ETag 映射进 Redis，TTL 10s、负缓存 5s；`project.json` **不缓存正文**；`assets/*` 内容寻址，`Cache-Control: immutable, max-age=31536000`；`Range` 直通且关闭压缩；同路径写用 `singleflight` + PG advisory lock 串行化。
- 响应头统一 `X-Request-Id`；上游超时 30s、`PROPFIND Depth` 只允许 0/1。

## 4. MCP 端点与工具清单

**唯一真相**：`contracts/mcp/tools.v1.json`（JSON Schema 2020-12）由 CI 生成 Go/TS 类型；`dawd` 用 `go:embed` 提供 `GET /v1/mcp/manifest`（带 `ETag`），浏览器启动时同源拉取并注册到 QuickJS 的 WebMCP 运行时。工具名、参数、返回 schema 三处（服务端 handler / manifest / 前端类型）由契约测试强制一致。

| 工具 | 作用 | scope |
|---|---|---|
| `project.list` / `project.read` | 列工程、读文档（可指定 rev） | `project:ro` |
| `project.patch` | 结构化 patch + `baseRev` + 幂等键 | `project:rw` |
| `dav.list` / `dav.stat` | 目录与元数据 | `dav:ro` |
| `render.submit` / `render.status` / `render.cancel` | 任务三件套 | `render:rw` |
| `share.create` / `share.revoke` | 只读链接 | `share:rw` |
| `asset.putRef` | 登记已上传资产（不传字节） | `asset:rw` |

- 端点 `POST /v1/mcp`：JSON-RPC 2.0，支持 `initialize/tools/list/tools/call`；响应可升级为 SSE 流（长任务进度）。规范修订号在实现前钉死（**未核实**具体日期）。
- 安全：MCP 令牌绑定 scope + mount 白名单；`tools/call` 计入限流；不提供任意文件读写工具，避免变成通用 RCE 面板。
- 前端离线时，WebMCP 把同名工具路由到本地 QuickJS 实现（同 schema），联网后按 `manifestEtag` 校验；不一致报 `E_CONTRACT` 并禁用远端工具，不做「尽力兼容」。

## 5. 渲染任务队列

```
POST /v1/jobs → queued → fetching → rendering → mastering → uploading → done
                                                   ↘ failed / cancelled
```

- **提交**：请求只含 `{project:{manifest,assets[]}, range, audio, stems, engine}`（沿用 03 §8）。服务端解析引用、校验资产存在与 `engineVersion`，缺一即 422 并列出缺失项。
- **幂等**：客户端可给 `Idempotency-Key`；无论如何服务端算 `jobKey = sha256(principal‖canonicalJSON(spec))`，唯一索引 `(principal,jobKey)`。同键同体返回既有 job（200），同键异体 409 `E_IDEM_MISMATCH`；保留 24h。
- **领取**：`SELECT … FOR UPDATE SKIP LOCKED LIMIT n`，租约 30s、5s 心跳；`effective_priority = base(interactive 0/normal 10/batch 20) - min(wait_min/10, 10)`，防饿死。v1 **不抢占**，只在入队时做准入。
- **进度**：以帧为单位（非百分比），写库限 5s 或 1% 变化，SSE 限 1Hz；`eta` 用 EWMA；`warn[]` 原样透传（如多段 tempo 丢失）。
- **取消**：`DELETE` 幂等返回 202；worker 每 1024 帧（48k≈21ms）查一次取消标记；30s 未退再 SIGKILL；半成品按前缀删除。
- **重试**：`worker_lost/lease_expired/upstream_5xx/oom` 可重试，指数退避 `5s·2^n ±20%`，最多 3 次；`invalid_input/missing_asset/engine_panic/quota` 不重试。超限进死信，保留 `stage` + 日志尾 + 输入 hash。
- **产物**：`blobs/<h[0:2]>/<h[2:4]>/<sha256>`，WAV + `.json` sidecar（`engineVersion`、`sr`、`blockSize`、`seed`、`lufs`、null-test 结果）。校验 sha256 + 时长 + 采样率后，用 `PUT If-None-Match: *` 写回 WebDAV `bounces/<cacheKey>.wav`（02 §3）。
- 分轨与整轨必须同一次渲染产生（同种子/同状态），禁止二次跑；产物默认保留 7 天，`pinned` 不过期。

## 6. 渲染管线选型

| 方案 | 一致性 | 性能 | 部署/许可 | 结论 |
|---|---|---|---|---|
| A. Go 原生 SF2（`sinshu/go-meltysynth`） | **第二套实现**，必然漂移 | 中等 | 纯 Go；仓库 2023-04 后停更，许可 GitHub 标 `NOASSERTION`（**未核实**） | **仅作 SF2 解析 oracle / 冒烟对照**，不进生产 |
| B. Rust 核 → wasm32-wasi，`wazero` v1.12.0 执行 | 与浏览器**同一 wasm 产物**（同 git sha） | 约为 native 的 1.5–3×（**未基准，未核实**）；WASM SIMD 支持未核实 | 纯 Go、无 cgo、可静态交叉编译；内存需上限 | **默认**，云与本地通用 |
| B'. Rust native（cgo 静态库）或 `wasmtime-go` | 同一 crate，需 null test 兜底 | 最快 | cgo 破坏单二进制；`wasmtime-go` v3.0.2（2022-11）已停更 | 仅 `-tags nativecore` 的桌面版；Go 侧不用 wasmtime |
| C. 外部神经模型服务 | 不适用于 SF2 曲目 | GPU 弹性 | 需网络、许可、成本 | 只服务 `Instrument::Neural`，非通用渲染路径 |

- **一致性铁律**：`engineVersion = git sha`；块 128、采样率、dither、seed、voice 上限全部随任务落库。CI 对参考工程做 **wasm vs native null test**，差值 > −120 dBFS 即失败——不达标就改容差或统一跑 wasm，绝不「两套实现凑近似」。
- `daw-render` 的 wazero 沙箱：WASI 只挂临时目录，无网络、无继承环境变量；内存上限按任务（默认 4GiB）、CPU 墙钟上限（`duration×3 + 60s`）；模块编译缓存按 `(sha256,len)` 落盘复用。
- 神经乐器走 C：超时/限流/熔断（`gobreaker`），失败按 03 §7 阶梯回退 SF2 并置 `degraded`。

## 7. 缓存与内容寻址、清理

- `cacheKey = sha256(projectHash ‖ sort(depHashes) ‖ engineVersion ‖ renderSettings ‖ sr ‖ blockSize ‖ dither ‖ seed)`，与 02 §3、03 §6 完全同式，禁止各处另算。
- 三层：浏览器 OPFS（首播）→ `dawd`/S3（跨设备）→ worker 临时盘（单任务）。上传前先 `HEAD`/`PROPFIND` 去重，存在即只登记引用。
- 索引表 `blobs(sha256 PK, bytes, kind, created_at, last_access)`；**不做实时引用计数**（易漏、易死锁），沿用 02 的可达性 GC。
- 清理：未完成分片 24h；`bounces` 按租户 50GB LRU；`assets` 每周可达性扫描（递归子工程）；产物 7 天；`trash/` 7 天；删除先标记后物理删，避免与在途任务竞态。

## 8. 可观测性、限流与配额

| 维度 | 方案 |
|---|---|
| 日志 | `log/slog` JSON；字段 `requestId/traceId/principal/route(模板)/mount/jobId/stage/engineVersion`；token、Cookie、签名 URL 一律脱敏 |
| 指标 | Prometheus：`http_request_duration_seconds{route,method,status}`、`dav_upstream_duration_seconds{op}`、`dav_cache_hit_ratio`、`render_queue_depth{priority}`、`render_job_seconds{stage}`、`render_frames_total`、`job_retries_total`、`sse_connections`、`blob_bytes{kind}`、`rate_limit_rejects_total` |
| Trace | OTel v1.48.0 + OTLP/gRPC；W3C `traceparent` 透传到上游 WebDAV 与任务记录，worker 续接同一 trace；头部采样 10%，错误全采（collector tail sampling） |
| 健康 | `/livez` 仅进程；`/readyz` 检查 PG、blob 可写、Redis（可选）；`dawd` 启动失败即退出，不半可用 |

- 限流：进程内 `golang.org/x/time/rate` 令牌桶 + Redis GCRA 做跨实例一致；键 = `principal`，匿名按 IP。返回 429 + `Retry-After` + `RateLimit-*`（草案头，**未核实**是否终稿）。
- 配额：并发渲染 2（免费 1）、每月渲染分钟、存储字节、单文件 2GB、MCP 120 次/分、SSE 6 条、WebDAV 50 req/s、zip 解压 ≤4× 且 ≤2GB（防解压炸弹）。
- 过载保护：队列深度水位线 → 新任务 429/503（带 `Retry-After`），**不**让 worker OOM 后随机失败。

## 9. 部署

- **单二进制**：`dawd serve|migrate|gc`、`daw-render worker --concurrency N`；前端 `go:embed` 进 `dawd`，静态资源带内容哈希 + `immutable`，SPA 回退到 `index.html`。
- 必需响应头：`COOP: same-origin` + `COEP: require-corp`（03 的 SAB 前提）、CSP（禁 inline script，`connect-src 'self'`）、HSTS；`daw-render` 不对外暴露端口。
- compose 拓扑：`dawd`（8080）、`daw-render`×N、`postgres:17`、`redis:7`（可选）、`minio`（可选，替代本地盘）、`otel-collector`；卷 `blobs/`、`wasmcache/`、`pgdata/`；全部 healthcheck + `depends_on: service_healthy`。

| 环境变量 | 说明 |
|---|---|
| `DAWOL_LISTEN` / `DAWOL_PUBLIC_URL` | 监听地址 / 对外基址（签名 URL、Cookie 作用域） |
| `DAWOL_DB_DSN` | PG；迁移用 `golang-migrate` v4.20.1 |
| `DAWOL_REDIS_URL` | 可空；空则单实例模式（SSE 重放降级） |
| `DAWOL_MASTER_KEY` | WebDAV 凭据加密密钥（XChaCha20-Poly1305），只从文件/KMS 注入 |
| `DAWOL_BLOB_DIR` / `DAWOL_S3_*` | 本地盘或 S3/MinIO |
| `DAWOL_WASM_PATH` / `DAWOL_ENGINE_VERSION` | DSP 核产物与版本；缺失即拒绝启动渲染 |
| `DAWOL_RENDER_TOKEN` / `DAWOL_MAX_UPLOAD` / `DAWOL_QUOTA_*` | 内部令牌、上限、配额 |
| `DAWOL_OTLP_ENDPOINT` / `DAWOL_LOG_LEVEL` | 可观测性 |

- 配置优先级 flags > env > `dawol.yaml`；未知键报错（防拼写错误静默生效）；启动打印脱敏后的有效配置。

## 10. 测试策略、风险与待确认

| 层 | 内容 |
|---|---|
| 单元 | `httptest` 处理器、错误模型 golden 文件、路径规范化/越权 fuzz（`go test -fuzz`）、幂等键状态机 |
| 契约 | OpenAPI 双向校验（请求/响应中间件）、MCP manifest ↔ handler ↔ TS 类型三方一致、`project.v3` schema |
| 集成 | `testcontainers-go` v0.45.0 起 PG + MinIO；假上游 WebDAV（`emersion/go-webdav` server）模拟弱 ETag、`MKCOL 405`、忽略 `If-Match`、`Depth: infinity` 拒绝 |
| 渲染 | 参考工程产物 hash 金标；重复渲染按位一致；wasm vs native null test；取消/重试/掉 worker 混沌测试 |
| 负载 | k6：WebDAV 混合读写、1k 并发 SSE、队列 soak 24h；内存与 FD 泄漏检查 |
| 端到端 | Playwright 跑 compose 栈，校验 COOP/COEP、SAB 可用、上传→渲染→回写闭环 |

**风险**
1. wazero 跑 2GB SF2 的内存与速度可能不达标（未基准）→ 采样流式加载、内存硬上限、`nativecore` 兜底；不能在 CI 里用「应该够快」过关。
2. 自建 PG 队列的调度/重试/公平性要自己写，出错即丢任务 → 状态机单测 + 死信巡检；备选 `riverqueue/river` v0.51.2（**pre-1.0**，稳定性未核实）。
3. WASM 与 native 的浮点/FMA 差异可能让 −120 dBFS 不达标（03 已列）→ 以统一跑 wasm 为退路，不掩盖差异。
4. MinIO/S3 的条件写与 `MOVE` 语义差异（未核实）→ 单写者仍以 PG 租约为准。
5. 上游 WebDAV 的 ETag/状态码千奇百怪、MCP 规范仍在演进 → 网关自证语义并按实现矩阵测；MCP 钉住修订号，manifest 带 `schemaVersion`，不兼容即拒。

**待确认**
- `dawd` 是否必须完全无状态（决定 SSE 是否强依赖 Redis）？
- 多租户（org/workspace）是否进 v1（影响配额、路径分区、GC 粒度）？
- 交互任务是否允许抢占批处理（影响队列公平性与实现复杂度）？
- 产物保留期与计费口径（按分钟还是按 GPU 秒）？
- PAT 与 OIDC 并存还是 v1 只做 PAT？是否随包发布 SF2 默认音源（许可风险）？

## 附：Go 生态核实记录（2026-12-07）

| 库 | 版本（时间） | 结论 |
|---|---|---|
| `emersion/go-webdav` / `studio-b12/gowebdav` | v0.8.0（2026-11-21）/ v0.13.0（2026-07-09） | 选前者（客户端+服务端，网关与假上游）；后者仅对照 |
| `gomidi/midi/v2` | v2.3.23（2026-02-24），`smf` 包存在 | 选：MIDI 解析/导出 |
| `sinshu/go-meltysynth` | 伪版本 2023-02-05，仓库 2023-04 停更 | 不选作生产；许可 `NOASSERTION`（未核实） |
| `tetratelabs/wazero` | v1.12.0（2026-05-28），纯 Go，支持 WASI | 选：默认 wasm 运行时 |
| `bytecodealliance/wasmtime-go/v3` | v3.0.2（2022-11-29） | 不选：cgo + 停更 |
| `minio/minio-go/v7` / `aws/aws-sdk-go-v2` | v7.4.1（2026-10-12）/ v1.49.0（2026-12-01） | 选 minio-go 作 S3 后端；后者仅高级特性按需 |
| `jackc/pgx/v5` | v5.13.0（2026-11-11） | 选：PG 访问 |
| `redis/go-redis/v9` | v9.24.1（2026-11-27） | 选：缓存/限流/PubSub |
| `go-chi/chi/v5` | v5.5.0（2026-10-14） | 选：路由（标准库 `ServeMux` 亦可） |
| `coder/websocket` | v1.8.16（2026-12-04） | 选：WS（无 cgo） |
| `golang-jwt/jwt/v5` | v5.4.0（2026-11-30） | 选：分享/任务令牌 |
| `prometheus/client_golang` | v1.25.0（2026-10-08） | 选 |
| `go.opentelemetry.io/otel` | v1.48.0（2026-12-03） | 选 |
| `oklog/ulid/v2` | v2.1.2（2026-07-23） | 选：ID |
| `mewkiz/flac` | v1.0.14（2026-08-19） | 选：FLAC 导入 |
| `go-audio/wav` / `youpy/go-wav` / `hajimehoshi/go-mp3` | v1.1.0 / v0.3.2（均 2022）/ v0.3.4（2022-11） | 可用但久未更新；WAV 读写自实现亦可 |
| `hibiken/asynq`、`oapi-codegen`、`santhosh-tekuri/jsonschema/v6` | 本次查询失败 | **未核实**；不纳入关键路径 |
