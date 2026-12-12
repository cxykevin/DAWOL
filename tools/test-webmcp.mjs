import assert from "node:assert/strict";
import { dawolTools, registerDawolWebMcp } from "../web/webmcp.js";

assert.equal(dawolTools.length, 1);
assert.equal(dawolTools[0].name, "dawol.status");
assert.equal(dawolTools[0].inputSchema.additionalProperties, false);

let status = "播放中 · 4 音符";
const registered = [];
const target = {
  modelContext: {
    registerTool(tool) {
      registered.push(tool);
    },
  },
};
assert.deepEqual(registerDawolWebMcp(target, () => status), { registered: true });
assert.equal(registered.length, 1);
const result = await registered[0].execute({});
assert.equal(result.isError, false);
assert.deepEqual(result.content, [{ type: "text", text: "播放中 · 4 音符" }]);
status = "已停止";
assert.equal((await registered[0].execute({})).content[0].text, "已停止");

let provided;
const fallback = {
  modelContext: {
    provideContext(context) {
      provided = context;
    },
  },
};
assert.deepEqual(registerDawolWebMcp(fallback, () => "x"), { registered: true });
assert.equal(provided.tools.length, 1);
assert.equal((await provided.tools[0].execute({})).content[0].text, "x");

assert.equal(registerDawolWebMcp({}, () => "x").registered, false);
assert.equal(
  registerDawolWebMcp({
    modelContext: {
      registerTool() {
        throw new Error("origin trial denied");
      },
    },
  }).reason,
  "origin trial denied",
);

console.log("WebMCP tests passed");
