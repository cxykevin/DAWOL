# 02 存储层与项目格式（WebDAV + CRDT）

> 目标：以 WebDAV 作为唯一持久化后端，浏览器可直连、也可经 Go 网关（`dawd`）；协作真相是 CRDT，`project.json` 只是导出视图。本文只定契约与取舍，不含实现。
> 依据：`00-delta-v2.md` C1–C5、D12–D23；协作细节见 06，嵌套 live-link 见 07，音源/许可见 08。冲突处以 00 为准。

## 0. 决策摘要

| # | 决策 | 取舍理由 |
|---|---|---|
| D1 | WebDAV 为唯一文件真相，本地只做缓存 | 用户自带存储（Nextcloud/坚果云/自建），零迁移成本 |
| D2 | 生产走 Go 网关，直连仅作兼容模式 | 浏览器无法可靠处理 Digest、CORS 预检与 If-Match |
| D3 | 文档（CRDT/导出视图）与资产（大文件）分离 | 文档小且频繁写；资产大、只写一次、按内容寻址 |
| D4 | 协作真相 = **CRDT 文档**（v1 主选 Loro），`project.json` 是导出视图 | 多端并发、离线合并、版本向量补齐；不再做文件级三方合并 |
| D5 | 子工程 = **live-link 的独立 CRDT 文档**，父级只存 placement | 子文档独立房间/权限/版本向量；父级实时展开，bounce 仅回退 |
| D6 | 更新段不可变、内容寻址；快照周期生成；不要求单写者锁 | 多客户端可并发写不同文件名；打开时“快照 + 未覆盖更新段”合并 |
| D7 | 无默认音源；SF2/SF3 从 WebDAV `Range` 流式读取并缓存在 OPFS | 用户自带音源；缺失显式 `E_MISSING_ASSET`，不静默静音 |

## 1. 目录布局

```
<bucket>/                          # WebDAV 挂载根（一个用户可有多个 mount）
  projects/
    <projectId>/                   # 目录名 = 工程 id，重命名工程不改目录
      project.json                 # 导出视图（可读、可被旧工具打开）
      sub/<name>/project.json      # 嵌套子工程（独立文档，深度上限 8）
      .dawol/
        collab/
          updates/<sha256>.crdt    # 不可变更新段；header 含 docId/vv/author/seq
          snapshots/<sha256>-<vvHash>.crdt  # 某版本向量的完整状态
          leases/<docId>.json      # compactor 租约（可选，非单写者锁）
        history/<rev>-<ts>.json.gz # 导出视图历史（网关异步写）
        bounces/<cacheKey>.wav     # 服务端/离线渲染产物（仅回退用）
  assets/<h[0:2]>/<h[2:4]>/<h>.<ext>   # 全局内容寻址区，跨工程去重
  trash/<yyyy-mm>/<projectId>/       # 删除暂存，7 天后 GC
```

- 一切路径为 POSIX、UTF-8 **NFC**、相对挂载根；禁止 `.`/`..`/`%2F`/尾随空格点/反斜杠。
- `project.json` 是导出视图与快速预览入口；`.dawol/` 为机器可写区，UI 隐藏。
- 每个文档（含子工程）在**自己的目录**下拥有 `.dawol/collab/`；更新段文件名 = 内容 sha256，同内容重复写 `If-None-Match: *`，412 视为已存在。
- 资产路径由 hash 推导，不信任 manifest 里的 `path`（仅作缓存提示）。

## 2. project.json schema（v3 导出视图）

