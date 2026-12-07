# DAWOL 总体方案（Plan v2）

> 状态：**规划完成，尚未实现**。日期：2026-12-07。
> 一句话：一个 WebDAV 优先、纯 Canvas 自绘、Rust→WASM 的浏览器 DAW；实时协作 + live-link 嵌套子工程；Go 提供项目/网关、可选实时 relay 与独立云渲染；钢琴卷帘、WebDAV 音源、QuickJS 表达式/脚本、WebMCP 均为一等能力。
> 许可证：**AGPL-3.0-or-later**（见 `LICENSE`）。旧版 v1 中“单写者 + 三方合并”“嵌套仅 bounce”“内置默认音源”等结论已废弃，以 `docs/design/00-delta-v2.md` 与本文为准。

## 0. v2 变更摘要

| 新要求 | 对方案的改变 |
|---|---|
| 不内置默认音源，音源从 WebDAV 拉取 | 工程只存 `asset sha256 + bank/program`；`Sf2Source` Range 流式读取 + OPFS 缓存；缺失 `E_MISSING_ASSET`，静音但可编辑，渲染 422 |
| 实时协作必须做，可选 Go relay | CRDT 文档（v1 主选 Loro）；presence/ephemeral；`daw-relay` WebSocket 广播；本地 undo；离线重连 |
| 嵌套子工程实时联动，当前编辑器视为片段 | 子工程 = 独立 CRDT 文档；父级 placement = compound clip；递归展开；conform/absolute 时间映射；环检测 |
| 许可证 AGPL | 前端 + 三个 Go 服务全部 AGPL；`/source`、镜像内 `SOURCE`；依赖许可审计 |
| 浏览器只做 baseline | WebGL2 / AudioWorklet / WASM / OPFS 等 Baseline 硬底线；WebGPU、SAB、WebMCP 仅增强 |

## 1. 目标与边界

### 1.1 v1 必须做到

| 能力 | 验收口径 |
|---|---|
| WebDAV 优先 | 打开/保存/自动保存/离线编辑/协作全部经 `StorageProvider`；默认 `webdav`，开箱可用 `local` |
| 纯 Canvas UI | 除文件选择/IME/剪贴板等兜底外无 DOM 控件；Baseline 浏览器 + 高 DPI 正常 |
| 钢琴卷帘 | 10k 音符 60fps、100k 30fps；选择/拖动/缩放/力度/吸附/复制/撤销/MIDI 导入导出 |
| 实时协作 | 多用户同时编辑、presence、离线重连、本地撤销；同区域更新 p95 ≤150ms |
| 嵌套 live | 子工程作为 compound clip 播放/编辑；子改动实时反映；递归渲染；环/深度限制 |
| 音源 | 无默认音源；从 WebDAV/本地导入 SF2；Range 流式 + OPFS；缺失显式报错 |
| 表达式与脚本 | `=js\`...\`` 表达式、用户脚本生命周期、统一 QuickJS、可撤销写入 |
| WebMCP | 工具清单单一契约；浏览器 + 服务端双栈；写操作确认与审计 |
| 云渲染 | 独立 `daw-render`；任务/进度/取消/产物回写；与实时引擎同一 DSP 核 |
| 神经乐器 | `Instrument` 云实现 + 回退 SF2；不阻断走带 |
| 合规 | AGPL 源码提供、依赖许可清单、Baseline 诊断页 |

### 1.2 v1 明确不做

- 端到端加密（E2E）；v1 为 TLS + 服务端 ACL。
- 轨道级 ACL；v1 文档级权限。
- 任意 VST/AU 插件；第三方 DSP 以 wasm 插件 ABI 为后续方向。
- 移动端完整手势体系；v1 桌面优先，触控只保证基本点击/拖动。
- 音频录音/麦克风输入。
- 脚本市场、脚本签名分发；manifest 预留 `signature`。
- SF3 一等支持；默认只承诺 SF2，SF3 视许可与解析器评估。
- 实时多人“sample-accurate”远程同步；只承诺编辑收敛，不承诺音频样本级对齐。

## 2. 核心决策

