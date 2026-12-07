# 02 存储层与项目格式（WebDAV 优先）

> 目标：以 WebDAV 作为唯一持久化后端，浏览器可直连、也可经 Go 网关（`dawd`）；项目格式支持嵌套子工程、内容寻址资产与离线编辑。本文只定契约与取舍，不含实现。

## 0. 决策摘要

| # | 决策 | 取舍理由 |
|---|---|---|
| D1 | WebDAV 为唯一文件真相，本地只做缓存 | 用户自带存储（Nextcloud/坚果云/自建），零迁移成本 |
| D2 | 生产走 Go 网关，直连仅作兼容模式 | 浏览器无法可靠处理 Digest、CORS 预检与 If-Match |
| D3 | 文档（project.json）与资产（大文件）分离 | 文档小且频繁 PUT；资产大、只写一次、按内容寻址 |
| D4 | 单写者 + 快照历史，v1 不做 CRDT | 音乐工程天然低并发；三方合并 + 冲突副本兜底更便宜 |
| D5 | 子工程 = 相对引用 + bounce，不共享内存图 | 可独立打开/渲染，缓存可精确失效，避免工程图爆炸 |

## 1. 目录布局

```
<bucket>/                          # WebDAV 挂载根（一个用户可有多个 mount）
  projects/
    <projectId>/                   # 目录名 = 工程 id，重命名工程不改目录
      project.json                 # 唯一入口文档
      sub/<name>/project.json      # 嵌套子工程（可任意层，深度上限 8）
      .dawol/
        history/<rev>-<ts>.json.gz # 历史快照（网关异步写）
        locks/<projectId>.lock     # 单写者租约信息
        bounces/<cacheKey>.wav     # 服务端/离线渲染产物
  assets/<h[0:2]>/<h[2:4]>/<h>.<ext>   # 全局内容寻址区，跨工程去重
  trash/<yyyy-mm>/<projectId>/       # 删除暂存，7 天后 GC
```

- 一切路径为 POSIX、UTF-8 **NFC**、相对挂载根；禁止 `.`/`..`/`%2F`/尾随空格点/反斜杠。
- `project.json` 是唯一入口，同级 `sub/` 只允许放子工程；`.dawol/` 为机器可写区，UI 隐藏。
- 资产路径由 hash 推导，不信任 manifest 里的 `path`（仅作缓存提示）。

## 2. project.json schema（v3 草案）

```json
{
  "format": "dawol.project", "version": 3, "minReader": 2,
  "id": "prj_01HX7K", "name": "专辑/01 开场", "rev": 42,
  "createdAt": "2026-12-07T10:00:00Z", "modifiedAt": "2026-12-07T12:30:11Z",
  "tempo": { "bpm": 128, "timeSig": [4, 4], "swing": 0.0, "ppq": 960 },
  "master": { "gainDb": -1.5, "limiter": { "ceilingDb": -0.3 } },
  "assets": [
    { "sha256": "9f2c…", "kind": "sf2", "bytes": 4194304 }
  ],
  "tracks": [{
    "id": "trk_drums", "type": "midi", "name": "Drums", "color": "#e07a5f",
    "instrument": { "kind": "sf2", "asset": "9f2c…", "bank": 128, "program": 0 },
    "gainDb": 0, "pan": 0, "mute": false, "solo": false,
    "automation": [{ "param": "volume", "curve": "linear", "points": [[0, 1.0], [7680, 0.7]] }],
    "clips": [{
      "id": "clp_a1", "start": 0, "length": 7680, "loop": 2, "gainDb": 0,
      "notes": [[36, 0, 240, 100], [38, 480, 240, 92]],
      "automation": [{ "param": "filter.cutoff", "curve": "step", "points": [[0, 0.4], [960, 0.9]] }]
    }]
  }],
  "subprojects": [{
    "id": "sub_drums", "path": "sub/drums/project.json", "offset": 0,
    "gainDb": 0, "mute": false, "pinnedRev": null, "bounceAsset": "3ab1…"
  }]
}
```

