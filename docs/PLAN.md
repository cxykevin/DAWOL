# DAWOL 总体方案（Plan v1）

> 状态：**规划完成，尚未实现**。日期：2026-12-07。
> 一句话：一个 WebDAV 优先、纯 Canvas 自绘、Rust→WASM 的浏览器 DAW；Go 提供项目/网关服务与独立云渲染服务；钢琴卷帘、SoundFont、嵌套子工程、QuickJS 表达式与用户脚本、WebMCP 均为一等能力。

## 1. 目标与边界

### 1.1 v1 必须做到

| 能力 | 验收口径 |
|---|---|
| WebDAV 优先 | 打开/保存/自动保存/离线编辑/冲突提示全部经 `StorageProvider`；默认 `webdav`，开箱可用 `local` |
| 纯 Canvas UI | 除文件选择、IME、剪贴板等平台兜底外，无 DOM 控件；窗口缩放/高 DPI 正常 |
| 钢琴卷帘 | 10k 音符 60fps、100k 音符 30fps；选择/拖动/缩放/力度/吸附/复制/撤销/MIDI 导入导出 |
| SoundFont | 浏览器内解析 SF2（SF3 视确认）并实时演奏；复音、循环、包络、基础滤波 |
| 嵌套子工程 | 相对路径引用、循环检测、独立打开、bounce 缓存与失效 |
| 表达式与脚本 | 属性 `=js\`...\`` 表达式、用户脚本生命周期、统一 QuickJS、可撤销写入 |
| WebMCP | 工具清单单一契约；浏览器与服务端双栈；写操作确认与审计 |
| 云渲染 | 独立 `daw-render`；任务提交/进度/取消/产物回写；与实时引擎同一 DSP 核 |
| 神经乐器 | 预留 `Instrument` 实现与云渲染协议；不可用时回退 SF2，不阻断走带 |

### 1.2 v1 明确不做

- 实时多人共编（CRDT）；v1 为单写者租约 + 冲突副本。
- 任意 VST/AU 插件；第三方 DSP 以 wasm 插件 ABI 为后续方向。
- 移动端完整手势体系；v1 桌面优先，触控仅保证基本点击/拖动。
- 音频录音/麦克风输入（先留接口，不排进 v1）。
- 脚本市场、脚本签名分发（manifest 预留字段）。

## 2. 核心决策

| # | 决策 | 理由 |
|---|---|---|
| D1 | WebDAV 是唯一文件真相，本地只做缓存 | 用户自带存储，零迁移；离线与多端同步有明确基线 |
| D2 | 生产默认经 Go 网关访问 WebDAV，直连仅兼容模式 | 浏览器无法可靠处理 Digest、CORS 预检、弱 ETag |
| D3 | 工程文档与资产分离；资产内容寻址 | 文档小且频繁写；大文件只写一次、可去重 |
| D4 | 嵌套子工程 = 相对引用 + bounce，不共享可变内存图 | 可独立打开/渲染，缓存可精确失效 |
| D5 | 单写者 + 快照历史；不做 CRDT | 音乐工程低并发；三方合并 + 冲突副本足够 |
| D6 | 实时与离线共用**同一份 Rust DSP 核**（wasm32 / native） | 一致性靠同一产物，不靠两套实现对齐 |
| D7 | 固定 128 帧内部块；SAB 优先、postMessage 降级 | 块大小影响滤波/自动化量化，必须钉死 |
| D8 | Canvas UI：wgpu 主路径（WebGPU→WebGL2），Canvas2D 兜底；保留树 + 每帧 PaintList | 音符数量决定必须实例化批量；焦点/IME 需要持久状态 |
| D9 | QuickJS 独立 wasm 模块，跑在专用 Worker；JS 只在控制速率执行并烘焙 | 解释器抖动不得进入 2.67ms 实时预算 |
| D10 | Go 拆两个二进制：`dawd` 与 `daw-render`，权限边界即攻击面边界 | 渲染机不接触用户 WebDAV 凭据 |
| D11 | 契约单一真相：`contracts/`（project schema、MCP tools、job spec、OpenAPI） | 防前端/服务端/脚本三处漂移 |