| # | 决策 | 理由 |
|---|---|---|
| D1 | WebDAV 是耐久真相；CRDT 是协作真相；`project.json` 是导出视图 | 用户自带存储；离线/多端合并有明确基线；旧工具仍可读 |
| D2 | 生产默认经 Go 网关访问 WebDAV，直连仅兼容模式 | 浏览器无法可靠处理 Digest、CORS、弱 ETag |
| D3 | 每个工程/子工程一个独立 CRDT 文档（v1 主选 Loro，MIT） | 独立房间、权限、版本向量；离线合并 |
| D4 | 实时协作必需；`daw-relay` 是**可选部署**的 Go WebSocket 广播层 | 远程低延迟；同源多标签可无 relay；relay 不解析 CRDT |
| D5 | WebDAV 持久化 = 不可变更新段 + 周期快照 + 导出视图 | 多客户端并发写不同文件名；不需要单写者锁 |
| D6 | 持久操作与 ephemeral 分离 | 光标/播放头/推子拖动不进历史；手势结束才提交 |
| D7 | 每用户本地 undo，只撤自己的操作 | 协作 undo 语义可控；undo 本身是 CRDT 操作 |
| D8 | 嵌套子工程 = live-link 独立文档，父级 placement/compound clip | 实时联动；不把子工程展开成子轨 |
| D9 | 子工程默认 `timeMode: conform`（按 beat），可选 `absolute`（按秒） | 音乐素材跟拍；锁秒素材显式选择 |
| D10 | 无默认音源；SF2 从 WebDAV Range 流式读取 + OPFS 缓存 | 用户自带音源；避免许可与包体问题 |
| D11 | Rust DSP 核同时编 wasm32 与 native；实时/离线/云渲染同一份代码 | 一致性靠相同产物，不靠两套实现对齐 |
| D12 | Canvas UI：wgpu 主路径，**WebGL2 为 Baseline 硬底线**，WebGPU/Canvas2D 增强/兜底 | Baseline 浏览器可用；WebGPU 不阻塞启动 |
| D13 | QuickJS 独立 wasm，跑专用 Worker；JS 只在控制速率执行并烘焙 | 解释器抖动不得进 2.67ms 实时预算 |
| D14 | WebMCP 双栈：浏览器 `navigator.modelContext` + 服务端 MCP；共享工具 schema | 本地/远程 Agent 行为一致；规范未定可降级 |
| D15 | Go 拆三个二进制：`dawd`、`daw-relay`、`daw-render` | 权限边界即攻击面边界；可独立扩缩容 |
| D16 | 许可证 AGPL-3.0-or-later；契约单一真相在 `contracts/` | 网络服务需供源；防前端/服务端/脚本漂移 |

## 3. 总体架构

```mermaid
flowchart LR
  subgraph Browser
    UI[Main Thread<br/>Canvas UI · wgpu]
    EW[Engine Worker<br/>CRDT · SF2 · bake · peaks]
    SW[Script Worker<br/>QuickJS wasm]
    AW[AudioWorklet<br/>DSP · mixer · FX]
    FS[OPFS / IndexedDB<br/>doc · assets · op log]
    UI <--> EW
    UI <--> SW
    EW <-->|SAB / postMessage| AW
    UI <--> FS
    EW <--> FS
  end

  subgraph Server
    D[dawd<br/>WebDAV gateway · ACL · MCP · jobs · static]
    L[daw-relay<br/>WebSocket rooms · presence]
    R[daw-render<br/>wazero · DSP · artifacts]
    PG[(Postgres)]
    B[(Blob store)]
  end

  subgraph External
    DAV[(WebDAV upstream<br/>Nextcloud / 自建)]
    NEU[Neural instrument<br/>model service]
  end

  UI <-->|HTTPS / SSE| D
  EW <-->|CRDT updates / awareness| L
  EW <-->|CRDT update segments / snapshots| DAV
  D <--> DAV
  D <--> PG
  D <--> B
  L <--> PG
  D -->|snapshot bundle| R
  R <--> B
  R <--> NEU
```

分层职责：

- **浏览器**：编辑、CRDT、实时音频、脚本、离线缓存。无服务端也可打开本地工程。
- **`dawd`**：项目目录、WebDAV 反向代理、认证、分享、MCP、任务编排、静态站点。**不合成音频、不转发编辑流**。
- **`daw-relay`**：WebSocket 房间、presence、环形缓冲、限流。**不解析 CRDT、不持久化工程、不碰音源**。
- **`daw-render`**：只接任务规格/快照包，执行离线/云渲染，产出内容寻址产物。**不碰用户凭据、不连 relay**。