| 字段 | 类型 | 说明 |
|---|---|---|
| `version` / `minReader` | int | 写入版本 / 可读最低版本；reader < `minReader` 必须拒绝打开而非降级 |
| `rev` | int | 每次成功 PUT 单调 +1，用于本地队列排序与冲突判定 |
| `tempo.bpm` | number | 20–999；子工程可覆盖自身 tempo，父工程仅决定 bounce 对齐 |
| `tempo.ppq` | int | 固定 960，不随工程变化（MIDI 兼容） |
| `tracks[].type` | enum | `midi` \| `audio` \| `subproject`（内联子工程不推荐，仅导出用） |
| `notes` | `[pitch,tick,dur,vel]` | 紧凑元组；pitch 0–127，vel 1–127，tick 为绝对 tick |
| `automation.points` | `[tick,value]` | 插值方式由 `curve` 决定（linear/step/bezier） |
| `assets[].sha256` | hex | 资产唯一真名；同 hash 只登记一次 |

未知字段必须原样保留（前向兼容），删除字段走 `deprecated` 标记两版后再移除。

## 3. 嵌套子工程

- **相对路径解析**：`path` 相对当前 `project.json` 所在目录；`canonical = NFC(normalize(base + "/" + path))`，解析结果必须仍在挂载根内，否则 `E_ESCAPE`。
- **规范路径去重**：去重键 = 解码 + NFC + 折叠重复 `/` + 大小写折叠（仅比较用，写入保留原始大小写）；同一 canonical 只允许一个活跃实例，第二处引用写入 `aliasOf: <id>` 而非复制。
- **循环引用检测**：打开/保存时对引用图做 DFS，维护 `visiting` 集合，命中即 `E_CYCLE` 并回传环路径；深度上限 8、节点上限 64。前端与网关各做一次（网关只做静态扫描，防止渲染死循环）。
- **编辑传播**：只允许编辑子工程自身文件，父工程绝不写子工程。父工程的"传播"是**失效 + 重渲染**：子工程 `rev` 变化 → 父工程中该实例 `bounceAsset` 置空 → 后台重算。`pinnedRev` 非 null 时钉死版本，不跟随 HEAD。
- **bounce/缓存失效键**：`cacheKey = sha256(子工程内容hash ‖ sort(递归依赖 hash) ‖ engineVersion ‖ renderSettings)`；依赖 hash 递归收集子工程自身及其资产。任一输入变化即缓存失效，旧 bounce 留在 `.dawol/bounces/` 由 LRU 淘汰。

## 4. WebDAV 操作矩阵

| 操作 | 用途 | 关键约束 | 失败处理 |
|---|---|---|---|
| `PROPFIND` Depth 0/1 | 列目录、取 ETag/长度 | 只用 0 与 1；`Depth: infinity` 被多数服务器禁用 | 逐层降级遍历 |
| `MKCOL` | 建目录 | 201 成功；405 视为已存在；409 父不存在 | 先建父，幂等重试 |
| `PUT` + `If-Match` | 写文档 | 更新必须带 `If-Match: "<etag>"`；新建用 `If-None-Match: *` | 412 → 三方合并；409 → 补目录 |
| `GET` + `Range` | 读资产/续传 | 校验 206 与 `Content-Range`；ETag 变化则丢弃分片 | 416 → 从 0 重来 |
| `MOVE` + `Overwrite: T` | 移动/改名 | 移动被引用目录会断相对路径 → 禁止；只允许移动叶子资产 | 复制 + 改引用 + 删源 |
| `DELETE` | 删工程/资产 | 资产按引用可达性 GC，UI 删除只删引用 | 404 视为成功 |
| `LOCK` / `UNLOCK` | 单写者租约 | 只作提示，300s 超时，心跳续租 | 423 → 进入只读 |
| `PROPPATCH` | 存 `dawol:rev` 等死属性 | 非所有服务器支持 | 忽略，回落到文档内 `rev` |

**ETag 与并发**：上游 ETag 强弱不一（Nextcloud 弱 ETag、部分实现每次 GET 变化）。网关统一计算强 ETag = `"sha256(body)[0:16]"` 并覆盖上游；所有写必须带 `If-Match`，网关**拒绝无条件覆盖写**。同一文档的并发 PUT 由网关串行化（按 canonical 路径加锁），保证 412 语义可信。

