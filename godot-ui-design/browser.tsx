/**
 * The iframe half of the Godot Design plugin: loads the upstream `dsh-godot-ui-design` client
 * bundle unchanged and gives it the small DSH client runtime it expects -- a module loader, React,
 * a `connection.rpc.call`, a session scope with a conversation -- with every remote call mapped
 * onto CADRE's MessagePort bridge.
 *
 * The upstream client registers three DSH slots. Only `conversation.view` is mounted here: it is
 * the session-scoped editor, and a CADRE plugin tab is bound to exactly one session. The sidebar
 * button and the workspace-picking overlay are DSH shell furniture with no equivalent in this frame.
 */
import * as React from "react";
import * as ReactDOM from "react-dom";
import * as JsxRuntime from "react/jsx-runtime";
import { createRoot } from "react-dom/client";
import { CadreBridge, installDialogs } from "@cadre/plugin-frame-runtime";
import {
  GODOT_UI_DESIGN_HOST_SEND_AGENT,
  GODOT_UI_DESIGN_INLINE_PARAMS_BYTES,
  GODOT_UI_DESIGN_MAX_PAYLOAD_BYTES,
  type GodotUiDesignCallParams,
  type GodotUiDesignEnvelope,
} from "./contract.js";

export type {
  AssetCatalogV1,
  DesignPageSuggestionV1,
  ProjectLayoutSummaryV1,
  ProjectSummary,
  RpcResult,
  SceneSummary,
} from "dsh-godot-ui-design";

/** The upstream `RpcResult<unknown>`, restated so this file does not depend on the package's types at runtime. */
type RpcResult =
  | { ok: true; value: unknown }
  | { ok: false; error: { code: string; message: string; details?: Record<string, unknown> } };

type UpstreamClient = { apply(context: unknown): void };
type ViewSlot = {
  Component: React.ComponentType<Record<string, unknown>>;
  inject(sessionId: string): Record<string, unknown>;
};

const REGISTER_TIMEOUT_MS = 10_000;

/**
 * The upstream client (`dsh-godot-ui-design/client`) is a side-effect script: it calls
 * `window.__ModuleLoader__.load({ factory })` as it runs. It is shipped as a *second* inline module
 * script after this one (`vite.plugin.config.ts` appends it verbatim), so the loader has to exist
 * synchronously at import time -- not behind an `await`, and not through a dynamic `import()`,
 * which a single-file build would hoist to run before anything here did. The dialogs the patched
 * client awaits (`scripts/plugin-frame-upstream.mjs`) are installed in the same breath.
 */
(window as unknown as { __cadreDialogs: unknown }).__cadreDialogs = installDialogs();
const registered = new Promise<UpstreamClient>((resolve) => {
  (window as unknown as { __ModuleLoader__: unknown }).__ModuleLoader__ = {
    load({ factory }: { factory(require: (id: string) => unknown): UpstreamClient }) {
      const modules: Record<string, unknown> = { react: React, "react-dom": ReactDOM, "react/jsx-runtime": JsxRuntime };
      resolve(factory((id) => modules[id]));
    },
  };
});

function failure(code: string, message: string, pluginCode: string, extra: Record<string, unknown> = {}): RpcResult {
  return { ok: false, error: { code, message, details: { issues: [], pluginCode, ...extra } } };
}

/** The daemon's envelope, as the upstream client's `RpcResult`. `value` is that result untouched. */
function toRpcResult(envelope: unknown): RpcResult {
  const reply = envelope as Partial<GodotUiDesignEnvelope> | null;
  if (reply && reply.ok === true) {
    const value = reply.value as Partial<RpcResult> | null;
    if (value && typeof value.ok === "boolean") return value as RpcResult;
    return failure("internal", "The Godot Design service answered with something unexpected.", "INTERNAL_ERROR");
  }
  if (reply && reply.ok === false && reply.error && typeof reply.error.message === "string") {
    return failure("internal", reply.error.message, reply.error.code, reply.error.denial ? { denial: reply.error.denial } : {});
  }
  return failure("internal", "The Godot Design host answered with something unexpected.", "INTERNAL_ERROR");
}

/**
 * One upstream RPC over the bridge. A payload above the inline bound is staged as a blob first
 * (an export carries two rendered PNGs); the answer arrives as UTF-8 JSON bytes in a binary bridge
 * result (a rendered scene's data URL is far above the 64 KiB inline bound), or -- from an in-page
 * fixture -- as the envelope itself.
 *
 * `signal` settles the caller early; the call itself is not cancelled on the daemon, which serialises
 * service calls anyway. The upstream aborts thumbnail loads on every project switch, so this is what
 * keeps a stale switch from blocking the view.
 */