```json
{
  "format": "dawol.project", "version": 3, "minReader": 2,
  "id": "prj_01HX7K", "name": "专辑/01 开场", "rev": 42, "vv": "AAEC…",
  "createdAt": "2026-12-07T10:00:00Z", "modifiedAt": "2026-12-07T12:30:11Z",
  "tempo": { "bpm": 128, "timeSig": [4, 4], "swing": 0.0, "ppq": 960 },
  "master": { "gainDb": -1.5, "limiter": { "ceilingDb": -0.3 } },
  "assets": [{ "sha256": "9f2c…", "kind": "sf2", "bytes": 4194304,
               "license": { "spdx": "CC-BY-4.0", "url": "…" } }],
  "tracks": [{
    "id": "trk_drums", "type": "midi", "name": "Drums", "color": "#e07a5f",
    "instrument": { "kind": "sf2", "asset": "9f2c…", "bank": 128, "program": 0 },
    "gainDb": 0, "pan": 0, "mute": false, "solo": false,
    "automation": [{ "param": "volume", "curve": "linear", "points": [[0, 1.0], [7680, 0.7]] }],
    "clips": [{
      "id": "clp_a1", "start": 0, "length": 7680, "loop": 2, "gainDb": 0,
      "notes": [[36, 0, 240, 100, "n1"], [38, 480, 240, 92, "n2"]],
      "automation": [{ "param": "filter.cutoff", "curve": "step", "points": [[0, 0.4], [960, 0.9]] }]
    }]
  }],
  "subprojects": [{
    "id": "plc_drums", "docId": "prj_01HX7S", "path": "sub/drums/project.json",
    "offset": 0, "length": 7680, "gainDb": 0, "mute": false,
    "color": "#e07a5f", "timeMode": "conform", "loop": 0, "pinnedVV": null
  }]
}
```

| 字段 | 类型 | 说明 |
|---|---|---|
| `version` / `minReader` | int | 写入版本 / 可读最低版本；reader < `minReader` 必须拒绝打开而非降级 |
| `rev` | int | 导出视图每次成功 PUT 单调 +1，仅用于 UI/历史；协作真相看 `vv` |
| `vv` | string | 导出时的版本向量（base64），用于诊断、渲染快照与旧视图比对 |
| `tempo.bpm` | number | 20–999；子工程拥有自身 tempo，父工程只决定父时间线帧坐标 |
| `tempo.ppq` | int | 固定 960，不随工程变化（MIDI 兼容） |
| `tracks[].type` | enum | `midi` \| `audio` \| `subproject`（内联子工程仅导出用，推荐 placement） |
| `notes` | `[pitch,tick,dur,vel,id?]` | 紧凑元组；pitch 0–127，vel 1–127，tick 为绝对 tick；`id` 缺省时导出稳定 id |
| `automation.points` | `[tick,value,id?]` | 插值方式由 `curve` 决定（linear/step/bezier） |
| `assets[].sha256` | hex | 资产唯一真名；同 hash 只登记一次；`license` 仅提示，不改变权利 |
| `subprojects[].docId` | ULID | 子文档稳定身份；路径可变，身份不变；`pinnedVV` 替代旧 `pinnedRev` |

未知字段必须原样保留（前向兼容），删除字段走 `deprecated` 标记两版后再移除。

## 3. 嵌套子工程（live-link placement）

- **placement 字段**固定为 `{id, docId, path, offset, length, gainDb, mute, color, timeMode, loop, pinnedVV}`；`docId` 是子文档 `project.json.id`，路径只是定位。
- **相对路径解析**：`path` 相对当前 `project.json` 所在目录；`canonical = NFC(normalize(base + "/" + path))`，解析结果必须仍在挂载根内，否则 `E_ESCAPE`。
- **规范路径去重**：去重键 = 解码 + NFC + 折叠重复 `/` + 大小写折叠（仅比较用，写入保留原始大小写）；同一 canonical 只允许一个活跃实例，第二处引用写入 `aliasOf: <id>` 而非复制。
- **环检测**：创建链接时沿祖先 `docId` 链检测，命中即 `E_SUB_CYCLE`；打开/保存再对路径图做 DFS 兜底。深度 ≤8、节点 ≤64（按不同 `docId` 计），超限 `E_SUB_DEPTH` / `E_SUB_NODES`。
- **时间映射**：子文档拥有自己的 tempo map 与拍号，父子 tempo 不继承、不联动；`timeMode` 默认 `conform`（beat，ppq 960），`absolute` 按秒。父 tempo 只决定父时间线帧坐标。
- **编辑传播**：父级的“传播”永远是**失效 + 重算**，绝不写子文档；子文档 VV 变化只使相交的展开窗口失效。删除父级引用不删子文档；删除子文档须显式操作并检查仍存引用。
- **移动/重命名**：禁止直接 `MOVE` 被引用目录；走“重定位”：加锁 → 复制 → 重写所有引用 `path` → 校验 → 删源，任一引用不可写则 `E_SUB_REF_BUSY`。
- **bounce 仅作回退/离线**：`cacheKey = sha256(sort(docId→VV) ‖ canonical(placement) ‖ engineVersion ‖ renderSettings)`；子文档变更只重建相交窗口，旧产物留 `.dawol/bounces/` 由 LRU 淘汰。
- **缺失/无权限必须显式占位**：`E_SUB_MISSING`、`E_SUB_FORBIDDEN`、`E_MISSING_ASSET`；渲染/导出默认失败，不静默输出空段。

