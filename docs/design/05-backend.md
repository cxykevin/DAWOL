# 05 后端服务：`dawd`、`daw-relay` 与 `daw-render`

> 目标：三个独立 Go 服务——`dawd` 守数据/网关/MCP/任务，`daw-relay` 只做实时广播，`daw-render` 只算音频。共享契约、不共享实现。
> 依据：`00-delta-v2.md` C1–C5、D12–D23；协作协议见 06，嵌套快照见 07，AGPL/Baseline 见 08。本文只定接口与取舍，不含实现代码。
> 日期：2026-12-07；依赖版本以 `go.sum`/SBOM 为准。

## 0. 决策摘要

| # | 决策 | 取舍理由 |
|---|---|---|
| D1 | 三个二进制同仓、同 `go.work`，各自 module | 独立发版/扩缩容；CI 一次跑完契约测试 |
| D2 | `dawd` 不合成音频；`daw-render` 不碰用户凭据；`daw-relay` 不解析 CRDT | 权限边界即攻击面边界；relay 被攻破也拿不到工程明文语义 |
| D3 | 渲染默认跑 **Rust DSP 核的 wasm32-wasi 产物（wazero）** | 与浏览器同一产物，一致性靠相同二进制 |
| D4 | 任务队列用 **Postgres `SKIP LOCKED`**，不引入 Redis 队列 | 幂等键、状态、产物登记同事务；少一个组件 |
| D5 | CRDT 更新段不可变、内容寻址；**不要求单写者 LOCK** | 多客户端并发写不同文件名；打开时“快照 + 未覆盖更新段”合并 |
| D6 | 网关强制 `If-Match`/`If-None-Match`，自算强 ETag | 上游弱 ETag/忽略条件头会静默覆盖 |
| D7 | 工具清单唯一真相 `contracts/mcp/tools.v1.json`，`go:embed` 提供 | 防服务端/前端/脚本三处漂移 |
| D8 | 版本化用 `/v1` + 日期头 | 浏览器/CLI 好调试；破坏性变更显式 |
| D9 | 实时协作 = CRDT + 短时 relay token；relay 可选部署 | 远程协作需要低延迟广播；同源多标签可无 relay |
| D10 | 缓存只信内容哈希，不信 mtime/路径 | 产物跨机器、跨重启可复现 |
| D11 | 许可证 **AGPL-3.0-or-later**；`/source` 与镜像内 `SOURCE` 提供对应源码 | 08 §1；网络交互即触发源码义务 |
| D12 | 无默认音源；SF2 只从用户 WebDAV/本地资产流式读取 | 08 §5；不内置、不 CDN 自动下载 |

## 1. 仓库与二进制边界

```
backend/
  go.work
  dawd/go.mod          # cmd/dawd, internal/{http,dav,auth,mcp,jobs,collab,static,cache,gc}
  relay/go.mod         # cmd/daw-relay, internal/{room,ws,presence,limit,obs}
  render/go.mod        # cmd/daw-render, internal/{engine,pool,artifact,bundle}
  shared/go.mod        # protocol(任务规格/错误码/BlobRef/CRDT 段头), blob, obs, config
contracts/             # openapi/dawd.v1.yaml, mcp/tools.v1.json, schema/project.v3.json, collab.v1.md
crates/                # 03 的 DSP 核；CI 产出 dawcore.wasm（wasm32-wasi）
```

- 依赖方向单向：`dawd → shared`、`relay → shared`、`render → shared`；禁止互相 import。
- 版本锁步：三二进制注入 `buildinfo`（`gitSha`、`engineVersion`、`contractsVersion`、`license`、`sourceUrl`），`/v1/version` 回显。
- `dawd` 允许：HTTP/WebDAV/SQL/对象存储/静态站点/任务编排；**禁止** DSP、SF2 解析、采样重采样。
- `daw-relay` 允许：WebSocket、房间、presence、限流、指标；**禁止** CRDT 解析/合并、工程持久化、音频、用户凭据。
- `daw-render` 允许：wasm 运行时、blob 客户端、任务协议；**禁止**用户表、`Authorization` 解析、WebDAV 客户端。
- 跨进程输入只有**任务规格 JSON / CRDT 段**（引用而非内联工程）；输出只有**内容寻址产物 + sidecar**。