async function rpc(bridge: CadreBridge, endpoint: string, payload: Record<string, unknown>, signal?: AbortSignal): Promise<RpcResult> {
  const cancelled = () => failure("cancelled", "The request was cancelled.", "REQUEST_CANCELLED");
  if (signal?.aborted) return cancelled();
  try {
    const encoded = new TextEncoder().encode(JSON.stringify(payload));
    if (encoded.byteLength > GODOT_UI_DESIGN_MAX_PAYLOAD_BYTES) {
      return failure("bad-request", `This request is ${Math.ceil(encoded.byteLength / 1024 / 1024)} MiB; the host carries at most ${GODOT_UI_DESIGN_MAX_PAYLOAD_BYTES / 1024 / 1024} MiB per call.`, "REQUEST_TOO_LARGE");
    }
    const params: GodotUiDesignCallParams = encoded.byteLength > GODOT_UI_DESIGN_INLINE_PARAMS_BYTES
      ? { blobId: await bridge.stageBlob(encoded) }
      : { payload };
    // Staging took time; an abort that landed meanwhile would otherwise wait out the whole call.
    if (signal?.aborted) return cancelled();
    const answered = bridge.call(endpoint, params);
    const aborted = new Promise<RpcResult>((resolve) => {
      signal?.addEventListener("abort", () => resolve(cancelled()), { once: true });
    });
    const raced = await Promise.race([answered.then((result) => ({ result })), aborted]);
    if (!("result" in raced)) return raced;
    const bytes = (raced.result as { bytes?: unknown } | null)?.bytes;
    if (bytes instanceof ArrayBuffer) return toRpcResult(JSON.parse(new TextDecoder().decode(bytes)));
    return toRpcResult(raced.result);
  } catch (error) {
    return failure("internal", error instanceof Error ? error.message : String(error), "CADRE_BRIDGE");
  }
}

export async function mountGodotDesign(element: HTMLElement): Promise<() => void> {
  const bridge = new CadreBridge({ label: "Godot Design" });
  await bridge.connect();
  const client = await Promise.race([
    registered,
    new Promise<never>((_, reject) => setTimeout(() => reject(new Error("Godot Design bundle did not register.")), REGISTER_TIMEOUT_MS)),
  ]);

  let view: ViewSlot | undefined;
  const connection = {
    rpc: {
      call: (_channel: string, endpoint: string, payload: Record<string, unknown> = {}, signal?: AbortSignal) =>
        rpc(bridge, endpoint, payload, signal),
    },
  };
  // `queueAgentMessage` upstream is `input.setDraft(text)` then `input.submit("queue")`; here both
  // together are one `host.sendAgent`, typed into the session this tab belongs to. The upstream's
  // `submit` returns nothing, so a refusal (an observer, a closed session) has nowhere to surface
  // but the frame's console; it is reported there rather than dropped.
  const sendAgent = async (text: string): Promise<void> => {
    const answer = (await bridge.call(GODOT_UI_DESIGN_HOST_SEND_AGENT, { text })) as { sent?: unknown } | null;
    if (answer?.sent !== true) throw new Error("The host did not send the task to the session.");
  };
  const conversation = {
    input: {
      for: () => {
        let draft = "";
        return {
          setDraft: (text: string) => { draft = text; },
          submit: () => { sendAgent(draft).catch((error: unknown) => console.error("Godot Design: send to agent failed:", error)); },
        };
      },
    },
    send: (text: string) => sendAgent(text),
  };
  const context = {
    get: (name: string) => (name === "connection" ? connection : undefined),
    slots: {
      inject: (_name: string, register: () => unknown) => { register(); },
      register: (declaration: { name: string; inject?: ViewSlot["inject"] }, Component: ViewSlot["Component"]) => {
        if (declaration.name === "conversation.view" && declaration.inject) view = { Component, inject: declaration.inject };
        return {};
      },
    },
    sessions: {
      scope: () => ({ get: (name: string) => (name === "conversation" ? conversation : undefined) }),
      open: () => {},
    },
    workspaces: { connectWorkspace: async () => bridge.sessionId },
  };
  client.apply(context);
  if (!view) throw new Error("The Godot Design client registered no conversation view.");

  const props = view.inject(bridge.sessionId);
  const root = createRoot(element);
  root.render(React.createElement(view.Component, {
    ...props,
    sessionId: bridge.sessionId,
    // DSH injects the composer's state here; a CADRE tab has no composer of its own, and the only
    // thing the view does with it is refuse to overwrite a non-empty draft.
    useInput: (selector: (state: { draft: string; imageIds: string[] }) => unknown) => selector({ draft: "", imageIds: [] }),
  }));
  return () => {
    root.unmount();
    bridge.dispose();
  };
}