## 4. 仓库结构

```
DAWOL/
  Cargo.toml                 # workspace
  rust-toolchain.toml
  crates/
    daw-model/               # 工程文档、命令/撤销、tempo map、placement
    daw-collab/              # Loro 封装、版本向量、undo、ephemeral、传输抽象
    daw-storage/             # StorageProvider、WebDAV、OPFS、更新段/快照、资产
    daw-dsp/                 # SF2 解析→SampleBank、合成器、FX、混音、离线渲染
    daw-audio-host/          # WebAudio 桥、AudioWorklet、SAB/postMessage、PDC
    daw-ui/                  # 节点树、布局、输入、焦点、控件、无障碍树
    daw-render/              # PaintList、wgpu(WebGL2/WebGPU)、Canvas2D、批处理
    daw-text/                # cosmic-text + fontdue、字体回退、IME 组合
    daw-pianoroll/           # NoteIndex、LOD、协作编辑交互
    daw-collab-ui/           # presence/连接状态/远端光标/compound clip 视图模型
    daw-script/              # JsEngine 抽象、表达式烘焙、脚本 manifest、权限
    daw-mcp/                 # 工具描述、schema 生成、浏览器/服务端传输适配
    daw-app/                 # 唯一 wasm-bindgen 入口、平台适配、装配
  web/
    index.html
    static/{worklets,fonts,js,vendor}/
  backend/
    go.work
    dawd/                    # module: cmd/dawd + internal/*
    relay/                   # module: cmd/daw-relay + internal/*
    render/                  # module: cmd/daw-render + internal/*
    shared/                  # module: protocol/blob/obs/config
  contracts/                 # project.v3.json, mcp/tools.v1.json, openapi, collab.v1.md
  tools/                     # build-quickjs.sh, build-wasm.sh, schema codegen
  docs/                      # PLAN.md + design/00..08
  tests/                     # e2e (Playwright), fixtures, null-test 工程
```

依赖方向：`daw-app → {ui, render, text, pianoroll, collab-ui, audio-host, script, storage, collab, model}`；核心 crate 不依赖 `wasm-bindgen`；只有 `daw-app` 允许 `web-sys/js-sys`。Go 侧 `dawd → shared`、`relay → shared`、`render → shared`，禁止互相 import。

## 5. 子系统设计摘要

> 详细契约见 `docs/design/00-delta-v2.md` … `08-license-baseline.md`。以下只列不可协商的接口与不变量。

### 5.1 UI 抽象层

- **Baseline**：WebGL2 + WASM + AudioWorklet + OPFS/IndexedDB + WebSocket + Pointer Events；WebGPU/SAB/WebMCP 仅增强，缺失有降级或诊断页。
- **六个抽象**：`RenderBackend`（wgpu/Canvas2D）、`Panel`、`InputRouter`、`FocusRing`、`TextSystem`、`TextureRegistry`。控件不直接触 DOM/GPU。
- **保留结构、立即绘制**：节点到“控件”粒度；音符/网格/波形是图元。
- **钢琴卷帘**：`NoteIndex` + 实例化 + LOD；10k/60fps、100k/30fps。
- **协作 UI**：连接状态、协作者列表、远端光标/选区/播放头、只读/离线/冲突角标；只撤自己的操作。
- **嵌套 UI**：compound clip 顶栏/角标/预览；双击进入子上下文；面包屑 + 父级 ghost；不展开成子轨。
- **无默认音源**：空轨道“Link SoundFont”；缺失资产角标不阻塞编辑。
- **无障碍/IME**：焦点控件 DOM 镜像；隐藏 input 承接 composition；文件/拖放/剪贴板 DOM 兜底。

### 5.2 存储层（WebDAV + CRDT）