## 3. 总体架构

```mermaid
flowchart LR
  subgraph Browser
    UI[Main Thread<br/>Canvas UI · wgpu]
    EW[Engine Worker<br/>SF2 parse · bake · peaks]
    SW[Script Worker<br/>QuickJS wasm]
    AW[AudioWorklet<br/>DSP · mixer · FX]
    FS[OPFS / IndexedDB<br/>cache · op log]
    UI <--> EW
    UI <--> SW
    EW <-->|SAB / postMessage| AW
    UI <--> FS
  end

  subgraph Server
    D[dawd<br/>WebDAV gateway · auth · MCP · jobs · static]
    R[daw-render<br/>wazero · DSP · artifacts]
    PG[(Postgres)]
    B[(Blob store)]
  end

  subgraph External
    DAV[(WebDAV upstream<br/>Nextcloud / 自建)]
    NEU[Neural instrument<br/>model service]
  end

  UI <-->|HTTPS / SSE / WS| D
  D <--> DAV
  D <--> PG
  D <--> B
  D -->|job spec| R
  R <--> B
  R <--> NEU
```

分层职责：

- **浏览器**：编辑、渲染、实时音频、脚本执行、离线缓存。无服务端也可打开本地工程。
- **`dawd`**：项目目录、WebDAV 反向代理、认证、分享、MCP 端点、渲染任务编排、静态站点。**不合成音频**。
- **`daw-render`**：只接任务规格与内容哈希，执行离线/云渲染，产出内容寻址产物。**不碰用户凭据**。

## 4. 仓库结构

```
DAWOL/
  Cargo.toml                 # workspace
  rust-toolchain.toml
  crates/
    daw-model/               # 工程文档、命令/撤销、tempo map、嵌套引用
    daw-storage/             # StorageProvider、WebDAV 客户端、OPFS 缓存、同步/合并
    daw-dsp/                 # SF2 解析→SampleBank、合成器、FX、混音、离线渲染
    daw-audio-host/          # WebAudio 桥、AudioWorklet、SAB、调度、PDC
    daw-ui/                  # 节点树、布局、输入、焦点、控件、无障碍树
    daw-render/              # PaintList、wgpu(WebGPU/WebGL2)、Canvas2D、批处理
    daw-text/                # cosmic-text + fontdue、字体回退、IME 组合
    daw-pianoroll/           # NoteIndex、LOD、编辑交互（UI 之上的领域控件）
    daw-script/              # JsEngine 抽象、表达式烘焙、脚本 manifest、权限
    daw-mcp/                 # 工具描述、schema 生成、浏览器/服务端传输适配
    daw-app/                 # 唯一 wasm-bindgen 入口、平台适配、装配
  web/
    index.html
    static/{worklets,fonts,js,vendor}/
  backend/
    go.work
    dawd/                    # module: cmd/dawd + internal/*
    render/                  # module: cmd/daw-render + internal/*
    shared/                  # module: protocol/blob/obs/config
  contracts/                 # project.v3.json, mcp/tools.v1.json, openapi, job spec
  tools/                     # build-quickjs.sh, build-wasm.sh, schema codegen
  docs/                      # PLAN.md + design/01..05
  tests/                     # e2e (Playwright), fixtures, null-test 工程
```

依赖方向：`daw-app → {ui, render, text, pianoroll, audio-host, script, storage, model}`；核心 crate 不依赖 `wasm-bindgen`；只有 `daw-app` 允许 `web-sys/js-sys`。Go 侧 `dawd → shared`、`render → shared`，禁止互相 import。

## 5. 子系统设计摘要

> 详细契约见 `docs/design/01-ui.md` … `05-backend.md`。以下只列不可协商的接口与不变量。

### 5.1 UI 抽象层