## 4. WebDAV 操作矩阵

| 操作 | 用途 | 关键约束 | 失败处理 |
|---|---|---|---|
| `PROPFIND` Depth 0/1 | 列目录、取 ETag/长度、列更新段 | 只用 0 与 1；`Depth: infinity` 被多数服务器禁用 | 逐层降级遍历；大目录分页 |
| `MKCOL` | 建目录 | 201 成功；405 视为已存在；409 父不存在 | 先建父，幂等重试 |
| `PUT` + `If-None-Match: *` | 写不可变更新段/快照 | 内容寻址，文件名 = sha256；已存在即 412 | 412 校验 hash 后视为成功 |
| `PUT` + `If-Match` | 写 `project.json` 导出视图 | 必须带 `If-Match: "<etag>"`；新建用 `If-None-Match: *` | 412 → 用 CRDT 重新导出 |
| `GET` + `Range` | 读资产/续传/SF2 流式 | 校验 206 与 `Content-Range`；ETag 变化则丢弃分片 | 416 → 从 0 重来 |
| `MOVE` + `Overwrite: T` | 移动/改名 | 移动被引用目录会断相对路径 → 禁止；只允许移动叶子资产 | 子工程走重定位；资产复制 + 改引用 + 删源 |
| `DELETE` | 删工程/资产/已覆盖更新段 | 资产按引用可达性 GC，UI 删除只删引用 | 404 视为成功 |
| `LOCK` / `UNLOCK` | 可选提示（非必需） | 不再是单写者要求；300s 超时，心跳续租 | 423 → 忽略锁，继续 CRDT 编辑 |
| `PROPPATCH` | 存 `dawol:rev` 等死属性 | 非所有服务器支持 | 忽略，回落到文档内 `rev` |

**ETag 与并发**：上游 ETag 强弱不一（Nextcloud 弱 ETag、部分实现每次 GET 变化）。网关统一计算强 ETag = `"sha256(body)[0:16]"` 并覆盖上游。可变文档（`project.json`）写必须带 `If-Match`，网关**拒绝无条件覆盖写**，同一 canonical 路径的并发 PUT 由网关串行化；不可变段（`updates/`、`snapshots/`）走 `If-None-Match: *`，不同文件名天然并发安全，不需要 LOCK。

## 5. 浏览器直连限制与 Go 网关

| 限制 | 直连影响 | 网关对策 |
|---|---|---|
| CORS：`PROPFIND`/`MOVE`/`LOCK` 非简单方法，`Depth`/`If-Match`/`Authorization` 触发预检 | 多数自建服务不返回 `Access-Control-Allow-Methods` | 同源 `/dav/{mount}/*` 反向代理 |
| Digest：需先收 401 再算 MD5，Nextcloud 常对 WebDAV 关闭 | 直连基本不可用 | 凭据托管在 Go 侧，Basic/Digest 由服务端完成 |
| Cookie/OAuth 会话不可跨域携带；客户端证书浏览器不可用 | — | 网关持有 Token/mTLS |
| 大文件无分片、无并发控制 | 上传 2GB SF2 易卡死/超时 | 分片上传 + 服务端串行化 |
| 207 解析差异、大小写、编码差异 | 症状随机且难复现 | 网关规范化路径与状态码 |

直连模式仅面向"自带服务器且通过能力探测（`OPTIONS` + `PROPFIND Depth:0` + 试探 `PUT If-None-Match`）"的场景；探测失败即提示切换到网关模式。

## 6. 本地缓存、离线编辑与同步（CRDT）

