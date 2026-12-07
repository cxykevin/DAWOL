# 00 需求变更与架构增量（v2）

> 本文件覆盖 v1 计划中已被推翻的假设。后续文档与代码以本文件为准；冲突处先改本文件，再改实现。
> 日期：2026-12-07。

## 变更摘要

| # | 新要求 | 对 v1 的影响 |
|---|---|---|
| C1 | **不内置默认音源**；音源必须能从 WebDAV 拉取 | 删除“随包 SF2/首次启动默认音源”；新增 `Sf2Source` 远程/流式加载；缺音源显式报错 |
| C2 | **实时协作必须做**；可选实时中转服务器也用 Go | 推翻“单写者 + 三方合并、不做 CRDT”；新增 CRDT、presence、relay、协作 undo |
| C3 | **嵌套子工程实时联动**，在当前编辑器视为片段 | 推翻“仅引用 + bounce”；子工程是独立 CRDT 文档，父工程以 compound clip 实时展开 |
| C4 | **许可证 AGPL** | 新增 LICENSE；依赖许可审计；网络服务需提供对应源码 |
| C5 | **浏览器只做 baseline** | 以 Baseline 广泛可用特性为底线；WebGPU/SAB/WebMCP 均为增强项，不是硬依赖 |

## D12–D23：新决策

| # | 决策 | 说明 |
|---|---|---|
| D12 | 许可证 **AGPL-3.0-or-later** | 前端、`dawd`、`daw-render`、`daw-relay` 全部 AGPL；网络使用也触发源码提供义务 |
| D13 | 浏览器基线 = **Baseline 广泛可用** | 必备：WASM、WebGL2、AudioWorklet、IndexedDB/OPFS、WebSocket、Pointer Events、ResizeObserver；增强：WebGPU、SAB、WebMCP |
| D14 | **零默认音源** | 工程只存 `asset sha256 + bank/program`；首次使用引导从 WebDAV 选择/导入 SF2；缺失时轨道静音并显示 `E_MISSING_ASSET`，不静默假装成功 |
| D15 | 协作模型 = **CRDT 文档**，v1 主选 **Loro**（Rust/WASM），M0 做 PoC；备选 Yrs / Automerge | 每工程一个 CRDT 文档；子工程各自独立文档；`project.json` 是导出视图，不是协作真相 |
| D16 | 实时传输抽象 `CollabTransport` | 同源多标签 `BroadcastChannel`；远程 `WebSocket`（`daw-relay`）；未来 WebRTC DataChannel；relay 可选中转，不参与语义 |
| D17 | CRDT 更新分两类 | **持久更新**（结构、音符、自动化断点）进 CRDT；**瞬时流**（推子拖动、播放头、选中、光标）走 ephemeral，20–30Hz，不落盘 |
| D18 | WebDAV 仍是耐久真相 | 不可变 CRDT 更新段 `collab/updates/<hash>.crdt` + 周期快照 `collab/snapshot-<vv>.crdt` + 导出 `project.json`；打开时“快照 + 未覆盖更新段”合并；不再要求单写者锁 |
| D19 | 协作撤销 = **本地撤销栈** | 只撤销自己的操作；远端操作不进入本地 undo；撤销本身也是 CRDT 操作，可被合并 |
| D20 | 嵌套工程 = **live-link 的独立文档** | 父工程时间线显示为 compound clip；双击进入子工程上下文；编辑实时反映；播放/渲染时递归展开子工程事件 |
| D21 | 子工程时间映射 | 子工程拥有自己的 tempo map；父级放置有 `timeMode: "conform" \| "absolute"`，默认 `conform`（按 beat 对齐）；深度 ≤8，创建引用时即做环检测 |
| D22 | 权限按文档 | 父工程可见不代表子工程可写；无子工程读权限显示只读占位；relay/`dawd` 校验 room token + document scope；更新内容对 relay 不透明 |
| D23 | 云渲染拿**快照包**，不连 relay | 渲染任务带 `versionVector` / snapshot hash + 递归子工程快照；渲染服务不参与实时协作，保证确定性 |

## 对里程碑的影响

- **M0** 增加：Loro CRDT PoC（双端合并/离线重连）、`daw-relay` WebSocket 广播 PoC、AGPL/依赖许可清单、Baseline 能力矩阵。
- **M1** 改为：CRDT 文档模型 + 本地持久化 + `project.json` 导出；WebDAV 更新段/快照读写。
- **M3** 钢琴卷帘直接按协作编辑设计（远端光标、并发 note 操作、本地 undo）。
- **M4** 音频引擎支持从 WebDAV 流式拉 SF2；支持 live nested 事件展开。
- **M6** 从“嵌套 + 渲染”改为“实时协作 + live nested + 离线重连”；渲染顺延到 M7。
- **M7** 云渲染 + 神经乐器；**M8** 硬化/许可/部署。

## 仍需确认

1. 实时中转是“可选部署”还是“默认在线能力”？v2 按“默认可用、可自建、可关闭”设计。
2. 子工程默认 `conform` 是否符合你的 tempo 预期？
3. 协作是否要求跨设备端到端加密？v1 先做传输 TLS + 服务端 ACL。
4. AGPL 是否接受“服务端源码必须可获取”的运维要求？