- **六个抽象**：`RenderBackend`（wgpu / Canvas2D）、`Panel`（自定义面板）、`InputRouter`、`FocusRing`、`TextSystem`、`TextureRegistry`。控件只依赖这些，不直接触 DOM/GPU。
- **保留结构、立即绘制**：节点只到“控件”粒度（track header、clip、按钮、对话框）；音符/网格/波形是图元，不进节点树。
- **钢琴卷帘**：`NoteIndex`（按 pitch 分桶 + 桶内按 start 排序 + 前缀 max-end）做视口查询；可见音符写入一条实例缓冲，一次 draw；>50k 或极小缩放启用 8×8 密度 LOD。
- **输入**：单一 `InputEvent` 队列，capture → target → bubble；`pointerup` 才提交 undo 事务；拖拽只更新 overlay。
- **文本/IME**：`cosmic-text` 塑形 + `fontdue` 栅格；caret 处 1×1 隐藏 input 承接 composition；WASM 无系统字体，字体包必须自带并子集化。
- **无障碍**：画布 `role=application`；可聚焦控件生成 1px DOM 镜像；提供“音符列表”对话框；不做逐音符 DOM。
- **设备丢失**：暂停 rAF → 重新探测 → 重建 GPU 资源 → 从保留树重放；工程状态不受影响。

### 5.2 存储层（WebDAV 优先）

- **目录**：`projects/<id>/project.json`、`sub/<name>/project.json`、`.dawol/{history,locks,bounces}`、全局 `assets/<h[0:2]>/<h[2:4]>/<h>.<ext>`、`trash/`。
- **写协议**：更新必须 `PUT + If-Match: "<etag>"`，新建 `If-None-Match: *`；缺条件头返回 428，不匹配 412。网关自算强 ETag（内容 sha256 前 16 字节），并发写按路径串行化。
- **离线**：编辑 → 500ms 内落 IndexedDB op log → 2s 空闲/15s 上限触发 PUT；重连比对 `rev/ETag`，必要时三方合并；冲突副本写入 `.dawol/conflicts/`，不静默丢弃。
- **嵌套**：`path` 相对当前文档；NFC + 规范路径去重；DFS 环检测（深度 ≤8、节点 ≤64）；父工程只失效并重渲染，绝不写子工程；`cacheKey = H(内容hash ‖ 递归依赖 ‖ engineVersion ‖ renderSettings)`。
- **资产**：sha256 内容寻址；写前探测，存在即只登记引用；大文件分片上传；GC 用可达性扫描，不做实时引用计数。
- **本地模式**：`dawd` 的 `local` 后端实现同一 DAV 接口，单二进制开箱即用；`upstream`/`s3` 为生产适配。

### 5.3 音频引擎

- **线程**：Main（UI）/ Engine Worker（解析、烘焙、峰值）/ AudioWorklet（DSP）/ Render Worker（离线）。音频线程零分配、零锁、零 panic、零 `await`。
- **时基**：唯一真相是引擎采样率下的 `i64` 帧号；tick 仅编辑坐标；tempo map 用整数有理数累加，避免长工程漂移；同帧 note-off 先于 note-on。
- **SoundFont**：`rustysynth` 解析（MIT），Worker 侧扁平化为 `SampleBank`；运行时自有合成器；全局 512 voice、单乐器 256，抢占 2ms 淡出；基础采样率统一，运行时 4 点 Hermite。
- **一致性铁律**：实时 = “不做墙钟等待的离线”；同 128 帧块、同图、同种子、同过采样开关、同 voice 上限、同 `reset()`；bounce 尾部多渲 `max(tail)`。
- **神经乐器**：`Instrument` 的另一实现，三种形态 `Streaming / Frozen / Hybrid`；延迟计入统一 PDC；缓存键 `H(modelId‖version‖params‖seed‖sr)`；回退阶梯：流 → 本地缓存 → SF2 → 静音 + 角标。
- **性能**：单 quantum DSP ≤1.2ms（48kHz/128 帧）；Worklet 模块 ≤400KB gzip。

### 5.4 脚本与 WebMCP

