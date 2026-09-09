/**
 * The Node half of the UI Studio plugin: one long-lived child the daemon drives over a
 * length-prefixed frame on stdin/stdout (`u32 BE json_len | u32 BE blob_len | json | blob`, the
 * same `cadre_plugin_ipc` frame Asset Studio's service speaks). It hosts the versioned upstream
 * package (`ui-studio`) the way DSH would -- by calling its `apply()` with a context --
 * and forwards each request to the RPC handler that `apply()` registers.
 *
 * The daemon has already authorised every request: it hands over the session's workspace and a
 * write bit, and this file trusts nothing the browser put in `params` about *where* to look. The
 * upstream handler resolves a project from either a `sessionId` or a `workspaceId`; both are
 * stripped from the browser's payload and replaced by a per-request id that resolves, through the
 * fake `workspaceRegistry` below, to the workspace the daemon named and nothing else.
 *
 * stdout is the protocol, so anything else goes to stderr.
 */
import { randomUUID } from "node:crypto";
import { apply } from "ui-studio";

const MAX_JSON = 8 * 1024 * 1024;
const MAX_BLOB = 24 * 1024 * 1024;

/** Every endpoint the upstream `apply()` dispatches. A copy of `contract.ts`'s list. */
export const ENDPOINTS = new Set([
  "status", "project.discover", "scene.list", "scene.open", "scene.preview",
  "layout.list", "layout.open", "layout.head", "layout.copy", "layout.copyLocal", "layout.save",
  "layout.rebaseScene", "layout.importScene", "layout.startCapture", "layout.captureStatus", "layout.cancelCapture", "asset.list", "asset.thumbnail",
  "design.suggest", "design.create", "design.createBlank", "design.open", "design.save",
  "design.preview", "design.lint", "design.export", "design.verify",
  "context.list", "context.save", "draft.save",
]);

/**
 * The endpoints that write into the project's `.ui-studio/`. The daemon authorises these
 * for a writing role only and says so in `can_write`; this is the service refusing to do what that
 * bit did not allow, whatever the browser asked. A copy of `contract.ts`'s set.
 */
export const WRITE_ENDPOINTS = new Set([
  "layout.copy", "layout.copyLocal", "layout.save", "layout.rebaseScene", "layout.importScene", "layout.startCapture", "layout.cancelCapture",
  "design.create", "design.createBlank", "design.save", "design.export", "context.save", "draft.save",
]);

/** The upstream `RpcResult` failure shape, with the plugin-level code where its client reads it. */
function rpcError(code, message, pluginCode) {
  return { ok: false, error: { code, message, details: { issues: [], pluginCode } } };
}

// ---------------------------------------------------------------------------------------------
// The fake DSH host context. `apply()` reads three things from it: `connection.rpc.handle` to
// register its one handler, `agents.get` to turn a session into a directory, and
// `workspaceRegistry.get` to turn a workspace id into one. Sessions do not exist here -- the daemon
// resolved the session already -- so `agents` knows none, and the registry knows exactly the
// workspaces of the requests in flight.
// ---------------------------------------------------------------------------------------------
const workspaces = new Map();
let handler;
const ctx = {
  connection: {
    rpc: {
      handle(_channel, next) {
        handler = next;
        return () => { if (handler === next) handler = undefined; };
      },
    },
  },
  agents: { get: () => undefined },
  workspaceRegistry: {
    get(id) {
      const path = workspaces.get(id);
      return path === undefined ? undefined : { path };
    },
  },
};

/** What the Plugin Store wrote (`<state_dir>/ui-studio.json`, strings), as the upstream `Config`. */
export function pluginConfig(raw) {
  const source = raw && typeof raw === "object" ? raw : {};
  const config = {};
  if (typeof source.godotPath === "string" && source.godotPath.trim()) config.godotPath = source.godotPath.trim();
  const timeout = Number(source.renderTimeoutMs);
  if (Number.isFinite(timeout) && timeout > 0) config.renderTimeoutMs = Math.round(timeout);
  return config;
}

let plugin;