## 5. 浏览器直连限制与 Go 网关

| 限制 | 直连影响 | 网关对策 |
|---|---|---|
| CORS：`PROPFIND`/`MOVE`/`LOCK` 非简单方法，`Depth`/`If-Match`/`Authorization` 触发预检 | 多数自建服务不返回 `Access-Control-Allow-Methods` | 同源 `/dav/{mount}/*` 反向代理 |
| Digest：需先收 401 再算 MD5，Nextcloud 常对 WebDAV 关闭 | 直连基本不可用 | 凭据托管在 Go 侧，Basic/Digest 由服务端完成 |
| Cookie/OAuth 会话不可跨域携带；客户端证书浏览器不可用 | — | 网关持有 Token/mTLS |
| 大文件无分片、无并发控制 | 上传 2GB SF2 易卡死/超时 | 分片上传 + 服务端串行化 |
| 207 解析差异、大小写、编码差异 | 症状随机且难复现 | 网关规范化路径与状态码 |

直连模式仅面向"自带服务器且通过能力探测（`OPTIONS` + `PROPFIND Depth:0` + 试探 `PUT If-None-Match`）"的场景；探测失败即提示切换到网关模式。

## 6. 本地缓存、离线编辑与同步

- **分层**：OPFS 存二进制（资产副本、bounce、waveform 峰值）；IndexedDB 存文档快照、op log、索引（`projectId → {baseRev, baseEtag, dirty}`）。
- **写入路径**：编辑 → 改内存 → 500ms 内落 op log（IndexedDB 事务）→ 2s 空闲或 15s 上限触发远端 PUT。
- **离线队列**：op 记录 `{seq, projectId, baseRev, snapshot, idemKey}`；同一工程连续 op 压缩为最新快照（音乐编辑的 patch 语义弱，快照更省心），`idemKey` 供网关幂等去重。
- **重连同步**：`PROPFIND Depth:0` 取远端 ETag/rev；等于本地 `baseRev` 则直接 flush；不等则拉远端文档做三方合并（base = 最后同步快照）。
- **冲突检测**：以 ETag/`rev` 双条件判定；PUT 返回 412 即为并发写，进入合并而非重试覆盖。
- **三方合并**：以 `id` 为节点键做结构化合并；track/clip/note/subproject 按 id 集合求增删；同 id 字段冲突以 `modifiedAt` 后写胜，**落败版本不静默丢弃**，写入 `.dawol/conflicts/<projectId>/<ts>.json` 并在 UI 提示。note 无 id 时降级为按 `[clipId,pitch,tick]` 匹配，仍冲突则整 clip 取一侧并生成 `project.conflict-<deviceId>.json`。

## 7. 自动保存、崩溃恢复与历史

- **自动保存**：本地 op log 立即写 + 远端 15s 节流；失焦/切后台/`visibilitychange` 立即 flush。`navigator.sendBeacon` 不支持自定义方法，改用 `fetch(..., {keepalive:true})`，且文档 < 64KB 才允许。
- **崩溃恢复**：启动时若 `dirty=true`，比较本地快照 `rev` 与远端 `rev`：本地更新则提交，远端更新则走 §6 合并，未 flush 的 op 按 `seq` 重放。
- **原子性**：PUT 本身原子（旧 ETag 或新 ETag，无半写文档）；资产先写后引用，孤儿由 GC 处理。
- **历史版本**：每次成功 PUT 后网关异步写 `.dawol/history/<rev>-<ts>.json.gz`；保留最近 50 个 + 每日首版 7 天，超限从旧删。"恢复到此版本"生成新 `rev`，不重写历史。

## 8. 内容寻址资产与去重