- **QuickJS 落地**：QuickJS-NG 编为独立 wasm（Emscripten standalone 主方案，wasm32-wasi 备选），由 `script-worker` 托管；`daw-script` 只通过消息协议调用，`rquickjs` 不链入主 wasm。
- **统一运行时**：一个 Worker、一个 QuickJS 实例、每项目一个 Context、每脚本一个 Realm；内存 128MB/项目；`onTick` ≤2ms；用 interrupt handler 中断死循环。
- **控制速率 + 烘焙**：表达式/自动化在 Worker 求值后写 `AutomationCache`；音频线程只做断点插值；离线渲染只读烘焙结果，**渲染服务不需要 QuickJS**。
- **安全**：默认无 DOM/网络/凭据；能力 `project:ro/rw`、`notes:rw`、`render:rw`、`net:<domain>` 等逐项授权；写操作走 `Command`（可撤销、带 `source: script:<id>`）；导入工程默认禁用脚本。
- **WebMCP 双栈**：浏览器 `navigator.modelContext`（特性探测）+ 服务端 `POST /v1/mcp`（JSON-RPC / Streamable HTTP）；离线时本地同名工具；`contracts/mcp/tools.v1.json` 为唯一 schema，ETag 不匹配即报 `E_CONTRACT`。
- **红线**：不提供任意文件读写、任意 URL fetch、shell 工具；渲染输入只接受内容哈希引用。

### 5.5 服务端

| 服务 | 职责 | 禁止 |
|---|---|---|
| `dawd` | WebDAV 网关、挂载/凭据、资产分片、分享、MCP、任务队列、静态站点、在场通知 | 任何 DSP/SF2 解析 |
| `daw-render` | 拉取引用 → wazero 执行同一 DSP wasm → 母带/分轨 → 产物登记 | 用户表、Authorization 解析、WebDAV 客户端 |

- **任务队列**：Postgres `SELECT … FOR UPDATE SKIP LOCKED`；`jobKey = H(principal ‖ canonicalJSON(spec))` 幂等；同键异体 409；30s 租约 + 5s 心跳；协作式取消；可重试错误分类 + 死信。
- **渲染**：默认 `wazero` 跑 wasm32-wasi 的 `dawcore.wasm`（与浏览器同一 git sha）；`-tags nativecore` 仅桌面；CI 做 wasm vs native null test，差值 < −120 dBFS。
- **部署**：单二进制 `dawd serve|migrate|gc`、`daw-render worker --concurrency N`；compose 含 Postgres、可选 Redis/MinIO/OTel；必须下发 `COOP: same-origin` + `COEP: require-corp`（SAB 前提）。

## 6. 关键数据契约

### 6.1 `project.json`（v3，摘要）

```json
{
  "format": "dawol.project", "version": 3, "minReader": 2,
  "id": "prj_01HX7K", "name": "专辑/01 开场", "rev": 42,
  "tempo": { "bpm": 128, "timeSig": [4, 4], "swing": 0, "ppq": 960 },
  "assets": [{ "sha256": "9f2c…", "kind": "sf2", "bytes": 4194304 }],
  "tracks": [{
    "id": "trk_drums", "type": "midi", "name": "Drums",
    "instrument": { "kind": "sf2", "asset": "9f2c…", "bank": 128, "program": 0 },
    "clips": [{
      "id": "clp_a1", "start": 0, "length": 7680, "loop": 2,
      "notes": [[36, 0, 240, 100], [38, 480, 240, 92]],
      "automation": [{ "param": "filter.cutoff", "curve": "step", "points": [[0, 0.4]] }]
    }]
  }],
  "subprojects": [{
    "id": "sub_drums", "path": "sub/drums/project.json",
    "offset": 0, "pinnedRev": null, "bounceAsset": "3ab1…"
  }]
}
```

不变量：`ppq=960` 固定；notes 为 `[pitch,tick,dur,vel]` 紧凑元组；未知字段原样保留；`reader < minReader` 必须拒绝打开；单文档 8MB 硬上限（v4 再考虑分片/op log 持久化）。

### 6.2 MCP 工具（v1）

`project.list/read/patch`、`dav.list/stat`、`render.submit/status/cancel`、`share.create/revoke`、`asset.putRef`。全部带 scope；`project.patch` 必须 `baseRev` + 幂等键；写工具默认二次确认。

### 6.3 渲染任务

```json
POST /v1/jobs
{ "project": { "manifest": "sha256:…", "assets": ["sha256:…"] },
  "range": { "startTick": 0, "endTick": 15360 },
  "audio": { "sr": 48000, "ch": 2, "format": "wav24", "dither": "tpdf" },
  "stems": ["track:trk_drums", "bus:master"],
  "engine": { "version": "git-sha", "blockSize": 128, "seed": 1 } }
```

