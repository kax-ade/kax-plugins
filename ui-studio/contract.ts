/**
 * The UI Studio plugin's contract with the CADRE client -- the part the manifest's service
 * declaration (`manifest.json`, enforced by the daemon's generic Node router,
 * `crates/cadred/src/plugins/node_service.rs`), the host-side bridge
 * (`packages/client/src/plugins/uiStudioBridge.ts`) and the frame (`browser.tsx`) all agree on.
 *
 * Not in `@cadre/protocol` on purpose: `plugin.call`'s `params` and `result` are opaque there, and a
 * plugin's own vocabulary is the plugin's, not the wire's. What is pinned here is what the *host*
 * has to check: the endpoint allowlist, which endpoints mutate the project, and the shape of the
 * envelope a call's params ride in.
 *
 * # Endpoints, not methods
 *
 * The upstream package (`ui-studio`) speaks DSH's RPC dialect: one channel
 * (`/ui-studio`) and an `endpoint` string per operation. CADRE's `plugin.call` has a `method`
 * per call, so the endpoint *is* the method -- the daemon's allowlist is this list, verbatim, as
 * the `methods[].name` entries of `manifest.json`'s service contribution.
 */

export const UI_STUDIO_PLUGIN_ID = "cadre.ui-studio";
export const UI_STUDIO_EDITOR_CONTRIBUTION = "cadre.ui-studio.editor";
export const UI_STUDIO_SERVICE_CONTRIBUTION = "cadre.ui-studio.service";

/** Every endpoint the upstream host handles, from its `apply()`'s `rpc.handle` dispatch. */
export const UI_STUDIO_METHODS = [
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
  "layout.startCapture",
  "layout.captureStatus",
  "layout.cancelCapture",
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
export type UiStudioMethod = (typeof UI_STUDIO_METHODS)[number];

/**
 * The endpoints that write into the project's `.ui-studio/` directory: a layout record, a
 * draft, an exported contract, a context preference. Everything else reads the project, renders it
 * in a temporary sanitised mirror, or lists what is already there.
 *
 * The enforcement is the manifest: each of these is `"access": "write"` in `manifest.json`'s
 * service `methods`, and the daemon's generic Node router refuses a write for a read-only role
 * before the service sees it. `service.mjs` refuses again on its own `can_write` bit. This copy
 * gates the host-side bridge so an observer's click is refused with a clear message before a round
 * trip; `packages/client/src/plugins/uiStudioBridge.test.ts` holds it equal to the manifest.
 */
export const UI_STUDIO_WRITE_METHODS: ReadonlySet<UiStudioMethod> = new Set<UiStudioMethod>([
  "layout.copy",
  "layout.copyLocal",
  "layout.save",
  "layout.rebaseScene",
  "layout.importScene",
  "layout.startCapture",
  "layout.cancelCapture",
  "design.create",
  "design.createBlank",
  "design.save",
  "design.export",
  "context.save",
  "draft.save",
]);

/** `host.sendAgent`: type the generated task into the session this tab belongs to. */
export const UI_STUDIO_HOST_SEND_AGENT = "host.sendAgent";

/**
 * A call's params over the bridge. Small payloads travel inline; one above
 * {@link UI_STUDIO_INLINE_PARAMS_BYTES} is staged as a blob first (the bridge caps an inline
 * message at 64 KiB, and an export carries two rendered PNGs as data URLs) and named by id.
 */
export type UiStudioCallParams = { payload: Record<string, unknown> } | { blobId: string };

/** Above this many UTF-8 bytes of JSON, `browser.tsx` stages the payload as a blob. */
export const UI_STUDIO_INLINE_PARAMS_BYTES = 48 * 1024;

/**
 * The most JSON one call or one answer may carry, either way: `cadre_plugin_ipc`'s `MAX_JSON_BYTES`,
 * the frame between the daemon and the service. The bridge itself would carry 32 MiB, but a payload
 * the daemon cannot frame is refused here, before it is staged, with a message that says why --
 * rather than after a round trip as the daemon's generic `REQUEST_TOO_LARGE`.
 */
export const UI_STUDIO_MAX_PAYLOAD_BYTES = 8 * 1024 * 1024;

/**
 * The daemon's answer to every call, as the frame receives it (the host forwards it verbatim, as
 * UTF-8 JSON in a binary bridge result so a rendered scene's data URL is not held to the 64 KiB
 * inline bound). `value` is the upstream `RpcResult` untouched; `error` is the daemon's own refusal.
 */
export type UiStudioEnvelope =
  | { ok: true; value: unknown }
  | { ok: false; error: { code: string; message: string; recoverable?: boolean; denial?: string } };