## 2. HTTP API

| 方法与路径 | 用途 | 备注 |
|---|---|---|
| `GET /v1/version`、`/livez`、`/readyz`、`/v1/me` | 构建/健康/身份 | `/v1/version` 含 `license/sourceUrl/commit` |
| `GET/POST/DELETE /v1/mounts` | 挂载 CRUD | 凭据只写不读 |
| `ANY /dav/{mount}/*` | WebDAV 反向代理 | 见 §3 |
| `POST /v1/assets/{sha256}/parts/{n}`、`POST …/complete` | 分片上传、校验合并 | ≤2GB |
| `POST /v1/collab/rooms/{docId}/token` | 签发短时 relay token | scope=ro/rw，≤10min |
| `POST /v1/collab/compact` | 触发/领取 compaction 租约 | 幂等；leader only |
| `POST /v1/jobs`、`GET /v1/jobs/{id}` | 提交/查询渲染 | 见 §6 |
| `GET /v1/jobs/{id}/events` | SSE 进度 | `Last-Event-ID` 续传 |
| `GET /v1/jobs/{id}/artifacts` | 产物清单 + 签名下载 | 15min TTL |
| `POST /v1/mcp` | MCP Streamable HTTP | JSON-RPC 2.0 |
| `GET /v1/ws` | 工程变更/任务提示 | 不承载编辑流；编辑流走 relay |
| `GET /s/{token}/*` | 只读分享 | 短 JWT |
| `GET /source`、`/source/{version}.tar.gz` | AGPL 对应源码 | 免登录、校验和 |
| `GET /*` | 静态站点 | `go:embed`，SPA 回退 |

- **REST 约定**：复数资源、`POST` 返回 `201 + Location`、幂等删除 `204/202`、游标分页 `(createdAt,id)`；时间 RFC3339 UTC，ID 用 ULID。
- **错误模型**：`application/problem+json`（RFC 9457），字段 `type/title/status/code/detail/requestId/retryable/errors[]`；前端只匹配稳定 `code`。

| code | HTTP | 触发 |
|---|---|---|
| `E_UNAUTHENTICATED` / `E_FORBIDDEN` | 401 / 403 | 会话失效 / scope 不足 |
| `E_NOT_FOUND` / `E_ESCAPE` | 404 / 400 | 资源不存在 / 路径越出挂载根 |
| `E_CONFLICT` | 412 | `If-Match` 不匹配 |
| `E_IDEM_MISMATCH` | 409 | 同一幂等键换了请求体 |
| `E_VALIDATION` / `E_UNSUPPORTED` | 422 / 415 | schema/版本/媒体类型 |
| `E_MISSING_ASSET` / `E_ASSET_AUTH` / `E_ASSET_HASH` | 422 | 音源缺失/未授权/hash 不符 |
| `E_SUB_MISSING` / `E_SUB_FORBIDDEN` / `E_SUB_CYCLE` | 422 | 子文档缺失/无权限/环 |
| `E_QUOTA` / `E_RATE_LIMIT` | 429 | 配额/限流，带 `Retry-After` |
| `E_UPSTREAM` / `E_ENGINE` | 502 / 500 | 上游 WebDAV / 渲染失败，含 `stage` |