## 7. 里程碑

| 里程碑 | 范围 | 退出标准 |
|---|---|---|
| **M0 基建与去风险** | workspace、CI、wasm 构建、`dawd` 骨架、QuickJS wasm 原型、wgpu 三角/文本、AudioWorklet 咔哒、WebDAV 冒烟 | 3 个原型全部跑通；CI 绿；决策文档中的「未核实」项有结论 |
| **M1 模型与存储** | `daw-model`、`daw-storage`、project v3、open/save/autosave、OPFS、本地/WebDAV provider、撤销 | 断网编辑→重连同步；412 冲突可复现并生成冲突副本 |
| **M2 UI 骨架** | 布局、输入、焦点、transport、track header、timeline、对话框、a11y 镜像 | 1280×720~4K 正常；纯键盘可完成打开/走带/保存 |
| **M3 钢琴卷帘** | NoteIndex、实例化、LOD、选择/拖动/缩放/力度/吸附/复制/撤销、MIDI 导入导出 | 10k/60fps、100k/30fps 基准达标；编辑事务可撤销 |
| **M4 音频与 SoundFont** | 调度、tempo map、SF2 导入/解析/合成、混音、FX、走带、PDC | 加载真实 SF2 连续播放 30min 无爆音/泄漏；bounce 与实时可听一致 |
| **M5 表达式/脚本/WebMCP** | QuickJS 运行时、表达式烘焙、脚本生命周期、权限、工具清单、服务端 MCP | 表达式改参数即时生效；脚本写入可撤销；MCP 客户端可列/调工具 |
| **M6 嵌套工程与离线渲染** | 子工程打开/引用/bounce、浏览器导出、`daw-render` + wazero、任务 API、产物回写 | 三层嵌套可编辑/渲染；null test 达标；取消/重试/幂等通过 |
| **M7 神经乐器与协作** | `Instrument` 云实现、流式/冻结/混合、回退；在场/变更通知、分享 | 断网回退 SF2；远端 Agent 可控走带但不可越权 |
| **M8 硬化与发布** | 跨浏览器、性能、无障碍、安全审计、文档、部署 | 目标浏览器矩阵通过；无 P0/P1；可一键 compose 启动 |

> 排期建议：M0 1 周；M1–M2 各 2 周；M3–M4 各 2–3 周；M5–M6 各 2–3 周；M7–M8 3–4 周。单人全职约 5–6 个月，双人可压缩到 3–4 个月（以 M0 原型结论为准）。

## 8. 测试与 CI

| 层 | 内容 |
|---|---|
| Rust 单测 | 模型命令/撤销、NoteIndex 区间查询、tempo 换算、路径规范化、SF2 zone 合并、包络/循环边界 |
| 属性测试 | 随机编辑序列后 undo/redo 回到原状态；随机 tempo map 下 tick↔frame 单调 |
| 金标测试 | 参考工程 WAV 哈希；wasm vs native null test < −120 dBFS |
| Go 单测 | 错误模型 golden、幂等状态机、路径越权 fuzz、WebDAV 假上游（弱 ETag/405/忽略 If-Match） |
| 契约测试 | project schema、OpenAPI 双向校验、MCP manifest ↔ handler ↔ TS 三方一致 |
| E2E | Playwright：打开→编辑→保存→重载→走带→导出；离线/重连；三浏览器 |
| 性能 | 钢琴卷帘 10k/100k、DSP quantum、首屏、内存；阈值进 CI |
| 安全 | 脚本逃逸用例、MCP scope 越权、路径穿越、zip 炸弹、SSRF |

CI 任务：`cargo fmt --check`、`clippy -D warnings`、`cargo test`、`wasm32` build、`go test ./...`、`go vet`、schema 校验、Playwright（nightly）、基准（nightly）。

## 9. 性能预算

