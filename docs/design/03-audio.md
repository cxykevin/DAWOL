# 03 音频引擎（Rust→WASM，含神经乐器预留）

> 目标：浏览器内实时可弹、离线可渲、云端可扩；实时与离线共用**同一份 Rust DSP 核**。本文只定契约与取舍，不含实现。
> 核实口径：crates.io API 元数据（截至 2026-12-07）；标「未核实」者无官方声明或本次网络失败。

## 0. 决策摘要

| # | 决策 | 取舍理由 |
|---|---|---|
| D1 | 主线程 / Worker（控制与预解析）/ AudioWorklet（DSP）三隔离 | UI 卡顿不得进音频线程；解析与重采样放 Worker |
| D2 | 内部固定块 128 帧，实时与离线一致 | 块大小会改变滤波系数更新率与自动化量化，必须钉死 |
| D3 | SAB 优先，postMessage 降级；两者功能等价、精度不同 | 跨源隔离不是所有部署能开，不能把 SAB 当硬依赖 |
| D4 | SF2 解析用 rustysynth，运行时用自有扁平合成器 | 拿 MIT 解析实现，同时保证音频线程零分配、零 SF2 语义 |
| D5 | 单一 DSP crate 同时编 wasm32 与 native，Go 只做编排 | bounce 一致性靠「同一份代码」，不靠两套实现对齐 |
| D6 | 神经乐器是 `Instrument` 的一个实现，SF2 永远是兜底 | 云端不可用不能阻断走带 |
| D7 | 云渲染 = 异步任务 + SSE 进度 + 内容寻址产物 | 长任务不能挂 HTTP 连接；产物复用 02 的资产/缓存键 |
| D8 | 音频线程只用 SPSC 队列 + seqlock + 原子传输态 | 无锁、无分配、无 panic 路径 |

## 1. 线程模型与降级

| 上下文 | 职责 | 禁止 |
|---|---|---|
| 主线程 | Canvas UI、输入、WebDAV 直连/RPC | 触碰音频状态、解析 SF2、分配大缓冲 |
| Worker（`engine`） | 工程图编译、SF2 解析为 `SampleBank`、采样预重采样、自动化烘焙、波形峰值 | 实时渲染 |
| AudioWorklet | `process()`：调度、合成、FX、总线、限制器；只经 SAB/消息读写 | 分配、加锁、`await`、日志、DOM |
| Worker（`render`） | 浏览器内离线 bounce（可多个并行，各持独立引擎实例） | 与实时实例共享可变状态 |

- **SAB 可行性**：需要 cross-origin isolation（`COOP: same-origin` + `COEP: require-corp`），否则 `SharedArrayBuffer` 不可用。这是部署约束，必须写进运维文档（会连带影响第三方图片/脚本加载）。
- **降级矩阵**：

| 能力 | 有 SAB | 无 SAB | 再降级 |
|---|---|---|---|
| 参数自动化 | 逐样本精确（事件带 frame 偏移） | 块边界量化（≤2.67ms 抖动） | 同上 |
| 走带定位 | 原子 i64 播放头，双向读 | 消息单向下发 + 本地外推 | 同上 |
| 电平表/示波 | 环形缓冲，30–60Hz 读 | 每 N 块 postMessage 摘要 | 15Hz |
| 结构变更（加轨道/FX） | 双缓冲图，安全点切换 | 同左（消息触发） | 停止后重建 |
| 无 AudioWorklet（极老环境） | — | — | `ScriptProcessorNode` 只读回放模式，或直接播放已缓存 bounce |

- 无 SAB 时延迟增加约 1–2 个 quantum（3–6ms），可接受；但**离线渲染永远精确**，UI 必须标注「实时近似」。
- Worklet 模块必须同源、可缓存、体积小；启动时 `addModule` 一次，之后只重建图不重载模块。
- Processor 由 JS 侧 `registerProcessor` 注册，Rust 只导出 `process`/`prepare`；web-sys 有 `AudioWorkletNode` 绑定（已核实存在），Processor 类绑定未核实，故不依赖。

## 2. 采样级调度、传输、tempo map、循环与预卷