- **目录**：`projects/<id>/project.json`、`sub/<name>/project.json`、`.dawol/collab/{updates,snapshots,leases}`、全局 `assets/<h[0:2]>/<h[2:4]>/<h>.<ext>`、`trash/`。
- **更新段**：`updates/<sha256>.crdt` 不可变、内容寻址；`If-None-Match: *`，412 视为已存在；多客户端可并发写不同文件。
- **快照**：`snapshots/<sha256>-<vv>.crdt`；打开时选覆盖最多 vv 的快照 + 未覆盖更新段合并。
- **导出视图**：`project.json` 带 `vv`；`If-Match` 写；412 时从 CRDT 重新导出，不做文件级三方合并。
- **离线**：CRDT 事务 + IndexedDB op log；重连按版本向量补齐；relay 环形缓冲不足则回源 WebDAV。
- **Compaction**：Web Locks + relay/`dawd` 租约选主；更新段 >200 个/16MB 或每 5 分钟；GC 已覆盖且 >7 天的段。
- **资产**：sha256 内容寻址；SF2 走 Range 流式 + OPFS；无默认音源；缺失/未授权/hash 不符显式报错。
- **权限**：文档级 ACL；父文档分享默认递归子文档与可达资产只读；资产 ACL 与文档 ACL 分开。

### 5.3 实时协作

- **CRDT**：Loro 主选（M0 PoC），Yrs/Automerge 备选；轨道/片段用 `MovableList`，note 用 `Map<noteId, Note>` + 墓碑；同字段 LWW，删除优先。
- **传输**：`CollabTransport` 抽象；`BroadcastChannel`（同源多标签）/ WebSocket relay / 未来 WebRTC。
- **帧**：`HELLO/WELCOME/UPDATE/AWARENESS/ACK/PING/PONG/ERROR`；二进制 + CBOR header；`seq` 去重、背压、环形缓冲。
- **relay**：房间键 `mountId + docId`；短时 Ed25519 JWT；只校验 scope，不解析内容；每房间 64 连接、50 msg/s、单 update 256KB。
- **Presence**：光标/选区/播放头/试听，20–30Hz，TTL 15s，不落盘。
- **Undo**：本地栈；远端操作不撤销；撤销本身进 CRDT；冲突提示“字段已被他人修改”。
- **持久化**：客户端写更新段；relay 不持久化；`dawd` 负责 token/ACL/租约/审计。
- **安全**：TLS + 文档 ACL；无 E2E；不提供任意文件/URL 工具。

### 5.4 嵌套 live 子工程

- **模型**：子工程独立 CRDT 文档；父级 placement `{id, docId, path, offset, length, gainDb, mute, color, timeMode, loop, pinnedVV}`；`docId` 与路径解耦。
- **时间**：子文档拥有自己 tempo map；`conform`（默认，按 beat）或 `absolute`（按秒）；v1 不做音频时间拉伸，drift 显式警告。
- **展开**：Worker 递归展开为扁平 `(frame,event,sourceChain)`；父引擎只对父图做一次 PDC；同帧 note-off 先于 note-on。
- **缓存**：`cacheKey = H(sort(docId→VV) ‖ canonical(placement) ‖ engineVersion ‖ renderSettings)`；只重建相交窗口。
- **环/限额**：创建链接时按 `docId` 祖先链检测；深度 ≤8、节点 ≤64；超限 `E_SUB_*`。
- **权限/缺失**：无子文档读权限显示只读占位；缺失/离线有快照继续，无快照显式报错；禁止静默空音频。
- **分享/打包**：默认递归；`embed` 为 fork，`freeze` 用 `pinnedVV`；`.dawolz` 递归打包。

### 5.5 音频引擎

- **线程**：Main / Engine Worker（CRDT、SF2、展开、烘焙）/ Script Worker / AudioWorklet；音频线程零分配、零锁、零 panic、零 JS。
- **时基**：引擎采样帧 `i64` 是唯一真相；tick 仅编辑坐标；tempo map 整数有理数累加。
- **音源**：`Sf2Source` Range 流式 + OPFS；rustysynth 解析 + 自有扁平合成器；全局 512 voice、单乐器 256；缺失静音可编辑，渲染 422。
- **一致性**：实时 = 不做墙钟等待的离线；同 128 帧块、同图、同种子、同 voice 上限、同 `reset()`；CI null test < −120 dBFS。
- **协作参数**：推子/旋钮 ephemeral 30Hz，`pointerup` 提交 CRDT；远端 10–20ms 平滑；自动化批量提交。
- **神经乐器**：Streaming/Frozen/Hybrid；延迟进 PDC；回退阶梯：流 → 缓存 → SF2 → 静音 + 角标。

### 5.6 脚本与 WebMCP