- **分层**：OPFS 存二进制（资产副本、bounce、waveform 峰值、SF2 缓存）；IndexedDB 存文档增量/快照、op log、索引（`docId → {vv, lastSnapshotHash, pendingSeq, dirty}`）。
- **写入路径**：编辑 → CRDT 事务 → 500ms 内落本地 op log（IndexedDB 事务）→ 2s 空闲或 15s 上限生成并上传一个更新段（`updates/<sha256>.crdt`，`If-None-Match: *`）。
- **op log 只是本地持久化**：记录 `{docId, clientId, seq, vv, updateBytes}`；`(docId, clientId, seq)` 去重，重放幂等。合并窗口在 `requestAnimationFrame` 内，单段上限 256KB，超限拆分。
- **重连（版本向量补齐）**：`HELLO` 携带本地 `vv`；relay 从环形缓冲补发缺失 update，缓冲不足回 `E_NEED_SNAPSHOT`；客户端并行从 WebDAV 拉快照 + 更新段，按因果序应用。远端领先时只拉缺失段，不重写本地文档。
- **冲突语义**：并发由 CRDT 合并（同字段 LWW、删除走墓碑），**不做文件级三方合并**；更新段 412 仅表示同名内容已存在，校验 sha256 后视为成功，不进入合并分支。
- **导出视图**：`project.json` 由任一客户端/compactor 节流导出（`If-Match`）；412 说明有人先导出，直接用 CRDT 重新导出，不合并文件。
- **legacy**：v1 的“单写者 + 三方合并 + `.dawol/conflicts/`”已废弃，只保留只读迁移路径：旧冲突副本导入为新的 CRDT 更新，不再生成新副本。

## 7. 自动保存、崩溃恢复与历史

- **自动保存**：本地 op log 立即写 + 远端更新段 15s 节流；失焦/切后台/`visibilitychange` 立即 flush。`navigator.sendBeacon` 不支持自定义方法，改用 `fetch(..., {keepalive:true})`，且单段 < 64KB 才允许。
- **崩溃恢复**：启动时若 `dirty=true`，比较本地 `vv` 与远端快照 `vv`：本地有未上传段则续传；远端领先则先拉缺失段再重放 op log，按 `seq` 幂等。
- **原子性**：更新段 PUT 原子（内容寻址，无半写）；快照直接 `PUT If-None-Match: *`；资产先写后引用，孤儿由 GC 处理。
- **历史**：导出视图每次成功 PUT 后网关异步写 `.dawol/history/<rev>-<ts>.json.gz`；保留最近 50 个 + 每日首版 7 天。"恢复到此版本"以该视图为输入生成新的 CRDT 更新，不重写历史。
- **compaction**：leader 通过 Web Locks `dawol-compact-<docId>` + relay 租约（TTL 30s）选举；更新段 >200 个或 >16MB，或每 5 分钟触发；生成新快照后导出 `project.json`，删除已被覆盖且 >7 天的更新段。无 leader 时继续写更新段，不阻塞编辑。

## 8. 内容寻址资产与音源

- **命名**：`assets/<h[0:2]>/<h[2:4]>/<h>.<ext>`，`h` 为小写 sha256；`ext` 仅提示，`kind`（`sf2`/`sf3`/`audio`/`sample`/`impulse`）以 manifest 为准。
- **去重**：写前 `PROPFIND` 目标路径；存在则只登记引用，不存在则 `PUT If-None-Match: *`（412 视为已存在，安全）。
- **GC**：不做实时引用计数；遍历全部文档（递归子工程 placement）求可达 hash 集合，与 `assets/` 求差，孤儿移到 `trash/`，7 天后物理删除。
- **大资产**：长音频走网关分片 `POST /api/assets/{sha256}/parts/{n}`，全片到齐且总长与 hash 匹配才合并；客户端仅在合并成功后写引用。
- **SF2/SF3 流式读取**：播放/试听时按 `Range` 从 WebDAV 分块读取，校验 sha256，缓存到 OPFS（键 `sf2/<sha256>`）；工程只存 `asset sha256 + bank/program`，**不内置任何音源**，也不从 CDN 自动下载。
- **缺失/不支持**：无资产、未授权、hash 不符分别报 `E_MISSING_ASSET` / `E_ASSET_AUTH` / `E_ASSET_HASH`，轨道静音但可编辑；渲染/导出返回 422 并列出清单。SF3 为实验特性，未支持时报 `E_UNSUPPORTED_SF3`。
- **派生数据**：waveform 峰值、频谱图不入 `assets/`，存本地 OPFS（键 `peaks/<sha256>`），可随时重建。

## 9. 多用户、分享与权限

