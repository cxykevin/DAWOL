# 06 实时协作（CRDT + 可选 Go relay）

> 目标：v1 必须支持多用户实时编辑、离线重连与子工程 live-link；WebDAV 仍是耐久真相，relay 只是可选的低延迟广播层。
> 依据：`00-delta-v2.md` C2/C3、D15–D19/D22/D23；与 02 的“单写者 + 三方合并”冲突处，以本文为准。本文只定契约，不含实现。
> 日期：2026-12-07。

## 0. 决策摘要

| # | 决策 | 理由 / 边界 |
|---|---|---|
| D1 | 文档真相 = **CRDT**；主选 **Loro**（Rust/WASM，MIT），Yrs / Automerge 为备选 | 本地优先、离线合并、版本向量、ephemeral、undo 均现成；M0 做 PoC 后再锁定 |
| D2 | 每个工程、每个子工程各一个 CRDT 文档；`docId` 与路径解耦 | 嵌套 live-link 需要独立房间、独立权限、独立版本向量 |
| D3 | `project.json` 是**导出视图**，不是协作真相 | 兼容旧工具/渲染；冲突由 CRDT 合并，不做文件级三方合并 |
| D4 | 持久操作与瞬时流分离 | 音符/结构/自动化断点进 CRDT；光标/播放头/推子拖动/试听音符走 ephemeral，20–30Hz，不落盘 |
| D5 | 传输抽象 `CollabTransport` | 同源多标签 `BroadcastChannel`；远程 WebSocket（`daw-relay`）；WebRTC 未来；relay 不解析语义 |
| D6 | WebDAV 持久化 = 不可变更新段 + 周期快照 + 导出视图 | 多客户端可并发写不同文件名；不要求单写者锁；打开时合并 |
| D7 | 撤销 = 每用户本地栈 | 只撤自己的操作；远端操作不进本地栈；undo 本身是 CRDT 操作 |
| D8 | 权限按文档；relay 只校验 room token + scope，不解析内容 | 服务端零知识转发；内容级权限/审计在 `dawd` 与客户端 |
| D9 | v1 不做 E2E 加密 | TLS + 服务端 ACL；E2E 需要密钥分发与多设备恢复，后续版本 |
| D10 | 实时参数流不写入 CRDT 历史 | 每秒数百次推子更新若全量持久化会膨胀；手势结束才提交 |

## 1. CRDT 选型与 M0 验证

| 维度 | Loro | Yrs（Yjs） | Automerge |
|---|---|---|---|
| 语言/产物 | Rust core + wasm | Rust + wasm | Rust core + wasm |
| 富结构 | Map / List / MovableList / Text / Tree | Map / Array / Text / XML | Map / List / Text |
| 大文档 | 二进制紧凑、增量更新 | 成熟、生态大 | 历史强、内存/CPU 较高 |
| 离线/版本向量 | 原生 | 原生 | 原生 |
| Ephemeral/Awareness | `EphemeralStore` | Awareness | 需自建 |
| Undo | `UndoManager` | 需插件 | 需自建 |
| 许可 | MIT | MIT | MIT |
| 风险 | 生态较新、100k note 未实测 | 嵌套 Map 开销 | wasm 体积/性能 |

**M0 必须验证的 5 点**（不过关就换备选，不带着假设进 M1）：

1. 100k note、10k clip 的文档体积与内存；单次 note 编辑的更新包 ≤ 200B。
2. 双端离线 1 小时后合并正确；乱序/重复/丢包可收敛。
3. wasm 体积（gzip）与初始化时间；与主 wasm 分包的加载策略。
4. `MovableList` 重排 10k clip 的复杂度；note 用 Map 还是 List 的基准。
5. Undo/Ephemeral/版本向量 API 是否满足 §6/§7；不满足则评估 Yrs。

## 2. 文档模型

```text
ProjectDoc (LoroDoc)
  meta        LoroMap   { id, name, formatVersion, createdAt, ... }
  tempo       LoroMap   { bpm, timeSig, ppq: 960, segments: LoroList }
  tracks      LoroList<LoroMap>        // 顺序 = 混音器顺序
    id, name, type, color, gainDb, pan, mute, solo
    instrument LoroMap
    clips     LoroList<LoroMap>        // 时间线顺序
      id, start, length, loop, gainDb
      notes   LoroMap<noteId, LoroMap> // 按 id 存；按 tick 建索引
      automation LoroList<LoroMap>
  assets      LoroMap<sha256, LoroMap>
  subprojects LoroList<LoroMap>        // placement（见 07）
  scripts     LoroMap<scriptId, LoroMap>
```