- **QuickJS**：QuickJS-NG 独立 wasm（Emscripten standalone 主方案，wasm32-wasi 备选），专用 Worker；`daw-script` 只走消息协议。
- **统一运行时**：一个 Worker、一个 QuickJS 实例、每项目一个 Context、每脚本一个 Realm；内存 128MB/项目；interrupt handler 中断死循环。
- **控制速率 + 烘焙**：表达式/自动化在 Worker 求值后写 `AutomationCache`；音频线程只插值；渲染服务不需要 QuickJS。
- **安全**：默认无 DOM/网络/凭据；能力逐项授权；写操作走 `Command`（可撤销、带 `source`）；导入工程默认禁用脚本。
- **WebMCP**：浏览器 `navigator.modelContext` + 服务端 `POST /v1/mcp`；离线本地同名工具；`contracts/mcp/tools.v1.json` 单一 schema；ETag 不匹配 `E_CONTRACT`。
- **协作工具**：`collab.presence`、`collab.undo` 等；MCP 写工具二次确认与审计。

### 5.7 服务端

| 服务 | 职责 | 禁止 |
|---|---|---|
| `dawd` | WebDAV 网关、挂载/凭据、资产分片、分享、MCP、任务队列、静态站点、文档 ACL、relay token、compaction 租约、AGPL 供源 | DSP/SF2 解析、实时编辑流转发 |
| `daw-relay` | WebSocket 房间、presence、环形缓冲、限流、指标 | 解析/合并 CRDT、持久化工程、音频、音源 |
| `daw-render` | 拉取快照包 → wazero 执行 DSP wasm → 母带/分轨 → 产物登记 | 用户表、Authorization、WebDAV 客户端、relay |

- **任务队列**：Postgres `SKIP LOCKED`；`jobKey = H(principal ‖ canonicalJSON(spec))`；幂等；30s 租约；协作式取消；可重试分类 + 死信。
- **渲染**：默认 wazero 跑 wasm32-wasi 的 `dawcore.wasm`；`-tags nativecore` 仅桌面；CI null test。
- **快照包**：递归 `{docId, vv, sha256}` + 资产 hash；缺失子文档/资产 422；`daw-render` 不连 relay。
- **部署**：`dawd serve|migrate|gc`、`daw-relay serve`、`daw-render worker`；compose 含 PG、可选 Redis/MinIO/OTel；COOP/COEP 仅 SAB 增强需要。
- **AGPL**：`/source` 免登录提供同版本源码、lockfile、构建命令、校验和；镜像内 `LICENSE/NOTICE/SOURCE`；至少保留 3 年。

### 5.8 许可证与 Baseline

- **AGPL-3.0-or-later**；网络交互即触发源码义务；修改版必须提供修改版源码；Docker 镜像 label + `/source`。
- **依赖**：MIT/Apache/BSD 兼容；MPL 文件级 copyleft 可用；LGPL（如 oxisynth）不进浏览器静态 wasm；QuickJS/rustysynth/Loro 均为 MIT。
- **用户内容**：工程、SF2、采样、模型输出不因 AGPL 重新许可；导入展示许可元数据；不内置音源。
- **Baseline**：Chrome/Edge 109+、Firefox 115 ESR+、Safari 16.4+（发布时锁 browserslist）；缺 WebGL2/AudioWorklet/WASM/OPFS 进诊断页，禁止黑屏。
- **诊断页**：静态 HTML，列出缺失能力、`crossOriginIsolated`、GPU adapter、存储配额、WebDAV 可达性；错误码固定。

## 6. 关键数据契约

### 6.1 `project.json`（v3 导出视图，摘要）

```json
{
  "format": "dawol.project", "version": 3, "minReader": 2,
  "id": "prj_01HX7K", "name": "专辑/01 开场", "rev": 42, "vv": "AAEC…",
  "tempo": { "bpm": 128, "timeSig": [4, 4], "swing": 0, "ppq": 960 },
  "assets": [{ "sha256": "9f2c…", "kind": "sf2", "bytes": 4194304,
               "license": { "spdx": "CC-BY-4.0", "url": "…" } }],
  "tracks": [{
    "id": "trk_drums", "type": "midi", "name": "Drums",
    "instrument": { "kind": "sf2", "asset": "9f2c…", "bank": 128, "program": 0 },
    "clips": [{
      "id": "clp_a1", "start": 0, "length": 7680, "loop": 2,
      "notes": [[36, 0, 240, 100, "n1"], [38, 480, 240, 92, "n2"]],
      "automation": [{ "param": "filter.cutoff", "curve": "step", "points": [[0, 0.4]] }]
    }]
  }],
  "subprojects": [{
    "id": "plc_drums", "docId": "prj_01HX7S", "path": "sub/drums/project.json",
    "offset": 0, "length": 7680, "gainDb": 0, "mute": false,
    "color": "#e07a5f", "timeMode": "conform", "loop": 0, "pinnedVV": null
  }]
}
```