| 项 | 预算 |
|---|---|
| 单 quantum DSP | ≤1.2ms @48kHz/128 |
| 钢琴卷帘 | 10k 音符 60fps；100k 30fps（LOD 可 60） |
| 首屏可交互 | ≤2.5s（本地缓存命中 ≤1s） |
| 主 wasm 体积 | ≤8MB gzip（不含 SF2） |
| QuickJS wasm | ≤1.2MB gzip |
| 内存 | 常规工程 ≤1.5GB；100k 音符 ≤2GB |
| 保存延迟 | 本地 op log ≤500ms；远端 PUT 2s 空闲/15s 上限 |

## 10. 风险登记

| 风险 | 影响 | 缓解 |
|---|---|---|
| WebDAV 实现差异（弱 ETag、忽略 If-Match、CORS） | 静默覆盖/无法保存 | 网关自证语义；强制条件写；假上游矩阵测试 |
| 跨源隔离（COOP/COEP）不可用 | 无 SAB，实时精度下降 | 功能等价降级；UI 标注；离线始终精确 |
| QuickJS wasm 构建链不可复现 | 脚本功能延期 | M0 原型；wasm32-wasi/Boa 备选；`JsEngine` 抽象 |
| SF2 许可与体积 | 无法随包分发/首屏过大 | 不内置音源；用户导入；按需流式加载 |
| wasm 与 native 浮点差异 | null test 不达标 | 统一跑 wasm（wazero）；容差实测后定 |
| 100k 音符性能 | 编辑卡顿 | NoteIndex + 实例化 + LOD；基准进 CI |
| 脚本供应链/Agent 越权 | 数据损坏/泄露 | 默认零能力、逐项授权、写确认、审计、导入默认禁用 |
| 神经乐器延迟/成本/合规 | 不可用或昂贵 | 回退 SF2；内容寻址缓存；逐轨显式上传 |
| 单写者模型多人退化 | 用户认为丢数据 | 可见只读/冲突提示；冲突副本；v2 再评估 CRDT |
| 范围膨胀 | 延期 | 严格按 M0–M8 退出标准；非目标不进 v1 |

## 11. 待确认（需产品/用户拍板）

1. **目标浏览器**：是否必须支持 Safari/iPad？是否接受 COOP/COEP（SAB）？
2. **SF3**：是否为一等需求（决定 `rustysynth` vs `oxisynth`/LGPL）？
3. **默认音源**：是否随包提供 SF2（许可风险），还是首次启动引导导入？
4. **嵌套语义**：确认“引用 + bounce”，还是需要共享轨道/实时联动？
5. **协作**：v1 是否只做单写者 + 在场提示（推荐），还是必须实时共编？
6. **多租户**：是否需要 org/workspace、OIDC、配额计费？
7. **渲染部署**：`daw-render` 是自建/桌面可选，还是必须云 GPU？神经模型供应商是否已定？
8. **WebMCP 范围**：浏览器 `navigator.modelContext` 是否进 v1 验收，还是仅服务端 MCP？
9. **脚本网络**：用户脚本是否允许经宿主代理访问网络（建议 v1 禁止）？
10. **许可证**：项目采用 MIT / Apache-2.0 / 双许可？字体与 SF2 需单独合规。

## 12. 下一步（M0 立即执行）

1. 安装并锁定工具链：`rustup target add wasm32-unknown-unknown`、`cargo install trunk wasm-bindgen-cli`、Go 1.27、Node 26。
2. 建 workspace 与空 crate（`daw-model`、`daw-app` 等），提交首个可编译骨架。
3. 三个去风险原型：
   - wgpu 在 WebGPU/WebGL2 下画矩形 + 文本；
   - AudioWorklet 播放点击声，验证 SAB 可用/降级；
   - QuickJS-NG → wasm 的 `eval` 最小链路。
4. `dawd` 起一个本地 WebDAV 后端 + 静态站点，浏览器完成一次 `PROPFIND/PUT If-Match` 往返。
5. 固化 `contracts/project.v3.json` 与 `contracts/mcp/tools.v1.json`，接 CI 校验。
6. 以上通过后进入 M1；任一项失败，先调整对应设计文档再继续。

---

设计依据：`docs/design/01-ui.md`、`02-storage.md`、`03-audio.md`、`04-scripting-mcp.md`、`05-backend.md`。实现前请先确认第 11 节。
