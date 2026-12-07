# 04 统一脚本运行时与 WebMCP

> 目标：属性表达式、自动化、用户脚本、面板逻辑、MCP 工具 handler 共用**一个 QuickJS 运行时**；音频线程永不执行 JS；离线渲染只读“烘焙结果”，保证确定性。
> 本文只定契约与取舍，不含实现。标「未核实」的结论需在 M0 做原型验证。

## 0. 决策摘要

| # | 决策 | 取舍理由 |
|---|---|---|
| D1 | QuickJS-NG 编成**独立 wasm 模块**，由专用 `script-worker` 托管；不把 `rquickjs` 链进主 wasm | 主 crate 不引入 C→wasm 工具链；引擎可独立升级/替换 |
| D2 | 一个 Worker 内一个 QuickJS 实例，**每项目一个 Context**，每脚本一个 Realm/Context | 统一运行时、隔离脚本；崩溃只影响脚本 Worker |
| D3 | JS 只在**控制速率**运行；表达式结果烘焙为断点/曲线；音频线程只做插值 | 解释器抖动不可进 2.67ms 实时预算 |
| D4 | 脚本写入一律通过**命令/事务**进入模型，可撤销、可审计 | 脚本不能绕过 undo 与权限 |
| D5 | 默认零能力：无 DOM、无网络、无存储凭据；能力逐项授权 | 用户脚本与 Agent 工具都是不可信输入 |
| D6 | WebMCP 双栈：浏览器 `navigator.modelContext` + 服务端 `POST /v1/mcp`，共享同一份工具 schema | 本地 Agent 与远端 Agent 行为一致 |
| D7 | 工具契约唯一真相是 `contracts/mcp/tools.v1.json`，CI 生成 Rust/TS/Go 类型 | 防三处漂移 |
| D8 | `JsEngine` / `ToolTransport` 抽象；Boa 仅作 native 测试与降级，不承诺等价 | 避免被单一引擎锁死 |

## 1. QuickJS 落地方式

| 方案 | 可行性 | 结论 |
|---|---|---|
| `rquickjs` 直接编 wasm32-unknown-unknown | 依赖 `cc` 编 C；需 emscripten/wasi 工具链，官方未承诺 wasm 支持（未核实） | 不作为主路径 |
| QuickJS-NG 编 wasm32-wasi，Worker 提供 WASI shim | wasi-libc 可编；需 `fd_write/clock/random/proc_exit` 等少量导入 | **备选**，体积更小、无 glue |
| QuickJS-NG 经 Emscripten `STANDALONE_WASM` 导出 C ABI | 成熟路径；需 pin emsdk；产物含少量 wasi 导入 | **主方案** |
| `boa_engine`（纯 Rust） | 可直接 wasm，性能与兼容性弱于 QuickJS | native 测试/应急降级 |

**主方案构建链**：

```
vendor/quickjs-ng/            # git submodule，pin tag + commit
tools/build-quickjs.sh        # emsdk pin；输出 web/static/js/quickjs.wasm + quickjs.mjs
```

- C ABI 只暴露：`qjs_new_context`、`qjs_eval`、`qjs_call`、`qjs_set_interrupt_cb`、`qjs_memory_used`、`qjs_free_context`、`qjs_gc`。
- Worker 侧 `JsHost` 负责模块实例化、上下文表、JSON/二进制桥、超时与重建；Rust `daw-script` 只发消息，不直接持有引擎指针。
- 引擎版本与 wasm sha256 写入 `buildinfo` 和工程 `engine` 元数据；升级触发脚本重编译缓存失效。
- 体积预算：`quickjs.wasm` ≤ 1.2MB gzip；Worker 启动 ≤ 150ms；Context 创建 ≤ 5ms。
- 不在 AudioWorklet 跑 JS：Worklet 无 `importScripts`、无动态 `WebAssembly.instantiate` 的稳定保证，且分配/GC 不可控；一次长 GC 就是爆音。

## 2. 运行时、隔离与配额