不变量：`ppq=960` 固定；notes 为 `[pitch,tick,dur,vel,id?]`；未知字段保留；`reader < minReader` 拒绝打开；单导出视图 8MB 硬上限；CRDT 段才是协作真相。

### 6.2 CRDT 更新段头

```json
{ "format": "dawol.crdt.update", "version": 1, "docId": "prj_01HX7K",
  "author": "c_01", "seq": 128, "vv": "AAEC…", "parents": ["sha256:…"],
  "createdAt": "2026-12-07T12:30:11Z", "payloadSha256": "…" }
```

### 6.3 relay 帧

`1B type | 4B headerLen | CBOR header | payload`；`HELLO/WELCOME/UPDATE/AWARENESS/ACK/PING/PONG/ERROR`；token 用 `Sec-WebSocket-Protocol`，不放 query。

### 6.4 渲染快照包

```json
{ "snapshot": { "root": {"docId":"prj_1","vv":"AAEC…","sha256":"…"},
                "docs": [{"docId":"prj_2","vv":"…","sha256":"…"}],
                "assets": ["sha256:…"] },
  "range": {"startTick":0,"endTick":15360},
  "audio": {"sr":48000,"ch":2,"format":"wav24","dither":"tpdf"},
  "stems": ["track:trk_drums","bus:master"],
  "engine": {"version":"git-sha","blockSize":128,"seed":1} }
```

### 6.5 MCP 工具（v1）

`project.list/read/patch`、`dav.list/stat`、`collab.presence/undo`、`render.submit/status/cancel`、`share.create/revoke`、`asset.putRef`。全部带 scope；`project.patch` 必须 `baseVV` + 幂等键；写工具默认二次确认。

## 7. 里程碑

| 里程碑 | 范围 | 退出标准 |
|---|---|---|
| **M0 基建与去风险** | workspace/CI、wasm 构建、`dawd` 骨架、wgpu Baseline、AudioWorklet、QuickJS wasm、Loro CRDT PoC、`daw-relay` 双客户端 PoC、WebDAV Range/条件写、AGPL/Baseline 清单 | 所有原型跑通；CI 绿；M0 五个 Loro 验证点有结论；LICENSE/诊断页就位 |
| **M1 CRDT 模型与存储** | `daw-model` + `daw-collab` + `daw-storage`；project v3 导出；OPFS/op log；更新段/快照；打开/保存/恢复 | 双端离线编辑后合并；快照+更新段可重建；`project.json` 可被旧工具读；无单写者锁 |
| **M2 UI 骨架 + presence** | 布局/输入/焦点/transport/track/timeline/对话框/a11y；连接状态/协作者列表/远端光标 | Baseline 三浏览器可用；纯键盘完成打开/走带/保存；远端光标 TTL 正常 |
| **M3 协作钢琴卷帘** | NoteIndex/实例化/LOD/编辑/力度/吸附/MIDI；并发编辑、远端选区、本地 undo | 10k/60fps、100k/30fps；双端并发音符/删除/移动收敛；undo 只撤自己 |
| **M4 音频 + 音源 + live nested** | AudioWorklet、tempo map、SF2 Range/OPFS、合成/FX/PDC；子工程递归展开；缺失资产语义 | 真实 SF2 连续播放 30min 无爆音；3 层嵌套与扁平工程 null test；缺音源渲染 422 |
| **M5 表达式/脚本/WebMCP** | QuickJS 运行时、表达式烘焙、脚本生命周期、权限、工具清单、服务端 MCP | 表达式改参数即时生效；脚本写可撤销；MCP 客户端可列/调工具并审计 |
| **M6 协作硬化 + live nested UI** | relay 集成、离线 1h、compaction、只读/分享、compound clip 进入/退出、子工程协作徽标 | 5 客户端 1h 收敛；relay 重启/断网恢复；compaction 不丢段；子编辑到父发声 p95 <150ms |
| **M7 云渲染 + 神经乐器** | 浏览器导出、`daw-render` + wazero、快照包、任务 API、产物回写、神经乐器适配 | 递归渲染与实时一致；取消/重试/幂等通过；断网回退 SF2 |
| **M8 硬化与发布** | 跨浏览器、性能、无障碍、安全审计、AGPL 供源、部署 | Baseline 矩阵通过；无 P0/P1；`/source` 可下载；compose 一键启动 |