| 场景 | 机制 | 说明 |
|---|---|---|
| 团队共享 | WebDAV 原生 ACL/组 | 权限以目录为单位；`assets/` 对成员只读 |
| 文档级权限 | `dawd` 文档 ACL（owner/editor/commenter/viewer） | 父工程可见不代表子工程可写；无权限显示只读占位 |
| 分享链接 | 网关签发 JWT（path + exp + scope=ro） | 链接不含 WebDAV 凭据，走 `GET /s/{token}/*` |
| 实时协作 | `dawd` 签发 relay token（room + docId + scope + exp≤10min） | relay 只验签与 scope，不解析 CRDT；`ro` 连接只能收 |
| 只读订阅 | `ro` scope + 客户端 `readOnly` | UI 禁用写操作，网关二次校验 scope，双保险 |
| 资产 | 资产 ACL 与文档 ACL 分开校验 | 无权限不把 SF2 字节经 relay 转发；显示“请求资产” |

- 父文档分享默认递归授予 `sub/` 子树与可达资产的只读 scope；显式“仅引用”分享则子文档按占位处理。
- 轨道级 ACL 与 E2E 加密为后续版本；审计只记录连接、update 长度与 hash，不记录明文内容。

## 10. 导入导出与打包

- **MIDI**：`.mid` 解析为 notes（对齐 ppq 960）；v1 只取首个 tempo，多段 tempo map 记为丢失并警告。导出支持整工程或选中轨道（`format 1`）。
- **SF2/SF3**：导入即上传为内容寻址资产；`instrument` 只存 `asset+bank+program`，绝不内嵌采样。
- **音频**：导入转 WAV/FLAC 存资产；bounce 导出为 `bounces/<cacheKey>.wav`（键见 §3）。
- **打包**：`.dawolz` = zip{`manifest.json`（`{path, docId, vv, sha256}` + 格式版本）+ `project.json` + 递归子文档 + 可达资产}，**不含** bounce、峰值、历史。导入按 hash 去重；缺失资产显式报错，不静默静音。
- **导出视图可独立打开**：`project.json` 必须能脱离 CRDT 段被旧工具读取；协作段缺失时按当前视图只读打开，并在 UI 提示“无协作历史”。

## 11. 与 Go 服务的 API 边界、风险与待确认

边界原则：WebDAV 是唯一文件真相；Go 只负责**凭据代理、写串行化、历史与 GC、媒体转码、协作 token/compaction 调度**五件事，**不解析** CRDT 业务语义（只校验段头 `docId/vv` 与长度），避免双份 schema 漂移。

| 端点 | 职责 | 必要性 |
|---|---|---|
| `/dav/{mount}/*` | WebDAV 反向代理、ETag 规范化、强制 If-Match/If-None-Match | 必须 |
| `/api/mounts` | 挂载与凭据 CRUD（加密存储，永不下发明文） | 必须 |
| `/api/assets/*` | 分片上传、hash 校验、合并、存在性查询 | 必须（大文件） |
| `/api/collab/*` | relay token 签发、租约协调、段存在性查询 | 必须（协作） |
| `/api/share/*` | 签发/吊销只读 token | 必须 |
| `/api/gc` | 孤儿资产、trash、历史与已覆盖更新段清理（定时） | 必须 |
| `/api/render/*` | 服务端 bounce / 转码（`daw-render` 对接） | 可选 |

**风险**
1. WebDAV 实现差异大（弱 ETag、MKCOL 返回码、If-Match 被忽略、大小写不敏感）→ 网关必须自证语义，不能信任上游。
2. CRDT 更新段与快照无限增长 → 依赖 compaction 与 GC；无 leader 时只写不压缩，需监控段数与体积。
3. 超大工程导出视图 >8MB 不可整体 PUT → v3 设 8MB 硬上限；协作真相走快照，旧工具只读导出视图。
4. 子工程深度与展开计算量 → 深度 ≤8，窗口增量失效，超时降级为静音占位并提示。
5. 多客户端同时 compaction → leader 租约 + 快照内容寻址 + 幂等；冲突快照可合并或丢弃。

**待确认**
- 历史与更新段保留策略由用户配置还是服务端统一（成本 vs 可恢复性）？
- 直连模式是否作为正式功能发布（测试矩阵成本高）？
- bounce 缓存放 WebDAV 还是仅本地（跨设备共享 vs 首播延迟）？
- `assets/` 是否需要按租户/工作区分区，以适配 S3-WebDAV 类网关的分页限制？
- `pinnedVV` 是否完全替代旧 `pinnedRev`（当前以 `pinnedVV` 为准，`pinnedRev` 仅迁移读取）？