| 层 | 隔离单位 | 生命周期 | 失败处理 |
|---|---|---|---|
| Worker | 整个脚本子系统 | 页面会话 | 崩溃 → 重建 Worker → 重放未提交命令 |
| QuickJS 实例 | Worker 内单例 | 页面会话 | OOM → 终止实例，禁用脚本并提示 |
| Context | 每个项目 | 打开项目时创建 | 单 Context 异常 → 重建，脚本回到 `onLoad` |
| Realm | 每个用户脚本/面板 | 脚本启用期 | 异常计数超阈值 → 自动禁用该脚本 |

- **内存**：QuickJS `setMemoryLimit` 默认 128MB/项目；`qjs_memory_used` 每 500ms 采样，超 80% 警告。
- **CPU 预算**：`onTick` 每帧 ≤ 2ms、`onNote` 每事件 ≤ 0.2ms、单次工具调用 ≤ 5s；用 QuickJS interrupt handler 按指令计数中断。
- **超时**：Worker 侧 `performance.now()` 看门狗无法中断同步死循环，必须用 interrupt handler；中断后 Context 标记 `poisoned` 并重建。
- **确定性**：脚本内禁用 `Math.random`（注入 seeded PRNG）、`Date.now`（注入工程时间）、网络与计时器；同一输入必须同输出。

## 3. 实时性策略：控制速率 + 烘焙

```
编辑/参数变化 → JS 求值（Worker, ≤60Hz）→ 断点数组/缓存 → 音频线程线性插值
```

- 表达式**不逐样本**求值；按控制块（默认 128 帧，即 375Hz）最多求值一次已经过高；实际按“参数变化/曲线重算”触发，上限 60Hz。
- 烘焙结果写入 `AutomationCache { key, points, sampleRate, engineVersion }`；`key = sha256(source ‖ scopeSchemaVersion ‖ depsHash ‖ tempoMapHash)`。
- 音频线程只读烘焙后的 `ParamEvent` / 三缓冲快照（见 03 §5）；不持有 JS 值、不回调 JS。
- 离线渲染（浏览器/`daw-render`）只读工程中已烘焙的曲线；**渲染服务不需要 QuickJS**，避免“渲染时脚本行为不同”。
- 若表达式引用了实时输入（如另一个参数），依赖图由宿主静态收集；无法静态确定的引用被拒绝，而非运行期全量重算。
- 失败策略：保留最后一次有效值，UI 标错误角标；连续 3 次失败禁用该表达式，不静默归零。

## 4. 表达式系统

- 语法：属性值写成 `{"expr": "js:`Math.sin(tick / 960 * 2 * Math.PI)`"}`；UI 编辑器中显示为 `=js\`...\``。
- 作用域（只读）：`tick, beat, bar, bpm, ppq, value, track, clip, note, sr`。
- 返回值：有限 `number`（音频参数）或 `number[]`（曲线点）；`NaN/Infinity` 视为错误。
- 纯函数约束：包装器禁用 `Date/Math.random/fetch/import`；副作用 API 不在作用域内。
- 求值上下文版本化：`exprApiVersion` 随工程保存；升级只做加法，破坏性变更需迁移脚本。
- 缓存：按 `(source, exprApiVersion)` 编译为 QuickJS bytecode 缓存；Context 重建后复用 bytecode，不重复 parse。

## 5. 用户脚本

**存储**：`<project>/scripts/manifest.json` + `<project>/scripts/*.js`；脚本随工程走 WebDAV，天然版本化。

```json
{
  "apiVersion": 1,
  "scripts": [{
    "id": "humanize",
    "entry": "humanize.js",
    "sha256": "…",
    "enabled": true,
    "permissions": ["project:read", "notes:write", "ui:panel"],
    "events": ["onLoad", "onCommand"]
  }]
}
```

| 事件 | 时机 | 约束 |
|---|---|---|
| `onLoad(ctx)` | 脚本启用/工程打开 | 只读初始化；不得写模型 |
| `onSave(ctx)` | 保存前 | 返回 patch，由宿主校验后应用 |
| `onTick(ctx)` | 走带期间控制速率 | ≤2ms；不得分配大数组 |
| `onNote(ctx)` | 音符进入/离开 | 只读；可返回变换建议 |
| `onCommand(ctx, args)` | 用户/ Agent 调用 | 写操作走事务，可撤销 |
| `onRender(ctx, range)` | 导出前 | 只能改副本，不能改源工程 |