- **时基**：唯一真相是「引擎采样率下的帧号（i64）」。tick 只是编辑坐标，播放前由 tempo map 折算为帧。
- **tempo map**：`Vec<TempoSeg{tick, bpm}>`，段起点缓存帧锚点；段内 `frames = Δtick * sr * 60 / (ppq * bpm)` 用整数有理数累加，避免长工程浮点漂移。v1 只支持阶跃 tempo；渐变 tempo 字段预留但不参与积分（UI 明示）。
- **事件排序**：每块取出 `frame_offset < 128` 的事件，按 `(offset, 优先级)` 排序；同帧 **note-off 先于 note-on**，同帧同类型按入队序，保证重触发不吞音。
- **分块切分**：块内跨 loop 边界时按帧精确切分再跳转，绝不在块尾「凑整」。
- **循环**：`loopStart/loopEnd` 折算为帧；回绕时对跨越边界的 voice 发 note-off 并在 loop 起点重触发，释放尾巴按设置允许继续（默许）。loop 长度 < 1ms 直接判非法。
- **预卷**：默认 2 小节，静音渲染但跑满 FX 以预热混响/压缩；可选节拍器 count-in。预卷不移动对外播放头。
- **延迟补偿**：`总延迟 = baseLatency + outputLatency + 图内 PDC + 乐器声明延迟`；录音对齐与神经乐器都读同一套补偿值。

## 3. SoundFont（sf2/sf3）解析与合成

| crate | 版本/时间 | 许可 | 结论 |
|---|---|---|---|
| rustysynth | 1.3.8 / 2026-10-20，19 版，纯 Rust | MIT | **选它做解析**；无 feature flags，sf3 与 wasm32 兼容性未核实 |
| oxisynth | 0.1.0 / 2025-05-25 | LGPL-2.1 | 有 `sf3`（依赖 lewton）；LGPL 在 WASM 静态链接下合规成本高，仅备选 |
| symphonia | 0.6.1 / 2026-08-13 | MPL-2.0 | 用于导入音频解码，不进 Worklet |
| rubato | 5.1.0 / 2026-11-12 | MIT/Apache-2.0 | Worker 侧高质量重采样（sinc/FFT） |
| ringbuf | 0.6.0 / 2026-10-30，no_std + portable-atomic | MIT/Apache-2.0 | 实时参数队列 |
| dasp | 0.11.0 / 2020-05 | MIT/Apache-2.0 | 停更 6 年，**不用** |

- **流水线**：Worker 用 rustysynth 读取 RIFF/preset/instrument/sample 头 → 自行扁平化 → 每个 sample 用 rubato 重采样到引擎采样率 → 打包 `SampleBank`（PCM arena + 扁平 zone 表 + 每 preset 128×128 查找网格）→ `postMessage` 移交（转移 ArrayBuffer，不拷贝）。
- **preset/zone 解析**：基于 rustysynth 的解析结果，按 SF2 规范自行叠加 generators（preset zone → instrument 全局 zone → instrument 局部 zone，局部覆盖全局）；只保留 `Layer{keyLo,keyHi,velLo,velHi,sample,rootKey,tune,loop,pan,atten,env,filter,exclusive}`，丢弃 modulator 与运行时不可达字段。
- **loop**：`sampleModes` 0/1/3 分别映射 无循环 / 连续循环 / 松开后循环；循环点为 sample 内帧偏移；插值跨环点必须回绕取点，禁止读越界。
- **复音与抢占**：全局 512 voice、单乐器 256；抢占评分 = `状态(释放中优先) → 最旧 → 最轻`；同 `exclusiveClass` 先互斥；抢占做 2ms 淡出，避免爆音。**离线同策略同上限**，否则 bounce 与试听不一致。
- **重采样**：基础采样率已统一，运行时只做音高比例插值（4 点 Hermite）；pitch bend/微调改变比例。高质量 sinc 只在 bounce 可选开启，实时恒为 Hermite。
- **包络**：6 段（delay/attack/hold/decay/sustain/release），timecents→秒用 `2^(tc/1200)`；note-on 时算好每段增量，逐样本定点推进；release 用查表指数，禁止每样本 `exp`。
- **滤波**：`initialFilterFc` 由 cents 换算 Hz，`initialFilterQ` 用 cB；TDF2 biquad，**每 32 样本更新一次系数**、逐样本跑状态；系数未变则跳过重算。
- **v1 明确不做**：SF2 内置 chorus/reverb、完整 modulator 矩阵（仅 CC1/7/10/11/64/121）、24-bit sample 的极值钳位差异（统一 f32 并记录）。

## 4. 效果链、总线与限制器

- 固定拓扑：`乐器 → 轨道增益/声像 → 轨道插入（串行，≤8）→ 分组总线 → 主总线 → 限制器 → 输出`。不支持任意反馈路由（v1），避免图排序与延迟补偿爆炸。
- 每个节点声明 `latency_frames()`；图编译时求最长路径做 PDC，旁路节点也必须延时对齐。
- 内置 FX：3 段 EQ、压缩、延迟、Freeverb 式混响、限制器。**无 VST/AU**；第三方 DSP 以 wasm 插件为未来方向（见待确认）。
- 限制器：5ms lookahead、瞬时启动、100ms 释放、ceiling −0.3 dBFS；bounce 可选 4× 过采样真峰值检测，实时只用采样峰值。状态必须可 `reset()`。
- **一致性铁律**：离线就是「不做墙钟等待的实时」——同 128 帧块、同图、同种子、同过采样开关、同 voice 上限；bounce 前 `reset()` 全部节点，尾部多渲 `max(tail)`（≤10s，关闭循环）。