- **note 用 Map 而非 List**：钢琴卷帘按 tick 排序，不依赖容器顺序；Map 避免并发插入时的索引位移。若 M0 测得 Map 开销过大，改用“按 1/16 分块的 LoroList”，但对外 API 不变。
- **note 记录**：`{id, pitch, tick, dur, vel, deleted?}`；删除写墓碑（`deleted=true`），不物理删除，保证并发编辑可合并；GC 在快照压缩时清理已被所有活跃版本覆盖的墓碑。
- **并发语义**：同字段 LWW；删除 vs 编辑按“墓碑优先”解释（删除后不再发声）；同 id 不可能由两端生成（id = `peerId + seq`）。
- **轨道/片段顺序**：`MovableList`；并发移动按 Loro 的移动语义收敛，UI 不假设“最后点击者赢”。
- **自动化**：断点 `{id, tick, value, curve}` 为持久操作；拖动中只发 ephemeral 预览，`pointerup` 提交一次批量更新。
- **大数组**：音符批量导入/量化走单个事务（`doc.transaction`），一次生成一个 update，禁止逐 note 提交。

## 3. 持久 vs 瞬时

| 数据 | 通道 | 频率 | 持久化 | 说明 |
|---|---|---|---|---|
| 音符增删改、clip/track 结构 | CRDT update | 每次事务 | 是 | 16–30ms 批量合并 |
| 自动化断点 | CRDT update | 手势结束/节流 100ms | 是 | 拖动中 ephemeral |
| 推子/旋钮/pan | ephemeral | 30Hz | 否 | 手势结束提交最终值 |
| 播放头/选中/光标 | ephemeral | 20–30Hz | 否 | TTL 15s |
| 试听音符（按住试听） | ephemeral | note-on/off | 否 | 不进入历史 |
| 走带 play/stop/locate | ephemeral + 本地权威 | 事件 | 否 | 协作方各自走带，不强制同步；可选“跟随主持人” |
| 通道/总线电平 | ephemeral | 30Hz | 否 | 仅显示 |

- 合并窗口：`requestAnimationFrame` 内合并为 1 个 update；后台标签页降为 100ms；单 update 上限 256KB，超限拆分。
- 远端 update 应用后只重建受影响索引（按 tick 区间）；不整树重排。
- 离线期间 ephemeral 直接丢弃；持久操作进本地 op log，重连后按版本向量补齐。

## 4. 传输协议

### 4.1 抽象

```rust
pub trait CollabTransport: Send {
    fn send(&mut self, msg: ClientMsg) -> Result<(), TransportError>;
    fn poll(&mut self) -> Option<ServerMsg>;
    fn close(&mut self, reason: CloseReason);
}
```

实现：`BroadcastChannelTransport`（同源多标签）、`WebSocketTransport`（`daw-relay`）、`WebRtcTransport`（未来）。上层只依赖 `CollabTransport`，不感知连接方式。

### 4.2 帧格式

WebSocket 二进制帧：`1 byte type | 4 byte headerLen | CBOR header | payload`。

| type | 方向 | payload | 说明 |
|---|---|---|---|
| `HELLO` | C→S | `{room, docId, clientId, token, vv, epoch}` | 加入房间；`vv` 用于补齐 |
| `WELCOME` | S→C | `{room, epoch, peers[], serverVV, maxUpdateBytes}` | 房间状态；`epoch` 防旧连接串台 |
| `UPDATE` | 双向 | CRDT update bytes | 持久操作；带 `seq`、`from` |
| `AWARENESS` | 双向 | `{clientId, seq, ttl, state}` | 不落盘、不重放 |
| `ACK` | S→C | `{seq}` | 可选；仅用于背压/诊断 |
| `PING/PONG` | 双向 | `{ts}` | 15s 心跳 |
| `ERROR` | S→C | `{code, retryable, retryAfterMs}` | `E_ROOM_AUTH` / `E_RATE_LIMIT` / `E_TOO_LARGE` / `E_EPOCH` |

- 重连：客户端带 `vv`；relay 从环形缓冲补发缺失 update；缓冲不足则回 `E_NEED_SNAPSHOT`，客户端改从 WebDAV 快照 + 更新段加载。
- 幂等：update 以 `(docId, clientId, seq)` 去重；重复应用 CRDT 本身幂等，但计数/审计需去重。
- 背压：每连接发送队列上限 8MB；超限先丢 `AWARENESS`，再断 `UPDATE` 慢客户端（`E_SLOW_CONSUMER`），不阻塞房间。
- 顺序：TCP 内有序；跨连接不保证，CRDT 负责收敛；`seq` 只用于诊断与去重。