- **鉴权**：浏览器持 `HttpOnly; Secure; SameSite=Lax` 会话 Cookie（BFF，token 不进 JS）；CLI/Agent 用 PAT；分享用短 JWT；relay 用 `dawd` 签发的 Ed25519 短 JWT（`room/docId/scope/exp`）；渲染机用 5 分钟任务令牌（HMAC，绑定 `jobId`+`engineVersion`）。写操作校验 `Origin` + 双提交 CSRF。
- **版本化**：`/v1` 内只加字段不改语义；响应带 `Dawol-Version`；弃用走 `Deprecation`+`Sunset`，至少保留两个版本。
- **SSE**：15s 心跳；单用户最多 6 条；`seq` + `Last-Event-ID` 重放最近 512 条（Redis Stream，可选）。
- **WebSocket**：`/v1/ws` 只做 `project.changed`/`job.changed` 提示；编辑流走 `daw-relay`，不在 `dawd` 内承载。

## 3. WebDAV 网关

| 后端 | 实现 | 关键差异 |
|---|---|---|
| `local` | `os`+`io/fs`，自实现 DAV | 单二进制开箱即用；mtime 不可信，ETag 用内容哈希 |
| `upstream` | `emersion/go-webdav` v0.8.0（client）+ 方法映射 | 弱 ETag、`MKCOL` 405、`If-Match` 被忽略 |
| `s3` | `minio-go/v7` v7.4.1 | 无目录；`MOVE`=Copy+Delete；条件写兼容性未核实 |

- 统一接口 `dav.Backend{Stat,List,OpenRange,Put,Move,Delete}`；**不做 `LOCK` 透传**，协作走 CRDT；租约只用于 compaction（PG `leases(path,owner,expires)`，30s 心跳）。
- **ETag**：一律 `"sha256:<前16字节>"`；`project.json`/快照写必须 `If-Match`（新建 `If-None-Match: *`），缺失 428，不匹配 412；`updates/` 内容寻址，重复 412 视为已存在。
- **CORS**：默认同源（前端由 `dawd` 托管）；跨域用显式 origin 白名单 + `Allow-Credentials: true`，暴露 `ETag/DAV/Content-Range`；**绝不** `*` + credentials。
- **认证转发**：剥离客户端 `Authorization/Cookie/Proxy-*`，按 mount 注入上游凭据（Basic/Digest/Bearer，密文存 PG，`DAWOL_MASTER_KEY`）；401 服务端重试，不回传 `WWW-Authenticate`；响应剥 `Set-Cookie`。
- **SSRF/越权**：上游域名白名单 + 禁私网/回环（可显式放开）；canonical 路径 NFC 后必须仍在挂载根；拒绝 `..`、`%2F`、反斜杠、尾随点空格。
- **缓存**：`PROPFIND`/ETag 映射 Redis，TTL 10s、负缓存 5s；`project.json` 不缓存正文；`assets/*` 内容寻址 `immutable`；`Range` 直通且关压缩；同路径写用 `singleflight` + PG advisory lock。
- **CRDT 段**：`updates/<sha256>.crdt` 与 `snapshots/<sha256>-<vv>.crdt` 只做存在性/长度/段头校验（`docId/vv`），不解析业务语义；大目录分页；快照损坏回退上一个。
- 响应头统一 `X-Request-Id`；上游超时 30s；`Depth` 只允许 0/1。

## 4. 实时协作数据面

### 4.1 分工

| 组件 | 职责 | 不做的 |
|---|---|---|
| `dawd` | 文档 ACL、relay token 签发、CRDT 段 API、compaction 租约、审计 | 不转发实时编辑流、不解析 CRDT |
| `daw-relay` | WebSocket 房间、presence 转发、环形缓冲、限流、指标 | 不合并不解析 CRDT、不持久化工程、不存音源 |
| 客户端 | Loro 文档、OPFS 持久化、WebDAV 更新段、undo | 不依赖 relay 才能保存 |
| `daw-render` | 拉取快照包渲染 | 不连 relay、不参与实时协作 |

### 4.2 relay 协议