- **命名**：`assets/<h[0:2]>/<h[2:4]>/<h>.<ext>`，`h` 为小写 sha256；`ext` 仅提示，`kind`（`sf2`/`audio`/`sample`/`impulse`）以 manifest 为准。
- **去重**：写前 `PROPFIND` 目标路径；存在则只登记引用，不存在则 `PUT If-None-Match: *`（412 视为已存在，安全）。
- **GC**：不做实时引用计数；遍历全部 `project.json`（递归子工程）求可达 hash 集合，与 `assets/` 求差，孤儿移到 `trash/`，7 天后物理删除。
- **大资产**：SF2/长音频走网关分片 `POST /api/assets/{sha256}/parts/{n}`，全片到齐且总长与 hash 匹配才合并；客户端仅在合并成功后写引用。
- **派生数据**：waveform 峰值、频谱图不入 `assets/`，存本地 OPFS（键 `peaks/<sha256>`），可随时重建。

## 9. 多用户、分享与只读链接

| 场景 | 机制 | 说明 |
|---|---|---|
| 团队共享 | WebDAV 原生 ACL/组 | 权限以目录为单位；`assets/` 对成员只读 |
| 分享链接 | 网关签发 JWT（path + exp + scope=ro） | 链接不含 WebDAV 凭据，走 `GET /s/{token}/*` |
| 只读编辑 | 客户端 `readOnly` + 禁用写操作 | UI 强制，网关二次校验 scope，双保险 |
| 并发编辑 | LOCK 租约 30s 心跳 + "他人正在编辑"提示 | v1 明确不支持实时协同，冲突走 §6 |

## 10. 导入导出与打包

- **MIDI**：`.mid` 解析为 notes（对齐 ppq 960）；v1 只取首个 tempo，多段 tempo map 记为丢失并警告。导出支持整工程或选中轨道（`format 1`）。
- **SF2**：导入即上传为内容寻址资产；`instrument` 只存 `asset+bank+program`，绝不内嵌采样。
- **音频**：导入转 WAV/FLAC 存资产；bounce 导出为 `bounces/<cacheKey>.wav`（键见 §3）。
- **打包**：`.dawolz` = zip{`manifest.json`（格式版本 + 文件 hash 列表）+ `project.json` + 递归子工程 + 可达资产}，**不含** bounce、峰值、历史。导入按 hash 去重；缺失资产显式报错，不静默静音。

## 11. 与 Go 服务的 API 边界、风险与待确认

边界原则：WebDAV 是唯一文件真相；Go 只负责**凭据代理、并发串行化、历史与 GC、媒体转码**四件事，**不解析** `project.json` 业务语义（只校验 JSON 合法性与 `version`），避免双份 schema 漂移。

| 端点 | 职责 | 必要性 |
|---|---|---|
| `/dav/{mount}/*` | WebDAV 反向代理、ETag 规范化、强制 If-Match、单文档串行化 | 必须 |
| `/api/mounts` | 挂载与凭据 CRUD（加密存储，永不下发明文） | 必须 |
| `/api/assets/*` | 分片上传、hash 校验、合并、存在性查询 | 必须（大文件） |
| `/api/share/*` | 签发/吊销只读 token | 必须 |
| `/api/gc` | 孤儿资产、trash、历史清理（定时） | 必须 |
| `/api/render/*` | 服务端 bounce / 转码（`daw-render` 对接） | 可选 |

**风险**
1. WebDAV 实现差异大（弱 ETag、MKCOL 返回码、If-Match 被忽略、大小写不敏感）→ 网关必须自证语义，不能信任上游。
2. 单写者模型在多人场景退化，若无可见的只读/冲突提示，用户会认为丢数据。
3. 超大工程（>8MB JSON）整体 PUT 不可接受 → v3 设 8MB 硬上限并报错，v4 预留分片文档 + 编辑日志（op log 直接作为持久格式）。
4. 子工程深度与 bounce 计算量 → 深度 ≤ 8，bounce 走 Worker 与服务端渲染，超时降级为静音占位并提示。

**待确认**
- 是否要支持同工程多设备同时编辑（当前 v1 = 否，只支持只读并存）？
- 历史保留策略由用户配置还是服务端统一（成本 vs 可恢复性）？
- 直连模式是否作为正式功能发布（测试矩阵成本高）？
- bounce 缓存放 WebDAV 还是仅本地（跨设备共享 vs 首播延迟）？
- `assets/` 是否需要按租户/工作区分区，以适配 S3-WebDAV 类网关的分页限制？