> 排期建议：M0 1–1.5 周；M1–M2 各 2–3 周；M3–M4 各 2–3 周；M5–M6 各 2–3 周；M7–M8 3–4 周。单人全职约 6–8 个月（协作与 live nested 比 v1 显著增重），双人可压缩到 4–5 个月，以 M0 结论为准。

## 8. 测试与 CI

| 层 | 内容 |
|---|---|
| Rust 单测 | 模型命令/撤销、NoteIndex 区间查询、tempo 换算、路径规范化、SF2 zone 合并、包络/循环边界 |
| CRDT | 双端并发同 note 不同字段；同字段 LWW；删除 vs 编辑；100k note 合并；乱序/重复/丢包 |
| 属性测试 | 随机编辑序列 undo/redo 回原状态；随机 tempo map 下 tick↔frame 单调；CRDT 合并幂等 |
| 金标 | 参考工程 WAV 哈希；wasm vs native null test < −120 dBFS；嵌套展开 vs 扁平工程一致 |
| Go 单测 | 错误模型 golden、幂等状态机、路径越权 fuzz、WebDAV 假上游（弱 ETag/405/忽略 If-Match）、relay 房间状态机 |
| 契约 | project schema、OpenAPI 双向校验、MCP manifest ↔ handler ↔ TS 三方一致、CRDT 段头 |
| 集成 | testcontainers PG+MinIO；假上游 WebDAV；双客户端 relay 乱序/重连；compaction 并发 |
| E2E | Playwright：打开→协作→保存→重载→走带→导出；离线/重连；三浏览器；缺音源/缺子文档 |
| 性能 | 钢琴卷帘 10k/100k、DSP quantum、首屏、内存、协作延迟；阈值进 CI |
| 安全/合规 | 脚本逃逸、MCP scope 越权、路径穿越、zip 炸弹、SSRF、恶意 CRDT update；`cargo-deny`/`go-licenses`/SBOM |

CI 任务：`cargo fmt --check`、`clippy -D warnings`、`cargo test`、`wasm32` build、`go test ./...`、`go vet`、schema 校验、Playwright（nightly）、基准（nightly）、许可审计（每次发布）。

## 9. 性能预算

| 项 | 预算 |
|---|---|
| 单 quantum DSP | ≤1.2ms @48kHz/128 |
| 钢琴卷帘 | 10k 音符 60fps；100k 30fps（LOD 可 60） |
| CRDT | 单次 note 更新 ≤200B；100k note 首开 ≤3s；单 update 应用 ≤16ms |
| 协作 | 同区域 update p95 ≤150ms；presence ≤100ms；子编辑到父发声 p95 <150ms（同机） |
| 首屏可交互 | ≤2.5s（本地缓存命中 ≤1s） |
| 主 wasm 体积 | ≤8MB gzip（不含 SF2） |
| QuickJS wasm | ≤1.2MB gzip |
| 内存 | 常规 ≤1.5GB；100k 音符 ≤2GB |
| 保存延迟 | 本地 op log ≤500ms；远端更新段 2s 空闲/15s 上限 |

## 10. 风险登记