- 端点：`wss://relay/v1/collab/ws`；token 通过 `Sec-WebSocket-Protocol: dawol.v1, bearer.<jwt>` 传递，避免 query 日志泄露。
- 帧：`1B type | 4B headerLen | CBOR header | payload`；类型 `HELLO/WELCOME/UPDATE/AWARENESS/ACK/PING/PONG/ERROR`（06 §4）。
- 房间键 `room = mountId + docId`；token 绑定 `room/docId/scope/exp`；`ro` 连接发送 `UPDATE` 即 `E_FORBIDDEN`。
- 环形缓冲：每房间最近 10k update / 50MB；不足回 `E_NEED_SNAPSHOT`，客户端回源 WebDAV。
- 背压：每连接发送队列 8MB；先丢 `AWARENESS`，再断慢消费者；不阻塞房间。
- 水平扩展：单实例内存广播；多实例用 Redis Pub/Sub（可选），不引入服务端 CRDT。
- 限额：每房间 64 连接、每连接 50 msg/s、单 update 256KB、每租户 1k 房间；TLS + Origin 校验。
- 观测：`relay_rooms`、`relay_connections`、`relay_update_bytes`、`relay_dropped_awareness`、`relay_slow_consumer`；不记录 update 内容，只记长度/hash。

### 4.3 持久化与 compaction

- WebDAV 布局：`<docDir>/.dawol/collab/{updates,snapshots,leases}`（02 §1）；子文档各自拥有。
- 打开：列快照选 vv 最大者，应用未覆盖更新段；本地 OPFS 领先则先合并再拉缺段（06 §6）。
- Compaction：`dawd` 发租约（PG，TTL 30s）或客户端 Web Locks 选主；更新段 >200 个/16MB 或每 5 分钟；生成快照 → `PUT If-None-Match: *` → 导出 `project.json` → GC 已覆盖且 >7 天的段。
- 无 leader 时客户端继续写段，不阻塞编辑；快照损坏校验 sha256 后回退。
- `project.json` 是导出视图，允许短暂落后；渲染优先使用快照包（§6）。

## 5. MCP 端点

**唯一真相**：`contracts/mcp/tools.v1.json`（JSON Schema 2020-12）由 CI 生成 Go/TS 类型；`dawd` `go:embed` 提供 `GET /v1/mcp/manifest`（带 ETag），浏览器启动时同源拉取并注册到 QuickJS WebMCP 运行时。服务端 handler / manifest / 前端类型三方契约测试。

| 工具 | 作用 | scope |
|---|---|---|
| `project.list` / `project.read` | 列工程、读文档（可指定 vv） | `project:ro` |
| `project.patch` | 结构化 patch + `baseVV` + 幂等键 | `project:rw` |
| `dav.list` / `dav.stat` | 目录与元数据 | `dav:ro` |
| `collab.presence` / `collab.undo` | 查询在场、触发本地撤销（仅本人） | `collab:ro/rw` |
| `render.submit` / `render.status` / `render.cancel` | 任务三件套 | `render:rw` |
| `share.create` / `share.revoke` | 只读链接 | `share:rw` |
| `asset.putRef` | 登记已上传资产（不传字节） | `asset:rw` |

- `POST /v1/mcp`：JSON-RPC 2.0，`initialize/tools/list/tools/call`；长任务可升级 SSE；规范修订号实现前钉死（未核实）。
- 令牌绑定 scope + mount 白名单；`tools/call` 计入限流；**不提供**任意文件读写、任意 URL fetch、shell。
- 前端离线时同名工具路由到本地 QuickJS；联网按 `manifestEtag` 校验，不一致 `E_CONTRACT` 并禁用远端工具。

## 6. 渲染任务与快照包

```
POST /v1/jobs → queued → fetching → rendering → mastering → uploading → done
                                                   ↘ failed / cancelled
```

- 任务规格含**递归快照**，不连 relay：
  ```json
  { "snapshot": { "root": {"docId":"prj_1","vv":"AAEC…","sha256":"…"},
                  "docs": [{"docId":"prj_2","vv":"…","sha256":"…"}],
                  "assets": ["sha256:…"] },
    "range": {"startTick":0,"endTick":15360},
    "audio": {"sr":48000,"ch":2,"format":"wav24","dither":"tpdf"},
    "stems": ["track:trk_drums","bus:master"],
    "engine": {"version":"git-sha","blockSize":128,"seed":1} }
  ```
