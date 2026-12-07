# 08 许可证与浏览器 Baseline 基线

> 范围：DAWOL 的 AGPL-3.0-or-later 合规、依赖许可审计、用户音源许可、浏览器 Baseline 与无默认音源的产品流程。本文只定发布与验收口径，不含实现。
> 依据：`00-delta-v2.md` 的 C4/C5、D12–D14；与旧文档冲突处以 00 为准。核对日期 2026-12-07；依赖版本以 `Cargo.lock`、`go.sum`、SBOM 为准。

## 0. 决策摘要

| # | 决策 | 验收 |
|---|---|---|
| L1 | 前端 wasm、`dawd`、`daw-render`、`daw-relay` 全部 **AGPL-3.0-or-later** | 每个源文件带 SPDX 头；发布包含完整对应源码 |
| L2 | 网络交互即触发源码提供，不以“是否分发二进制”为条件 | 未登录用户也能从同一网络下载同版本源码 |
| L3 | 不内置默认音源；SF2/SF3 由用户从 WebDAV 或本地导入 | 首次打开空工程；缺失音源显式报错，不静默 |
| L4 | 浏览器只承诺 **Baseline 2024/2025**；WebGPU、SAB、WebMCP 为增强 | 硬能力缺失进诊断页；增强缺失有降级路径 |
| L5 | 浏览器 bundle 不引入 LGPL 静态链接风险 | `cargo-deny`/`go-licenses` 对 LGPL 直接失败 |
| L6 | 用户内容、SF2、采样、神经模型输出不因 AGPL 被重新许可 | 导入时展示许可元数据；不默认再分发 |

## 1. AGPL 义务与 DAWOL 的对应源码

AGPL-3.0 第 13 条：用户通过网络与修改版交互时，运营者必须向其提供**对应源码**。DAWOL 的“网络交互”包括浏览器加载 wasm、调用 `dawd` API、连接 `daw-relay`、提交 `daw-render` 任务；不要求用户先付费或先拥有二进制。

| 交付物 | 对应源码范围 | 触发点 | 发布位置 |
|---|---|---|---|
| 前端 wasm | `crates/*`、`Cargo.lock`、`wasm-bindgen` 胶水、`web/`、字体子集脚本、`tools/build-quickjs.sh` | 浏览器下载 `.wasm`/`.js` | 版本源码包 + 公开 git tag |
| `dawd` | `backend/dawd`、`backend/shared`、`go.work`、`go.sum`、迁移、`contracts/`、`go:embed` 静态站点 | HTTP/WebDAV/MCP 请求 | 同上；镜像内附 `SOURCE` |
| `daw-render` | `backend/render`、`backend/shared`、`dawcore.wasm` 构建脚本、wazero 配置 | 任务提交/轮询 | 同上 |
| `daw-relay` | relay 源码、协议定义、部署清单、依赖锁文件 | WebSocket 连接 | 同上 |
| Docker 镜像 | `Dockerfile`、compose、基础镜像 digest、构建参数、SBOM | `docker pull` 或部署 | 镜像 label + `/source` + 源码 tarball |
| 文档/契约 | `contracts/openapi`、`contracts/mcp`、`project.v3.json`、构建说明 | 随源码 | 源码包内 |

- **修改版**：运营者若修改 DAWOL 后对外提供服务，必须提供**修改版**源码，不能只链接上游。前端混淆、wasm 压缩、镜像分层都不免除义务。
- **安装信息（Anti-Tivoization）**：仅当把 DAWOL 作为 AGPL 定义的 **User Product** 分发（桌面安装包、一体机、锁定 kiosk、硬件）时触发；须提供安装/替换修改版的说明，不得用签名锁、只读固件或远程证明阻止用户安装。纯 SaaS 不触发该条，但若同时分发固件/系统镜像则触发。
- **NOTICE/版权头**：所有源文件使用 `SPDX-License-Identifier: AGPL-3.0-or-later` 与 `SPDX-FileCopyrightText`；保留上游版权与许可文本；`NOTICE` 汇总第三方组件，不得删除或合并掉必需声明。
- **Docker 供源**：镜像 label 写 `org.opencontainers.image.source` 与 `org.opencontainers.image.licenses=AGPL-3.0-or-later`；镜像内 `/usr/share/dawol/{LICENSE,NOTICE,SOURCE}`；`SOURCE` 指向同版本、免登录、可校验的源码包，并包含子模块、lockfile、emsdk/Rust/Go 版本与构建命令。禁止“发邮件索取”作为唯一方式。
- **源码保留**：对外提供服务的每个版本至少保留 3 年（政策，高于法定最低要求）；旧版本源码不得因下架而删除。

## 2. 依赖许可审计表