## 5. 实时参数自动化与无锁传递

| 数据 | 机制 | 说明 |
|---|---|---|
| 连续参数（推子、cutoff） | SPSC `ParamEvent{frame, id, value, curve}` | 音频线程消费；块内线性插值到样本 |
| 批量状态（整条自动化曲线） | 三缓冲 + seqlock，块首取最新完整快照 | 只换指针，不释放旧缓冲（由 Worker 回收） |
| 走带（播放/停止/定位） | `AtomicU32` 状态 + `AtomicI64` 目标帧 | 音频线程单向发布实际播放头 |
| 电平/示波 | SAB 环形缓冲，覆写式 | 掉帧只影响显示 |
| 结构变更（增删轨道） | 命令队列 + 安全点换图 + 10ms 交叉淡化 | 绝不在块中间改图 |

- 所有平滑：一阶低通 5–20ms，禁止直接赋值造成 zipper；自动化曲线在 Worker 侧烘焙为断点，音频线程只求值。
- 音频线程内 `panic = abort` 不可接受 → DSP 核 `#![deny(clippy::unwrap_used)]`，越界索引用掩码/钳位。

## 6. 离线渲染策略：浏览器 → 本地 Go → 云端

| 层级 | 触发 | 引擎 | 优势 | 限制 |
|---|---|---|---|---|
| L0 浏览器 | 短 bounce（≤5min）、导出选中 | 同一 wasm 核，Worker 内快于实时 | 零上传、隐私最好 | 内存/时长受限，标签页后台会降频 |
| L1 本地 `daw-render` | 长工程、批量、需要确定性 | 同一 Rust 核编 native（cgo） | 快 5–20×，可无人值守 | 需安装/升级，平台二进制分发 |
| L2 云端 | 协作、无本地算力、神经乐器 | 容器内 `daw-render` | 弹性、可 GPU | 上传、成本、合规 |

- **一致性保证**：`engineVersion = git sha`；`cacheKey` 复用 02 的公式并加入 `sampleRate/blockSize/dither/oversample/voiceLimit/seed`；产物清单写入 WAV 的 `bext`/自定义 chunk，便于追溯。
- **验收**：CI 对参考工程做 wasm vs native 的 null test，要求差值 < −120 dBFS；不能达标就降级为「同一二进制」策略（云端跑 wasm，wazero），而不是掩盖差异。
- 浏览器后台标签会降频但不影响正确性（离线按帧推进，不看墙钟）；内存不足时按轨道分段渲染再拼接，接缝处多渲 1 个块并对齐。

## 7. 神经乐器抽象

- 三形态：`Streaming`（边生成边播）、`Frozen`（预渲染/冻结为 PCM 资产）、`Hybrid`（按小节预取 + 实时流）。
- **调度**：流式乐器的 note 必须提前 `latency_frames` 发出；提前量 ≥ p99 网络延迟（默认 1 小节）。实时监控键位**不走云**，直接用本地 SF2；云音频到达后按 20ms 交叉淡化「升级」音色（可关）。
- **延迟补偿**：`Instrument::latency_frames()` 进入统一 PDC；无法负延迟补偿的场景（现场键入）自动退回 SF2 并置 `degraded` 标记。
- **缓存**：`key = sha256(modelId‖version‖params‖seed‖sr)`，分块存 OPFS（`neural/<key>/<chunk>.wav`），内容寻址、可跨工程复用；Frozen 产物同时登记为工程资产。
- **失败回退阶梯**：流 → 本地缓存 → 同 program 的 SF2 → 静音 + UI 角标（绝不静默假装成功）。
- **版权/隐私**：模型许可做 allowlist；输出归属按供应商 ToS 记录在工程元数据；上传用户音频需逐轨显式勾选，默认不保留、不训练；可选区域固定与来源标记（C2PA 类）标为待确认。

## 8. 云渲染任务协议

```json
POST /v1/jobs
{ "project": {"manifest": "sha256:…", "assets": ["sha256:…"]},
  "range": {"startTick": 0, "endTick": 15360},
  "audio": {"sr": 48000, "ch": 2, "format": "wav24", "dither": "tpdf"},
  "stems": ["track:trk_drums", "bus:master"],
  "engine": {"version": "git-sha", "blockSize": 128, "seed": 1},
  "priority": "normal" }
→ 202 {"jobId": "job_01HX…", "events": "/v1/jobs/job_01HX…/events"}
```