## 5. 服务端：`daw-relay`

| 项 | 决策 |
|---|---|
| 形态 | 独立 Go 二进制（可与 `dawd` 同仓、同 compose；也可单独部署） |
| 职责 | 房间管理、WebSocket 广播、presence 转发、环形缓冲、限流、指标 |
| 不做的 | 不解析 CRDT、不合并、不持久化工程、不合成音频、不存用户凭据 |
| 房间键 | `docId`（不是路径）；`room = mountId + docId` 防跨租户 |
| 鉴权 | `dawd` 签发短 JWT：`{room, docId, scope: ro/rw, principal, exp≤10min}`；relay 校验签名与 scope |
| 只读 | `ro` 连接只能收 `UPDATE`/`AWARENESS`，发送即 `E_FORBIDDEN` |
| 水平扩展 | 单实例内存广播；多实例用 Redis Pub/Sub（可选）；不引入 CRDT 服务端 |
| 环形缓冲 | 每房间最近 10k update / 50MB；按序补发；超出回 `E_NEED_SNAPSHOT` |
| 限额 | 每房间 64 连接、每连接 50 msg/s、单 update 256KB、每租户 1k 房间；超限 429/关闭 |
| 观测 | `relay_rooms`、`relay_connections`、`relay_update_bytes`、`relay_dropped_awareness`、`relay_slow_consumer` |
| 安全 | TLS、Origin 校验、token 短时、审计连接事件；不记录 update 内容（只记长度/hash） |

`dawd` 负责：文档 ACL、token 签发、WebDAV 快照/更新段、compaction 调度、审计。relay 与 `dawd` 之间只共享 token 公钥与房间元数据，不共享数据库表。

## 6. 持久化与打开流程

### 6.1 WebDAV 布局

```text
<project>/.dawol/collab/
  updates/<sha256>.crdt          # 不可变更新段；header 含 docId/vv/author/seq
  snapshots/<sha256>-<vvHash>.crdt
  # 可选：leases/<docId>.json   # compactor 租约，非单写者锁
```

- 更新段文件名 = 内容 sha256；同内容重复写 `If-None-Match: *`，412 视为已存在。
- 快照是某个版本向量的完整状态；可存在多个，取“覆盖更新最多”的一个；其余可合并或丢弃。
- **不加中央可变索引**：打开时 `PROPFIND Depth:1` 列目录，解析 header 建 `hash → vv` 映射；大目录分页。
- `project.json` 由任一客户端/compactor 在节流后导出（`If-Match`），失败 412 就用 CRDT 重新导出；导出视图允许短暂落后，读取方优先看 `snapshot`。

### 6.2 打开

1. 拉 `project.json` 作为快速预览（可选）。
2. 列 `snapshots/`，选 vv 最大的快照加载；`updates/` 中未被快照 vv 覆盖的段按 `(author, seq)` 拓扑/因果序应用；无法判定的按 CRDT 幂等合并。
3. 若本地 OPFS 有更新版本，先本地合并，再与远端比对；缺段回源拉取。
4. 建立 `docId → DocHandle` 缓存；子工程按需加载（见 07）。
5. 连接 relay（若有 token）；`HELLO` 带本地 vv；补发/接收。

### 6.3 Compaction 与 GC

- **Leader 选举**：Web Locks `dawol-compact-<docId>`（同源多标签）+ relay 租约（跨设备，TTL 30s）；只有 leader 写快照。
- 触发：更新段 > 200 个或 > 16MB；或每 5 分钟。
- 步骤：读快照 + 未覆盖更新 → 生成新快照（含 vv）→ `PUT If-None-Match: *` → 导出 `project.json` → 删除已被新快照覆盖且 >7 天的更新段（可达性检查）。
- 无 leader 时客户端继续写更新段；不阻塞编辑。
- 快照损坏：校验 sha256 与 header；失败回退到上一个快照 + 更新段，并告警。

## 7. Presence、撤销与权限

### 7.1 Presence

```json
{ "clientId": "c_01", "user": {"id":"u1","name":"CXY","color":"#e07a5f"},
  "cursor": {"docId":"prj_1","trackId":"trk_1","tick":7680,"pitch":60},
  "selection": {"noteIds":["n1","n2"],"clipIds":[]},
  "playhead": 7680, "ts": 1765000000 }
```