| 组件 | 用途 | 许可 | 与 AGPL 兼容性 | 义务/风险与处置 |
|---|---|---|---|---|
| Loro | CRDT 文档（v1 主选） | MIT | 兼容 | 保留版权/许可；M0 审计 transitive 依赖 |
| Yrs | CRDT 备选 | MIT | 兼容 | 仅 PoC；不进入发布 bundle 除非选用 |
| Automerge | CRDT 备选 | MIT | 兼容 | 同上；注意 wasm 体积 |
| wgpu | GPU 渲染 | MIT/Apache-2.0 | 兼容 | 保留 Apache `NOTICE` 与专利条款 |
| cosmic-text | 文本塑形 | MIT | 兼容 | 字体数据另计，见“字体” |
| fontdue | 字形栅格 | MIT/Apache-2.0 | 兼容 | 保留声明 |
| rustysynth | SF2 解析 | MIT | 兼容 | **选用**；wasm32/sf3 支持未核实（03） |
| oxisynth | SF2/SF3 备选 | LGPL-2.1 | **高风险，默认不兼容** | 不进入浏览器 bundle；见下方 LGPL 说明 |
| QuickJS-NG | 脚本运行时 | MIT | 兼容 | 作为独立 wasm 模块；保留版权；emsdk 许可随构建链 |
| symphonia | 音频解码 | MPL-2.0 | 兼容（Larger Work） | 修改的 MPL 文件仍为 MPL；保留文件头与源码 |
| rubato | 重采样 | MIT/Apache-2.0 | 兼容 | 保留声明 |
| ringbuf | 实时参数队列 | MIT/Apache-2.0 | 兼容 | 保留声明 |
| Go 库 | `go-webdav`/`minio-go`/`wazero`/`pgx`/`migrate`/`gobreaker`/`x/time` | MIT/Apache-2.0/BSD-3-Clause | 兼容 | Apache 保留 NOTICE；BSD 保留免责声明；以 `go.sum` 为准 |
| 字体 | UI 拉丁、CJK、等宽 | OFL-1.1 | 兼容 | 附 `OFL.txt` 与版权；保留字体名（RFN）；子集化需复核 |
| SF2/SF3 音源 | 用户音色 | 逐文件许可 | 不因 AGPL 改变 | 不内置；导入展示许可；禁止默认再分发 |
| 神经模型 | 云端/本地音色 | 供应商 ToS | 不因 AGPL 改变 | allowlist；记录模型/输出政策；默认不训练 |
| 基础镜像 | Docker 运行时 | 随发行版 | 需逐项审计 | 生成 SBOM；固定 digest；不把镜像许可误当 AGPL |

**宽松许可**（MIT/Apache-2.0/BSD-3-Clause）可与 AGPL 结合，但必须保留版权、许可文本与免责声明；Apache-2.0 还需保留 `NOTICE` 并遵守专利终止条款。**MPL-2.0** 是文件级 copyleft，可作为 Larger Work 与 AGPL 结合，但修改过的 MPL 文件必须继续以 MPL 提供。**AGPL** 只覆盖 DAWOL 自身代码，不覆盖用户工程、音源或模型输出。

**LGPL 静态 wasm 风险**：Rust→wasm 没有动态链接器，单个 `.wasm` 通常被视为静态链接；LGPL-2.1 第 6 条要求用户能修改并重新链接。即使 oxisynth 标为 “-or-later”，在浏览器单模块中仍难以满足 relink 义务。规避顺序：① 用 MIT 的 rustysynth；② 若必须 SF3，改用宽松许可的解析实现或独立进程/服务隔离并做法律复核；③ 取得商业许可；④ 最后才考虑随包提供可重链接目标文件。**v1 不把 oxisynth 放进浏览器产物**，SF3 作为未支持/实验特性处理。

## 3. 用户内容与音源许可

| 对象 | AGPL 是否覆盖 | 处理 |
|---|---|---|
| 工程、MIDI、自动化、音频 | 否 | 用户保留全部权利；不因上传/协作被 relicense |
| SF2/SF3、采样包 | 否 | 逐资产记录 `spdx/url/attribution/commercialUse/shareAlike` |
| 神经模型权重 | 否 | 供应商 ToS 优先；allowlist；不随 DAWOL 源码分发 |
| 模型输出/PCM | 否 | 按 ToS 与工程元数据记录归属；默认不用于训练 |
| 字体 | 否（字体自身许可） | OFL 文本随包；不声称 AGPL 覆盖字体 |

- 导入时必须展示许可元数据：来源、许可标识、署名要求、是否允许商用/再分发；未知时显示“Unknown — 请自行确认权利”，不得默认“可商用”。
- **不内置默认音源**，也不从 CDN 自动下载；用户通过 WebDAV 挂载或本地文件选择。`dawd` 只做用户作用域内的流式读取/缓存，不跨租户做公共音源去重。
- 分享链接、relay、渲染产物不改变音源许可；若资产禁止再分发，只读分享页需提示，且不把 SF2 字节经 relay 转发。
- 协作方无该资产时显示静音占位与“请求资产”，资产仍走 WebDAV ACL，不经 `daw-relay` 传二进制。