- `dawd` 解析引用、校验递归子文档/资产存在与 `engineVersion`，缺一即 422 并列出缺失项；生成/复用内容寻址快照包（tar+zstd）放 blob。
- **幂等**：`jobKey = sha256(principal‖canonicalJSON(spec))`，唯一索引 `(principal,jobKey)`；同键同体 200，同键异体 409；保留 24h。
- **领取**：`SELECT … FOR UPDATE SKIP LOCKED`，租约 30s、5s 心跳；`effective_priority = base - min(wait_min/10,10)` 防饿死；v1 不抢占。
- **进度**：帧为单位；写库限 5s/1%，SSE 1Hz；`eta` EWMA；`warn[]` 透传（如多段 tempo 丢失）。
- **取消**：`DELETE` 幂等 202；每 1024 帧查标记；30s 未退 SIGKILL；半成品按前缀删除。
- **重试**：`worker_lost/lease_expired/upstream_5xx/oom` 可重试，`5s·2^n ±20%`，最多 3 次；`invalid_input/missing_asset/engine_panic/quota` 不重试；死信保留 stage/日志尾/输入 hash。
- **产物**：`blobs/<h[0:2]>/<h[2:4]>/<sha256>`，WAV + sidecar（`engineVersion/sr/blockSize/seed/lufs/nullTest`）；校验 sha256+时长+采样率后 `PUT If-None-Match: *` 回写 `bounces/<cacheKey>.wav`；分轨与整轨同一次渲染，禁止二次跑。

## 7. 渲染管线与音源

| 方案 | 一致性 | 性能 | 结论 |
|---|---|---|---|
| Go 原生 SF2（`sinshu/go-meltysynth`） | 第二套实现，必然漂移 | 中等 | 仅作解析 oracle/冒烟对照，不进生产 |
| Rust 核 → wasm32-wasi + `wazero` v1.12.0 | 与浏览器同一 wasm 产物（同 git sha） | native 的 1.5–3×（未基准） | **默认** |
| Rust native（cgo）/ `wasmtime-go` | 同一 crate，需 null test | 最快 | 仅桌面 `-tags nativecore`；Go 侧不用 wasmtime |
| 外部神经模型服务 | 不适用 SF2 | GPU 弹性 | 只服务 `Instrument::Neural` |

- `engineVersion = git sha`；块 128、采样率、dither、seed、voice 上限随任务落库；CI 做 wasm vs native null test，差值 > −120 dBFS 即失败。
- wazero 沙箱：WASI 只挂临时目录、无网络、无继承环境变量；内存默认 4GiB，CPU 墙钟 `duration×3+60s`；模块编译缓存按 `(sha256,len)` 复用。
- **音源**：无默认音源；`daw-render` 从快照包的 `assets` 取 SF2 字节（内容寻址），缺失/未授权 422；不内置、不从公共 CDN 下载、不跨租户去重。
- 神经乐器：超时/限流/熔断（`gobreaker`），失败按 03 §7 回退 SF2 并置 `degraded`。

## 8. 缓存、可观测性、限流