| 端点 | 语义 |
|---|---|
| `POST /v1/jobs` | 幂等键 `Idempotency-Key`；相同输入 hash 直接返回既有 job |
| `GET /v1/jobs/{id}` | 状态快照：`queued/fetching/rendering/mastering/uploading/done/failed/cancelled` |
| `GET /v1/jobs/{id}/events` | SSE：`{stage, framesDone, framesTotal, etaSec, warn[]}`，断线可 `Last-Event-ID` 续 |
| `DELETE /v1/jobs/{id}` | 幂等取消；已分配资源释放，半成品删除，返回 `202` |
| `GET /v1/jobs/{id}/artifacts` | 清单：`{name, sha256, bytes, sr, duration, lufs}`；下载走网关或预签名 URL |

- 输入只传**引用**（项目文档 hash + 资产 hash），不内联工程；服务端按 hash 拉取，缺失即失败并列出缺失项。
- 分轨与整轨必须同一次渲染产生（同种子/同状态），禁止「整轨另跑一遍」导致相位不一致。
- 进度以帧为单位而非百分比，便于 ETA 与断点；失败必须带 `stage` 与可重试标记。
- 产物由客户端校验 sha256 + 时长 + 采样率后才写入 WebDAV `bounces/<cacheKey>.wav`。

## 9. Rust trait 草案

```rust
/// 实时安全：实现不得分配、加锁、阻塞或 panic。
pub trait Instrument: Send {
    fn prepare(&mut self, sr: u32, max_block: usize);
    fn note_on(&mut self, ev: NoteOn);          // ev 带 frame_offset 与 tuning
    fn note_off(&mut self, ev: NoteOff);
    fn render_add(&mut self, out: &mut [ [f32; 2] ]); // 累加到总线，不覆盖
    fn latency_frames(&self) -> u32 { 0 }
    fn reset(&mut self);
}

pub trait Processor: Send {                    // 插入效果/总线节点
    fn prepare(&mut self, sr: u32, max_block: usize);
    fn process(&mut self, buf: &mut [[f32; 2]]);
    fn latency(&self) -> u32 { 0 }
    fn reset(&mut self);
}

/// 跨线程参数通道：push 可在任意线程，try_pop 仅在音频线程。
pub trait ParamSink: Send + Sync {
    fn push(&self, ev: ParamEvent) -> Result<(), Full>; // 满则丢最旧，绝不阻塞
}

/// 神经后端：非实时，运行在 Worker。
pub trait NeuralBackend: Send {
    fn request(&mut self, req: RenderRequest) -> RequestId;
    fn poll(&mut self) -> Option<Chunk>;        // 带 note_id/frame 范围
    fn cancel(&mut self, id: RequestId);
}
```

## 10. 性能预算、风险与待确认

| 项 | 预算（48kHz / 128 帧 = 2.67ms） |
|---|---|
| 单 quantum DSP 总耗时 | ≤ 1.2ms（45%），留 55% 抗抖动 |
| 64 个 SF2 voice | ≈ 0.5ms（单 voice 约 7–8µs，wasm 实测前为估算） |
| 8 轨 × 4 插入 FX | ≈ 0.3ms |
| 混响 + 总线 + 限制器 | ≈ 0.2ms |
| Worklet 模块体积 / 启动 | ≤ 400KB gzip / ≤ 50ms |
| 内存 | 解码 PCM ≤ 资产大小；wasm32 堆目标 < 1.5GB |

**风险**
1. 跨源隔离（COEP）会破坏第三方嵌入，可能被迫全局降级到无 SAB 模式。
2. Safari 的 AudioWorklet/SAB 行为差异需实机验证（未核实）。
3. rustysynth 的 wasm32 编译与 sf3 支持无官方声明（未核实）；若必须 sf3，LGPL 与体积都要重新评估。
4. wasm 与 native 的浮点/FMA 差异可能让 −120 dBFS 目标达不到，需要实测后定容差。
5. 声库许可（SF2 常带「禁止商用」）与神经模型许可叠加，导出合规需产品介入。
6. 云渲染的上传成本可能高于算力成本，需按工程大小限流。

**待确认**
- 是否需要第三方 wasm DSP 插件 ABI（决定 FX 图是否要预留动态端口）？
- sf3 是否为一等需求（决定 rustysynth vs oxisynth/LGPL）？
- 节拍器/预卷是否也算「可 bounce 内容」？
- 神经乐器输出是否需要强制来源水印（C2PA）？
- 云端是否需要 GPU 池与按秒计费（影响 job 优先级与配额模型）？