## 4. 浏览器 Baseline 矩阵

Baseline 是滚动目标：以发布时的 `browserslist`/Baseline 快照为准，不追“最新”。DAWOL 的最低版本假设为 Chrome/Edge 109+、Firefox 115 ESR+、Safari 16.4+；若快照更高，以快照为准。**Baseline 2024 硬底线**：WASM、WebGL2、AudioWorklet、IndexedDB、OPFS、WebSocket、Pointer Events、ResizeObserver、Web Locks、Web Crypto、Web Workers、BroadcastChannel、`structuredClone`。**Baseline 2025 增补**不把 WebGPU/SAB/WebMCP 升为硬依赖（00 C5）。

| 能力 | 级别 | 检测 | 缺失时 |
|---|---|---|---|
| WebAssembly MVP | 硬 | `typeof WebAssembly` | 诊断页，不加载应用 |
| WebGL2 | 硬 | `getContext("webgl2")` + 1×1 读回 | Canvas2D 兜底（≤10k 音符）；再失败诊断页 |
| AudioWorklet | 硬 | `AudioContext.prototype.audioWorklet` | 只读已缓存 bounce 或诊断页；不假装可实时编辑 |
| IndexedDB | 硬 | `indexedDB.open` 烟雾测试 | 内存模式 + 明确“不持久”警告 |
| OPFS | 硬（可降级） | `navigator.storage.getDirectory` | 退 IndexedDB；worker 同步句柄仅增强 |
| WebSocket | 硬（协作） | `new WebSocket` | 单机 BroadcastChannel；远程协作禁用并提示 |
| Pointer Events | 硬 | `window.PointerEvent` | mouse/touch 兼容层 |
| ResizeObserver | 硬 | `typeof ResizeObserver` | 轮询 resize；记录降级 |
| Web Locks | 软 | `navigator.locks` | BroadcastChannel 选主；迁移/GC 加锁降级 |
| Web Crypto | 硬 | `crypto.subtle.digest` | 诊断页（无哈希无法校验资产） |
| Web Workers | 硬 | `new Worker` | 诊断页；解析/重采样不可在主线程做 |
| BroadcastChannel | 硬 | `new BroadcastChannel` | 仅单标签；多标签警告 |
| Canvas2D | 兜底 | `getContext("2d")` | 诊断页 |
| WebGPU | 增强 | `navigator.gpu?.requestAdapter` | WebGL2；不阻塞启动 |
| SharedArrayBuffer | 增强 | `crossOriginIsolated && typeof SharedArrayBuffer` | postMessage；延迟 +3–6ms，标注“实时近似” |
| WebMCP | 增强 | `navigator.modelContext` | 服务端 MCP / 本地 QuickJS 工具 |
| Wasm SIMD | 增强 | `WebAssembly.validate` 特性样本 | 标量 DSP；性能降级 |
| File System Access | 增强 | `showOpenFilePicker` | `<input type=file>` |
| OffscreenCanvas | 增强 | `new OffscreenCanvas` | 主线程渲染 |
| WebRTC | 增强 | `RTCPeerConnection` | 仅 WebSocket relay |

**诊断页**：静态 HTML，不依赖 wasm；展示浏览器/OS、安全上下文、缺失能力、`crossOriginIsolated`、GPU adapter、AudioWorklet、存储配额、WebDAV 可达性；可复制 JSON 诊断包。错误码固定为 `E_BASELINE_WASM`、`E_BASELINE_WEBGL2`、`E_BASELINE_AUDIOWORKLET`、`E_BASELINE_STORAGE`、`E_BASELINE_CRYPTO`。禁止黑屏或只打 console。

## 5. 无默认音源的产品流程

1. **首次打开**：创建空工程，不预置带音源的轨道，不弹“下载音源”。空状态只给“Link SoundFont”“打开工程”“导入”。
2. **Link SoundFont**：选择 WebDAV 挂载或本地文件；`PROPFIND Depth:1` 过滤 `.sf2/.sf3`；展示大小、hash、许可元数据；确认后按 `Range` 流式读取，校验 sha256，写入 OPFS 缓存，工程只存 `asset sha256 + bank/program`。
3. **成功**：轨道可发声；资产检查器显示来源、许可、hash、缓存位置；离线时命中原 hash 缓存。
4. **失败/缺失**：显示 `E_MISSING_ASSET` 横幅；轨道**静音但可编辑**（音符、自动化、撤销、保存、协作都可用）；播放为静音；渲染/导出返回 422 并列出缺失资产，不静默输出静音文件。
5. **修复动作**：`Relink`（重新选 WebDAV 路径）、`Replace`（换同 hash/新资产）、`Remove`（清引用）；401 提示重新认证，404 提示重新定位，hash 不匹配进隔离区，sf3 未支持提示 `E_UNSUPPORTED_SF3`。
6. **协作**：无权限的协作者看到只读占位与“请求资产”；不自动把 SF2 经 relay 推送；资产权限与文档权限分开校验。

