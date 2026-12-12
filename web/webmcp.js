// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 DAWOL contributors

// Minimal read-only WebMCP integration. The browser API is still an origin
// trial, so registration is opportunistic and must never block startup.

function defaultStatusText() {
  if (typeof document === "undefined") return "";
  return document.getElementById("dawol-status")?.textContent ?? "";
}

export const dawolTools = Object.freeze([
  {
    name: "dawol.status",
    description:
      "Read DAWOL's current transport status text (play/stop, save state, or an error message).",
    inputSchema: {
      type: "object",
      properties: {},
      additionalProperties: false,
    },
    async execute(_input, readStatus = defaultStatusText) {
      const text = String(readStatus() || "");
      return {
        content: [{ type: "text", text }],
        isError: false,
      };
    },
  },
]);

/**
 * Registers DAWOL's read-only tools with `navigator.modelContext`.
 * Returns a small status object instead of throwing so unsupported browsers
 * can run the editor normally.
 *
 * @param {Navigator} [target]
 * @param {() => string} [readStatus]
 * @returns {{registered: boolean, reason?: string}}
 */
export function registerDawolWebMcp(target = globalThis.navigator, readStatus = defaultStatusText) {
  const context = target?.modelContext;
  if (!context) {
    return { registered: false, reason: "navigator.modelContext unavailable" };
  }

  const tools = dawolTools.map((tool) => ({
    ...tool,
    execute: (input) => tool.execute(input, readStatus),
  }));

  try {
    if (typeof context.registerTool === "function") {
      for (const tool of tools) context.registerTool(tool);
      return { registered: true };
    }
    if (typeof context.provideContext === "function") {
      context.provideContext({ tools });
      return { registered: true };
    }
    return { registered: false, reason: "no registerTool/provideContext" };
  } catch (error) {
    return {
      registered: false,
      reason: error instanceof Error ? error.message : String(error),
    };
  }
}