- 20–30Hz 节流；TTL 15s；断线 30s 后从 UI 移除；不写 WebDAV。
- 远端光标按 `docId` 房间隔离；父工程只显示“子工程 X 有 N 人”的聚合徽标（07 §7）。
- 匿名只读分享：默认不广播 presence（防泄露），可配置只读光标。

### 7.2 撤销

- 每用户一个 `UndoManager`；只记录本地事务；`undo()` 生成逆操作并入 CRDT。
- 远端操作不进入本地栈；撤销后若同字段被远端改过，按 LWW 生效，UI 提示“该字段已被他人修改”。
- undo/redo 本身参与协作；重连后栈保留，但只对仍存在的本地操作有效；过期操作丢弃并提示。
- 跨文档不合并撤销（07 D9）：父 placement 与子音符各自撤销。

### 7.3 权限

| 主体 | 读 | 写 | presence | 说明 |
|---|---|---|---|---|
| owner/editor | ✓ | ✓ | ✓ | 文档 ACL |
| commenter | ✓ | 仅评论/标注（可选） | ✓ | v1 可只做只读 |
| viewer | ✓ | ✗ | 可选 | 只读分享 token |
| relay | 转发 | 按 scope 拒绝 | 转发 | 不解析内容 |

- token 由 `dawd` 签发，绑定 `room/docId/scope/exp`；relay 只验签。
- 文档级 ACL 在 `dawd`；轨道级权限为后续版本。
- 审计：连接/断开、update 长度与 hash、被拒绝的写；不记录明文内容。
- 恶意输入：update 先做大小/深度/节点数限制，再交给 CRDT；解析失败断开连接，不影响其他房间。

## 8. 音频与协作

- 推子/旋钮：本地立即生效；ephemeral 30Hz 广播；`pointerup` 写 CRDT 最终值；远端用 10–20ms 平滑，避免 zipper。
- 自动化：拖动中只发预览点；提交时一次批量写；远端合并后按 tick 重建缓存。
- 试听/预听：ephemeral，不写历史；不触发保存。
- 走带：默认各端独立；提供“跟随主持人”可选；播放头不参与 CRDT。
- 延迟：同区域 p95 update 往返 ≤150ms；presence ≤100ms；不承诺 sample-accurate 远程同步。
- 离线：本地 CRDT 正常编辑；重连合并；音频不因协作中断。

## 9. 测试与验收

| 层 | 用例 |
|---|---|
| CRDT | 双端并发改同一 note 不同字段；同字段 LWW；删除 vs 编辑；100k note 合并；乱序/重复/丢包 |
| 网络 | 5 客户端 1 小时随机操作；relay 重启；断网 1 小时；慢消费者；超大 update |
| 持久化 | 快照 + 更新段打开；快照损坏回退；compaction 并发；GC 不删可达段 |
| 权限 | 只读 token 写被拒；跨房间 token；过期 token；恶意 update |
| 音频 | 推子 30Hz 无 zipper；自动化提交；试听不落盘 |
| 性能 | 100k note 首开 ≤3s；单次更新 ≤16ms 应用；内存 ≤1.5GB |

**M0**：Loro PoC + relay 双客户端 echo + 版本向量补齐。**M1**：文档/OPFS/WebDAV 段。**M3**：协作钢琴卷帘 + presence。**M6**：离线重连 + compaction + 嵌套 live + relay 集成。**M7**：渲染快照。

## 10. 风险与待确认

| 风险 | 影响 | 缓解 |
|---|---|---|
| Loro 100k note 内存/更新包超预算 | 大工程卡顿 | M0 基准；note 分块/Map 切换；必要时换 Yrs |
| relay 无历史导致重连慢 | 体验差 | 环形缓冲 + 快照回源；客户端并行拉取 |
| 多客户端同时 compaction | 快照冲突/重复 | leader 租约；快照内容寻址；幂等 |
| `project.json` 导出落后 | 外部工具读到旧版 | UI 标注 vv；导出节流；渲染优先快照 |
| 协作 undo 语义误解 | 用户以为能撤他人操作 | 明确“只撤自己”；冲突提示；只读历史 |
| 权限只到文档级 | 不能细粒度 | v1 接受；轨道级 ACL 后续 |
| 无 E2E 加密 | 服务端可见内容 | TLS + ACL + 审计；E2E 后续 |
| WebRTC/NAT | 未来 P2P 不可用 | 以 relay 为默认；WebRTC 仅增强 |

**待确认**：relay 是否默认随 `dawd` 部署（建议是，可关闭）？匿名分享是否广播 presence（建议否）？是否接受“文档级权限”作为 v1 边界？离线 1 小时是否足够（可配置上限）？