| 状态 | UI | 音频 | 编辑/保存 | 渲染 |
|---|---|---|---|---|
| 无资产 | 空状态 + Link 按钮 | 静音 | 可编辑 | 阻止并列出缺失 |
| 加载中 | 进度/取消 | 静音 | 可编辑 | 等待或阻止 |
| 就绪 | 正常 | 正常 | 可编辑 | 允许 |
| 缺失 | `E_MISSING_ASSET` 角标 | 静音 | 可编辑 | 422 + 清单 |
| 未授权 | 重新认证 | 静音 | 可编辑 | 422 `E_ASSET_AUTH` |
| hash 不符 | 隔离提示 | 静音 | 可编辑 | 422 `E_ASSET_HASH` |
| sf3 未支持 | 说明 + 转换建议 | 静音 | 可编辑 | 422 `E_UNSUPPORTED_SF3` |

## 6. 发布清单

| 项 | 要求 | 验收 |
|---|---|---|
| `LICENSE` | AGPL-3.0-or-later 完整文本 | 根目录、镜像内、源码包内一致 |
| `SOURCE` | 同版本源码 URL、git tag/commit、子模块、lockfile、构建命令 | 免登录可下载；校验和匹配 |
| `NOTICE` | 第三方组件、字体 OFL、MPL/Apache/BSD 声明 | 由 SBOM 生成；无遗漏 |
| 构建脚本 | Rust/Go/emsdk/QuickJS-NG 版本固定；`SOURCE_DATE_EPOCH`、`--remap-path-prefix`、`-trimpath` | 两次构建 wasm/二进制 hash 一致；差异有说明 |
| 可复现构建 | 固定工具链与基础镜像 digest；vendor/缓存策略 | CI 产物与发布产物比对 |
| 源码下载 | 版本 tarball + 校验和 + 镜像；至少保留 3 年 | 链接可用性巡检 |
| AGPL 声明位置 | About、页脚“Source”、`/v1/version` 的 `license/sourceUrl`、README、镜像 label、分享页 | 每处指向同版本源码 |
| Docker | `/usr/share/dawol/{LICENSE,NOTICE,SOURCE}`；SBOM；签名可选 | `docker inspect` 与文件检查通过 |
| CI 审计 | `cargo-deny`、`go-licenses`、REUSE/ScanCode、SBOM diff | LGPL/不兼容许可直接失败 |
| 发布产物 | 源码包、镜像、SBOM、校验和、构建 attestation | 发布评审签字 |

## 7. 风险与待确认

| # | 风险/待确认 | 影响 | 处置/截止 |
|---|---|---|---|
| R1 | Loro 及 transitive 依赖许可未逐项核 | 可能引入 copyleft | M0 出 SBOM 与 allowlist |
| R2 | rustysynth 的 wasm32/sf3 支持未核实 | 音源路径不可用 | M0 原型；失败则限制 sf2 或换实现 |
| R3 | oxisynth LGPL-2.1 静态 wasm | 合规成本高 | 不进入 bundle；sf3 需求另评估 |
| R4 | SF2 常带“禁止商用/禁止再分发” | 用户导出/分享侵权 | 导入展示许可；不内置；分享页提示 |
| R5 | 字体子集化触及 OFL 保留字体名（RFN） | 需改名/复核 | 法务确认后再子集化 |
| R6 | WebMCP/`navigator.modelContext` 规范演进 | API 改名 | 特性探测；服务端 MCP 兜底 |
| R7 | Baseline 快照随发布漂移 | 支持矩阵失真 | 发布时锁 `browserslist` 并跑 UA 矩阵 |
| R8 | relay/托管服务的 AGPL 运维义务 | 运营者需持续供源 | 部署文档写死 `/source` 与保留期 |
| R9 | 可复现 wasm 构建（emsdk/路径/浮点） | 无法逐位复现 | 固定工具链；记录不可复现段 |
| R10 | 神经模型输出归属与 C2PA | 商用/署名争议 | 记录 ToS；C2PA 待确认 |
| R11 | 基础镜像 CVE 与许可 | 供应链风险 | 固定 digest + 定期重建 + SBOM |
| R12 | 是否接受 AGPL-4 未来升级 | “or later”范围 | 产品/法务明确政策 |