| 风险 | 影响 | 缓解 |
|---|---|---|
| WebDAV 实现差异（弱 ETag、忽略 If-Match、CORS） | 静默覆盖/无法保存 | 网关自证语义；强制条件写；假上游矩阵测试 |
| Loro 100k note 内存/更新包超预算 | 大工程卡顿 | M0 基准；note 分块/Map 切换；必要时换 Yrs |
| 实时协作并发/undo 语义 | 用户误解、数据争议 | 本地 undo；冲突提示；5 客户端 soak；只读历史 |
| 嵌套 live 递归/时间映射 | 展开错误、性能爆炸 | 深度/节点限制；窗口增量失效；null test；环检测 |
| 跨源隔离不可用 | 无 SAB，精度下降 | postMessage 正式路径；UI 标注；离线精确 |
| QuickJS wasm 构建链不可复现 | 脚本延期 | M0 原型；wasm32-wasi/Boa 备选；`JsEngine` 抽象 |
| SF2 远程加载/许可 | 就绪慢、无法分发 | Range + OPFS + 预取；不内置；导入展示许可 |
| wasm 与 native 浮点差异 | null test 不达标 | 统一跑 wasm（wazero）；容差实测 |
| 100k 音符性能 | 编辑卡顿 | NoteIndex + 实例化 + LOD；基准进 CI |
| 脚本/Agent 越权 | 数据损坏/泄露 | 默认零能力、逐项授权、写确认、审计 |
| 神经乐器延迟/成本/合规 | 不可用或昂贵 | 回退 SF2；内容寻址缓存；逐轨显式上传 |
| AGPL 供源/许可审计 | 合规风险 | 自动源码包、SBOM、`/source` 巡检、LGPL 禁入 |
| 范围膨胀 | 延期 | 严格按 M0–M8 退出标准；非目标不进 v1 |

## 11. 已确认决策（2026-12-07）

用户已确认第 1–6 项，以下为锁定口径，后续实现不再反复：

1. **relay 部署**：默认随 `dawd` 一起提供，可关闭；同源多标签可无 relay，远程协作需要 relay。
2. **子工程时间**：默认 `conform`（按 beat）；`absolute` 下子 tempo 变化冻结首遍秒长，显式警告 drift。
3. **协作权限**：v1 文档级 ACL；轨道级权限排后续版本。
4. **E2E 加密**：v1 不做，TLS + 服务端 ACL + 审计；E2E 后续。
5. **离线时长**：默认 1 小时可合并，配置可调；超过上限提示并禁止继续离线写入。
6. **AGPL 供源**：接受；每个对外版本提供免登录源码包、校验和、`/source` 与镜像内 `SOURCE`。
7. **SF3**：v1 只承诺 SF2；SF3 实验特性，未支持时 `E_UNSUPPORTED_SF3`，不引入 LGPL 到浏览器 bundle。
8. **渲染部署**：`daw-render` 可自建/桌面/云端；神经模型供应商未定，先留 `Instrument` 接口与回退。
9. **WebMCP 验收**：服务端 MCP 进 v1；浏览器 `navigator.modelContext` 特性探测，可用则启用。
10. **字体/商标**：随包字体用 OFL；产品名暂定 DAWOL，发布前复核 RFN 与商标。

## 11.1 开源与协作方式

- 仓库：`https://github.com/cxykevin/DAWOL`，**public**，AGPL-3.0-or-later。
- 开发方式：full vibe coding；M0 起用递归 workflow 子代理并行实现，主代理负责契约、合并与验证。
- 任何子代理不得改写 `docs/PLAN.md` 的已确认决策；变更先提 issue/PR。

## 12. 下一步（M0 立即执行）

1. 安装并锁定工具链：`rustup target add wasm32-unknown-unknown`、`cargo install trunk wasm-bindgen-cli`、Go 1.27、Node 26。
2. 建 workspace 与空 crate（`daw-model`、`daw-collab`、`daw-app` 等），提交首个可编译骨架。
3. 六个去风险原型：
   - wgpu 在 WebGL2 下画矩形 + 文本（Baseline）；
   - AudioWorklet 播放点击声，验证 postMessage 正式路径；
   - QuickJS-NG → wasm 的 `eval` 最小链路；
   - Loro 双端编辑/离线合并/100k note 基准；
   - `daw-relay` 双客户端 WebSocket 广播 + 版本向量补齐；
   - `dawd` 本地 WebDAV + `PUT If-Match`/Range + SF2 流式读取。
4. 固化 `contracts/project.v3.json`、`contracts/mcp/tools.v1.json`、`contracts/collab.v1.md`，接 CI 校验。
5. 落实 AGPL：`LICENSE`（已加）、`NOTICE`、`SOURCE` 模板、`/source` 端点、镜像 label。
6. 以上通过后进入 M1；任一项失败，先改对应设计文档再继续。

---

设计依据：`docs/design/00-delta-v2.md`、`01-ui.md`、`02-storage.md`、`03-audio.md`、`04-scripting-mcp.md`、`05-backend.md`、`06-collaboration.md`、`07-nested-live.md`、`08-license-baseline.md`。实现前请先确认第 11 节。
