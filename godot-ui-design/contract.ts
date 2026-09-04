/**
 * The Godot Design plugin's contract with the CADRE client -- the part the daemon's router
 * (`crates/cadred/src/godot_ui_design.rs`), the host-side bridge
 * (`packages/client/src/plugins/godotUiDesignBridge.ts`) and the frame (`browser.tsx`) all agree on.
 *
 * Not in `@cadre/protocol` on purpose: `plugin.call`'s `params` and `result` are opaque there, and a
 * plugin's own vocabulary is the plugin's, not the wire's. What is pinned here is what the *host*
 * has to check: the endpoint allowlist, which endpoints mutate the project, and the shape of the
 * envelope a call's params ride in.
 *
 * # Endpoints, not methods
 *
 * The upstream package (`dsh-godot-ui-design`) speaks DSH's RPC dialect: one channel
 * (`/godot-ui-design`) and an `endpoint` string per operation. CADRE's `plugin.call` has a `method`
 * per call, so the endpoint *is* the method -- the daemon's allowlist is this list, verbatim.
 */

export const GODOT_UI_DESIGN_PLUGIN_ID = "godot-ui-design";
export const GODOT_UI_DESIGN_EDITOR_CONTRIBUTION = "godot-ui-design.editor";
export const GODOT_UI_DESIGN_SERVICE_CONTRIBUTION = "godot-ui-design.service";

/** Every endpoint the upstream host handles, from its `apply()`'s `rpc.handle` dispatch. */
export const GODOT_UI_DESIGN_METHODS = [
  "status",
  "project.discover",
  "scene.list",
  "scene.open",
  "scene.preview",
  "layout.list",
  "layout.open",
  "layout.head",
  "layout.copy",
  "layout.copyLocal",
  "layout.save",
  "layout.rebaseScene",
  "layout.importScene",
  "asset.list",
  "asset.thumbnail",
  "design.suggest",
  "design.create",
  "design.createBlank",
  "design.open",
  "design.save",
  "design.preview",
  "design.lint",
  "design.export",
  "design.verify",
  "context.list",
  "context.save",
  "draft.save",
] as const;
export type GodotUiDesignMethod = (typeof GODOT_UI_DESIGN_METHODS)[number];

/**
 * The endpoints that write into the project's `.dsh-godot-design/` directory: a layout record, a
 * draft, an exported contract, a context preference. Everything else reads the project, renders it
 * in a temporary sanitised mirror, or lists what is already there.
 *
 * Copied by hand in the daemon (`WRITE_METHODS` in `godot_ui_design.rs`, which is the enforcement)
 * and in the service (`service.mjs`, which refuses a write the daemon's role check did not allow).
 * This copy gates the host-side bridge so an observer's click is refused with a clear message
 * before a round trip.
 */
export const GODOT_UI_DESIGN_WRITE_METHODS: ReadonlySet<GodotUiDesignMethod> = new Set<GodotUiDesignMethod>([
  "layout.copy",
  "layout.copyLocal",
  "layout.save",
  "layout.rebaseScene",
  "layout.importScene",
  "design.create",
  "design.createBlank",
  "design.save",
  "design.export",
  "context.save",
  "draft.save",
]);

/** `host.sendAgent`: type the generated task into the session this tab belongs to. */
export const GODOT_UI_DESIGN_HOST_SEND_AGENT = "host.sendAgent";

/**
 * A call's params over the bridge. Small payloads travel inline; one above
 * {@link GODOT_UI_DESIGN_INLINE_PARAMS_BYTES} is staged as a blob first (the bridge caps an inline
 * message at 64 KiB, and an export carries two rendered PNGs as data URLs) and named by id.
 */
export type GodotUiDesignCallParams = { payload: Record<string, unknown> } | { blobId: string };

/** Above this many UTF-8 bytes of JSON, `browser.tsx` stages the payload as a blob. */
export const GODOT_UI_DESIGN_INLINE_PARAMS_BYTES = 48 * 1024;

/**
 * The most JSON one call or one answer may carry, either way: `cadre_plugin_ipc`'s `MAX_JSON_BYTES`,
 * the frame between the daemon and the service. The bridge itself would carry 32 MiB, but a payload
 * the daemon cannot frame is refused here, before it is staged, with a message that says why --
 * rather than after a round trip as the daemon's generic `REQUEST_TOO_LARGE`.
 */
export const GODOT_UI_DESIGN_MAX_PAYLOAD_BYTES = 8 * 1024 * 1024;

/**
 * The daemon's answer to every call, as the frame receives it (the host forwards it verbatim, as
 * UTF-8 JSON in a binary bridge result so a rendered scene's data URL is not held to the 64 KiB
 * inline bound). `value` is the upstream `RpcResult` untouched; `error` is the daemon's own refusal.
 */
export type GodotUiDesignEnvelope =
  | { ok: true; value: unknown }
  | { ok: false; error: { code: string; message: string; recoverable?: boolean; denial?: string } };