/**
 * Apply the upstream plugin once per distinct config. The upstream discovers Godot and builds its
 * render service lazily and keeps both for the life of the instance, so a changed `godotPath` has
 * to mean a fresh instance: the old one is disposed (which stops its Godot worker and removes its
 * temporary mirror) before the new one is applied.
 */
async function ensureApplied(config) {
  const key = JSON.stringify(config);
  if (plugin && plugin.key === key) return;
  if (plugin) {
    const previous = plugin;
    plugin = undefined;
    await previous.dispose();
  }
  const dispose = apply(ctx, config);
  plugin = { key, dispose: typeof dispose === "function" ? dispose : async () => {} };
}

function record(value) {
  return value && typeof value === "object" && !Array.isArray(value) ? value : {};
}

async function dispatch(request) {
  const { op, workspace, can_write: canWrite } = request;
  const body = record(request.body);
  if (!ENDPOINTS.has(op)) return rpcError("bad-request", `Unknown UI Studio endpoint: ${op}`, "ENDPOINT_NOT_FOUND");
  if (typeof workspace !== "string" || !workspace) return rpcError("bad-request", "The daemon named no workspace for this call.", "PROJECT_SCOPE_REQUIRED");
  if (WRITE_ENDPOINTS.has(op) && canWrite !== true) {
    return rpcError("bad-request", "Your role on this machine is read-only, and this action writes into the project.", "FORBIDDEN");
  }
  if ((op === "layout.startCapture" || op === "layout.cancelCapture") && body.canCapture !== true) {
    return rpcError("bad-request", "Only the machine owner can run or cancel game scripts for runtime capture.", "CAPTURE_OWNER_ONLY");
  }
  await ensureApplied(pluginConfig(body.config));
  if (!handler) return rpcError("internal", "The UI Studio plugin registered no RPC handler.", "INTERNAL_ERROR");
  // The browser's own scope fields are dropped, not merged: a payload naming another session or
  // workspace must not pick the directory this call reads.
  const { sessionId: _session, workspaceId: _workspace, ...payload } = record(body.params);
  const id = `cadre-${randomUUID()}`;
  workspaces.set(id, workspace);
  try {
    const result = await handler(op, { ...payload, workspaceId: id }, new AbortController().signal);
    return op === "status" && result.ok ? { ...result, value: { ...result.value, canCapture: body.canCapture === true } } : result;
  } finally {
    workspaces.delete(id);
  }
}

function writeFrame(head, blob = Buffer.alloc(0)) {
  const json = Buffer.from(JSON.stringify(head));
  if (json.length > MAX_JSON || blob.length > MAX_BLOB) throw new Error("service reply exceeds IPC bounds");
  const header = Buffer.allocUnsafe(8);
  header.writeUInt32BE(json.length, 0);
  header.writeUInt32BE(blob.length, 4);
  process.stdout.write(Buffer.concat([header, json, blob]));
}

async function handleFrame(request) {
  try {
    const value = await dispatch(request);
    writeFrame({ id: request.id, ok: { value } });
  } catch (error) {
    // A failure the upstream handler did not turn into an `RpcResult` itself -- its own `errorResult`
    // catches everything inside the handler, so this is the service's own plumbing failing.
    process.stderr.write(`ui-studio: ${error?.stack ?? error}\n`);
    writeFrame({
      id: request.id,
      err: { code: "INTERNAL_ERROR", message: error instanceof Error ? error.message : String(error), recoverable: false },
    });
  }
}

let input = Buffer.alloc(0);
process.stdin.on("data", (chunk) => {
  input = Buffer.concat([input, chunk]);
  while (input.length >= 8) {
    const jsonLength = input.readUInt32BE(0);
    const blobLength = input.readUInt32BE(4);
    if (jsonLength > MAX_JSON || blobLength > MAX_BLOB) process.exit(2);
    const frameLength = 8 + jsonLength + blobLength;
    if (input.length < frameLength) return;
    const request = JSON.parse(input.subarray(8, 8 + jsonLength).toString("utf8"));
    input = input.subarray(frameLength);
    void handleFrame(request);
  }
});
// The daemon closing our stdin is the shutdown signal. `process.exit` runs the upstream's own exit
// hook, which terminates its Godot worker and removes the temporary mirror synchronously.
process.stdin.on("end", () => process.exit(0));