- `cacheKey = sha256(sort(docId→VV) ‖ canonical(placement) ‖ engineVersion ‖ renderSettings ‖ sr ‖ blockSize ‖ dither ‖ seed)`，与 02/03 同式。
- 三层：浏览器 OPFS（首播）→ `dawd`/S3（跨设备）→ worker 临时盘（单任务）；上传前 `HEAD`/`PROPFIND` 去重。
- `blobs(sha256 PK, bytes, kind, created_at, last_access)`；不做实时引用计数，走可达性 GC。
- 清理：未完成分片 24h；`bounces` 50GB LRU；`assets` 每周可达性扫描（递归子工程）；产物 7 天；`trash/` 7 天；删除先标记后物理删。
- 日志 `log/slog` JSON，字段 `requestId/traceId/principal/route/mount/jobId/stage/engineVersion`；token/Cookie/签名 URL 脱敏。
- 指标：`http_request_duration_seconds`、`dav_upstream_duration_seconds`、`render_queue_depth`、`render_job_seconds`、`relay_rooms`、`relay_connections`、`relay_update_bytes`、`sse_connections`、`rate_limit_rejects_total`。
- Trace：OTel v1.48 + OTLP/gRPC；W3C `traceparent` 透传上游/worker；头部采样 10%，错误全采。
- 限流：进程内 `x/time/rate` + Redis GCRA（可选）；键 principal，匿名按 IP；429 + `Retry-After`。
- 配额：并发渲染 2（免费 1）、每月渲染分钟、存储字节、单文件 2GB、MCP 120 次/分、SSE 6 条、WebDAV 50 req/s、relay 64 连接/房间。

## 9. 部署与 AGPL

- 单二进制：`dawd serve|migrate|gc`、`daw-relay serve`、`daw-render worker --concurrency N`；前端 `go:embed` 进 `dawd`，静态资源内容哈希 + `immutable`，SPA 回退。
- 必需响应头：`COOP: same-origin` + `COEP: require-corp`（SAB 增强前提）、CSP（禁 inline script，`connect-src 'self' wss://relay`）、HSTS；`daw-render` 不对外暴露。
- compose：`dawd`（8080）、`daw-relay`（8081，可选）、`daw-render`×N、`postgres:17`、`redis:7`（可选）、`minio`（可选）、`otel-collector`；卷 `blobs/`、`wasmcache/`、`pgdata/`；healthcheck + `depends_on: service_healthy`。
- **AGPL 供源**：`/source` 与 `/source/{version}.tar.gz` 免登录提供同版本源码、子模块、lockfile、构建命令与校验和；镜像内 `/usr/share/dawol/{LICENSE,NOTICE,SOURCE}`；镜像 label 写 `org.opencontainers.image.source` 与 `licenses=AGPL-3.0-or-later`；至少保留 3 年（08 §1）。

| 环境变量 | 说明 |
|---|---|
| `DAWOL_LISTEN` / `DAWOL_PUBLIC_URL` | 监听地址 / 对外基址 |
| `DAWOL_DB_DSN` | PG；迁移用 `golang-migrate` v4.20.1 |
| `DAWOL_REDIS_URL` | 可空；空则单实例模式 |
| `DAWOL_MASTER_KEY` | WebDAV 凭据加密密钥（XChaCha20-Poly1305） |
| `DAWOL_BLOB_DIR` / `DAWOL_S3_*` | 本地盘或 S3/MinIO |
| `DAWOL_WASM_PATH` / `DAWOL_ENGINE_VERSION` | DSP 核产物与版本；缺失拒绝启动渲染 |
| `DAWOL_RELAY_URL` / `DAWOL_RELAY_PUBKEY` | 浏览器 relay 地址 / 验签公钥 |
| `DAWOL_RENDER_TOKEN` / `DAWOL_MAX_UPLOAD` / `DAWOL_QUOTA_*` | 内部令牌、上限、配额 |
| `DAWOL_OTLP_ENDPOINT` / `DAWOL_LOG_LEVEL` | 可观测性 |
| `DAWOL_SOURCE_URL` / `DAWOL_SOURCE_DIR` | AGPL 源码包地址/本地目录 |

- 配置优先级 flags > env > `dawol.yaml`；未知键报错；启动打印脱敏有效配置。

## 10. 测试、风险与待确认