- 所有写 API 生成 `Command`，带 `source: "script:<id>"`，进入统一 undo 栈。
- 脚本首次运行、权限升级、来自网络的脚本必须显式确认；确认记录写入工程 `.dawol/trust.json`（按 sha256）。
- 脚本错误：`{code, message, path, stack, scriptId, line}`；UI 可定位到源码行；错误不上抛到音频线程。

## 6. JS API 草案

```js
// 只读查询（返回快照，非活引用）
const p = daw.project.get();
const tracks = daw.tracks.list();

// 批量写：TypedArray，避免逐音符 JSON 往返
daw.notes.addMany(trackId, clipId, new Float32Array([...])); // [pitch,tick,dur,vel,...]
daw.notes.remove(trackId, clipId, noteIds);
daw.automation.set(trackId, "volume", [[0, 1], [7680, 0.7]]);

// 传输与渲染
daw.transport.play(); daw.transport.locate(7680);
const job = await daw.render.submit({ range, stems: ["master"] });

// 工具注册（仅声明，执行仍受权限与确认约束）
daw.mcp.registerTool({ name: "humanize", schema, handler });
```

- 大数组用 `Float32Array`/`Int16Array` + transferable；禁止每音符一次 `postMessage`。
- 所有异步 API 返回 Promise，但**仅允许在控制路径**；`onTick` 内禁止 `await`。
- 错误对象统一 `DawError`；`code` 稳定，`message` 仅供人读。

## 7. WebMCP 双栈

| 层 | 暴露方式 | 适用 |
|---|---|---|
| 浏览器 | `navigator.modelContext.registerTool()`（特性探测；规范演进中，未核实终稿） | 页面内 Agent、浏览器扩展 |
| 服务端 | `POST /v1/mcp`，JSON-RPC 2.0 + Streamable HTTP/SSE | 远程 Agent、CLI、自动化 |
| 离线 | 本地 QuickJS 实现同名工具，schema 相同 | 断网/无服务端 |

- 启动时拉取 `GET /v1/mcp/manifest`（带 ETag），注册工具；ETag 不匹配则报 `E_CONTRACT` 并禁用远端工具，不做“尽力兼容”。
- 工具分 scope：`project:ro/rw`、`notes:rw`、`render:rw`、`dav:ro`、`share:rw`；MCP token 绑定 scope + mount 白名单。
- 写工具默认需要确认；会话可授予“本次允许”；Agent 连续调用触发限流与审计。
- 审计：`{ts, principal, tool, argsHash, result, projectRev}` 写入服务端审计日志；本地脚本写 `.dawol/audit.jsonl`（可选）。
- 长任务通过 MCP progress notification 回传帧级进度；取消用 `notifications/cancelled` 映射到 job cancel。
- 安全红线：不提供任意文件读写、任意 URL fetch、shell 执行类工具；渲染输入只接受内容哈希引用。

## 8. 性能预算与风险

| 项 | 预算 |
|---|---|
| 表达式烘焙（1k 参数） | ≤ 16ms，后台可增量 |
| `onTick` 全部脚本 | ≤ 2ms/帧 |
| 工具调用往返（本地） | ≤ 5ms + handler |
| QuickJS 堆 | ≤ 128MB/项目 |
| Worker 启动 | ≤ 150ms |

**风险**

1. QuickJS wasm 构建链（emsdk/wasi-sdk）可复现性与体积；需在 M0 出原型，失败则切 Boa/wasi 备选。
2. 浏览器 WebMCP API 仍在演进，`navigator.modelContext` 可能改名/改形（未核实）；必须特性探测 + 服务端 MCP 兜底。
3. 表达式静态依赖分析无法覆盖动态属性访问；策略是拒绝而非猜测，可能限制高级用户。
4. 脚本写模型与 undo/协作的交互复杂；v1 限制为“单次命令、可撤销、不可跨项目”。
5. 用户脚本 = 供应链风险；默认禁用网络与自动运行，导入工程时脚本默认不启用。

**待确认**

- 是否允许脚本访问网络（经宿主代理 + 域名白名单）？v1 建议不允许。
- 面板脚本是否需要完整绘制 API，还是只暴露声明式控件？
- WebMCP 的浏览器实现是否进入 v1 验收，还是仅服务端 MCP？
- 脚本签名/发布市场是否在路线内（决定 manifest 是否预留 `signature`）？