| 层 | 内容 |
|---|---|
| 单元 | `httptest`、错误模型 golden、路径越权 fuzz、幂等键状态机、relay 房间状态机 |
| 契约 | OpenAPI 双向校验、MCP manifest ↔ handler ↔ TS 三方一致、`project.v3` schema、CRDT 段头 |
| 集成 | `testcontainers-go` 起 PG+MinIO；假上游 WebDAV（弱 ETag/405/忽略 If-Match）；双客户端 relay 乱序/重连 |
| 渲染 | 参考工程产物 hash 金标；重复渲染按位一致；wasm vs native null test；取消/重试/掉 worker 混沌 |
| 协作 | 5 客户端 1h 随机操作；离线 1h 合并；compaction 并发；只读 token 写被拒；恶意 update |
| 负载 | k6：WebDAV 混合读写、1k SSE、relay 1k 连接、队列 soak 24h；内存/FD 泄漏 |
| 合规 | `cargo-deny`/`go-licenses`、SBOM、`/source` 可下载、镜像内 LICENSE/NOTICE/SOURCE |
| 端到端 | Playwright 跑 compose：打开→协作→保存→渲染→回写；COOP/COEP 与降级路径 |

**风险**

1. wazero 跑大 SF2 的内存/速度未基准 → 流式加载、内存硬上限、`nativecore` 兜底。
2. 自建 PG 队列的调度/重试/公平性 → 状态机单测 + 死信巡检；备选 `riverqueue/river`（pre-1.0，未核实）。
3. WASM/native 浮点差异 → 统一跑 wasm，不掩盖差异。
4. MinIO/S3 条件写与 `MOVE` 差异（未核实）→ 以内容寻址 + PG 租约为准。
5. 上游 WebDAV 状态码/ETag 千奇百怪 → 网关自证语义 + 假上游矩阵。
6. relay 是可选组件，但远程协作强依赖；relay 不可用时降级为同源多标签/单机，UI 必须明示。
7. 文档级 ACL 无法阻止 relay 转发给同房间只读成员；v1 接受，轨道级 ACL/E2E 后续。
8. AGPL 供源运维成本 → 发布流水线自动打包/签名/巡检，不靠人工。

**待确认**：`dawd` 是否必须无状态（决定 SSE/compaction 是否强依赖 Redis）？多租户（org/workspace）是否进 v1？交互任务是否允许抢占批处理？产物保留期与计费口径？PAT 与 OIDC 是否并存？relay 默认随 `dawd` 部署还是独立入口？

## 附：Go 生态核实记录（2026-12-07）

| 库 | 版本（时间） | 结论 |
|---|---|---|
| `emersion/go-webdav` | v0.8.0（2026-11-21） | 选：网关 client + 假上游 server |
| `gomidi/midi/v2` | v2.3.23（2026-02-24） | 选：MIDI 解析/导出 |
| `tetratelabs/wazero` | v1.12.0（2026-05-28） | 选：默认 wasm 运行时 |
| `minio/minio-go/v7` | v7.4.1（2026-10-12） | 选：S3 后端 |
| `jackc/pgx/v5` | v5.13.0（2026-11-11） | 选：PG |
| `redis/go-redis/v9` | v9.24.1（2026-11-27） | 选：缓存/限流/PubSub |
| `go-chi/chi/v5` | v5.5.0（2026-10-14） | 选：路由 |
| `coder/websocket` | v1.8.16（2026-12-04） | 选：relay WS（无 cgo） |
| `golang-jwt/jwt/v5` | v5.4.0（2026-11-30） | 选：分享/relay/任务令牌 |
| `prometheus/client_golang` | v1.25.0（2026-10-08） | 选 |
| `go.opentelemetry.io/otel` | v1.48.0（2026-12-03） | 选 |
| `oklog/ulid/v2` | v2.1.2（2026-07-23） | 选：ID |
| `mewkiz/flac` | v1.0.14（2026-08-19） | 选：FLAC 导入 |
| `sinshu/go-meltysynth` | 2023-02 伪版本，仓库停更 | 不选生产；许可 `NOASSERTION`（未核实） |
| `wasmtime-go/v3` | v3.0.2（2022-11） | 不选：cgo + 停更 |

> 未核实项：relay 多实例 Redis Pub/Sub 的吞吐、MinIO 条件写、MCP 规范修订号、`wasmtime-go` 维护状态；实现前用 PoC 结论替换。
