/**
 * The iframe half of the Asset Studio plugin: loads the upstream `dsh-game-asset-studio` client
 * bundle unchanged and gives it the small runtime it expects — a module loader, React, a snapshot
 * store, slots — with every remote call mapped onto CADRE's MessagePort bridge.
 */
import * as React from "react";
import * as ReactDOM from "react-dom";
import * as JsxRuntime from "react/jsx-runtime";
import { createRoot, type Root } from "react-dom/client";
import { CadreBridge, installDialogs } from "@cadre/plugin-frame-runtime";

export type {
  AnimationSpec,
  AssetCanvasDocument,
  AssetStudioProject,
  AssetStudioProjectSummary,
  AssetVersion,
} from "dsh-game-asset-studio/core";

/**
 * Stage the image over the bridge in 256 KiB chunks, then ask the host to import it.
 */
async function upload(bridge: CadreBridge, projectId: string, fileName: string, dataBase64: string): Promise<unknown> {
  const binary = Uint8Array.from(atob(dataBase64), (char) => char.charCodeAt(0));
  const blobId = await bridge.stageBlob(binary);
  return bridge.call("upload", { projectId, fileName, blobId });
}

type SnapshotStore<T> = {
  getSnapshot(): T; subscribe(listener: () => void): () => void; set(next: T): void;
  update(mutator: (draft: T) => void): void;
};

function createSnapshotStore<T>(initial: T): SnapshotStore<T> {
  let value = initial;
  const listeners = new Set<() => void>();
  const publish = () => { for (const listener of listeners) listener(); };
  return {
    getSnapshot: () => value,
    subscribe: (listener) => { listeners.add(listener); return () => listeners.delete(listener); },
    set: (next) => { value = next; publish(); },
    update: (mutator) => { const next = structuredClone(value); mutator(next); value = next; publish(); },
  };
}

type LoaderModule = { apply(context: unknown): Promise<() => Promise<void>> };
type DownloadToken = { token: string; filename: string; mime: string; byteLength: number; expiresAt: string };
type Materialized = { ok: true; value: { token: string; url: string; expiresAt: string; filename: string } } | { ok: false; error: unknown };

/**
 * The `remote.assetStudio` the upstream client calls. Plain forwards, except that download tokens
 * become `blob:` URLs created in *this* document (the host's would be refused at an opaque origin),
 * and a version's preview URL is cached until its token changes.
 */
function remoteFacade(bridge: CadreBridge) {
  const urls = new Set<string>();
  const previews = new Map<string, { token: string; url: string }>();
  const materialize = async (result: any): Promise<Materialized> => {
    if (!result?.ok) return result;
    const token = result.value as DownloadToken;
    const preview: any = await bridge.call("host.preview", { token });
    if (preview?.error) return { ok: false, error: preview.error };
    const url = URL.createObjectURL(new Blob([preview.bytes], { type: preview.mime ?? token.mime }));
    urls.add(url);
    return { ok: true, value: { token: token.token, url, expiresAt: token.expiresAt, filename: token.filename } };
  };
  const previewUrl = async (versionId: string, token: DownloadToken): Promise<string | undefined> => {
    const cached = previews.get(versionId);
    if (cached?.token === token.token) return cached.url;
    const hydrated = await materialize({ ok: true, value: token });
    if (!hydrated.ok) return cached?.url;
    if (cached) { URL.revokeObjectURL(cached.url); urls.delete(cached.url); }
    previews.set(versionId, { token: token.token, url: hydrated.value.url });
    return hydrated.value.url;
  };
  const invoke = async (method: string, request: unknown = {}) => {
    try {
      const result: any = await bridge.call(method, request);
      if (method === "getProject" && result?.ok) {
        const { project, previews: tokens } = result.value;
        await Promise.all(Object.entries(tokens ?? {}).map(async ([versionId, token]) => {
          const url = await previewUrl(versionId, token as DownloadToken);
          if (url && project.versions[versionId]) project.versions[versionId].previewUrl = url;
        }));
        return { ok: true, value: project };
      }
      if (["downloadToken", "export", "exportPack"].includes(method)) return materialize(result);
      return result;
    } catch (error) {
      return { ok: false, error: { code: "CADRE_BRIDGE", message: error instanceof Error ? error.message : String(error) } };
    }
  };
  const methods = ["readiness", "listProjects", "createProject", "getProject", "renameProject", "archiveProject",
    "saveCanvas", "startOperation", "createAsset", "editAsset", "getOperation", "cancelOperation", "accept",
    "export", "exportPack", "downloadToken"];
  const assetStudio: Record<string, (...args: any[]) => Promise<unknown>> = {};
  for (const method of methods) assetStudio[method] = (_session: string, request?: unknown) => invoke(method, request);
  assetStudio.upload = (_session: string, request: any) => upload(bridge, request.projectId, request.fileName, request.dataBase64);
  const revokeAll = () => { for (const url of urls) URL.revokeObjectURL(url); urls.clear(); previews.clear(); };
  return { assetStudio, revokeAll };
}

/**
 * The upstream client (`dsh-game-asset-studio/client`) is a side-effect script: it calls
 * `window.__ModuleLoader__.load({ factory })` as it runs. It is shipped as a *second* inline module
 * script after this one (`vite.plugin.config.ts` appends it verbatim), so the loader has to exist
 * synchronously at import time -- not behind an `await`, and not through a dynamic `import()`, which
 * a single-file build would hoist to run before anything here did.
 */
const REGISTER_TIMEOUT_MS = 10_000;

(window as any).__cadreDialogs = installDialogs();
const registered = new Promise<LoaderModule>((resolve) => {
  (window as any).__ModuleLoader__ = {
    load({ factory }: { factory(require: (id: string) => unknown): LoaderModule }) {
      resolve(factory((id) => ({ react: React, "react-dom": ReactDOM, "react/jsx-runtime": JsxRuntime,
        "@deepseek-ai/dsh-client-runtime/client": { createSnapshotStore } })[id]));
    },
  };
});

export async function mountAssetStudio(element: HTMLElement): Promise<() => void> {
  const bridge = new CadreBridge({ label: "Asset Studio" });
  await bridge.connect();
  const { assetStudio, revokeAll } = remoteFacade(bridge);
  const loaded = await Promise.race([
    registered,
    new Promise<never>((_, reject) => setTimeout(() => reject(new Error("Asset Studio bundle did not register.")), REGISTER_TIMEOUT_MS)),
  ]);

  const root: Root = createRoot(element);
  const effects: Array<() => void | Promise<void>> = [];
  let open: ((sessionId: string) => void) | undefined;
  const remote = { assetStudio, $mount: async () => () => {} };
  const context: any = {
    remote,
    sessions: { scope: () => ({ get: () => ({ send: (text: string) => bridge.call("host.sendAgent", { text }) }) }) },
    inject: (_deps: string[], callback: (scope: unknown) => void) => callback(context),
    effect: (setup: () => () => void | Promise<void>) => { effects.push(setup()); },
    slots: {
      inject: (_name: string, register: () => () => void) => register(),
      register: (declaration: any, Component: React.ComponentType<any>) => {
        const injected = declaration.inject();
        if (declaration.name === "conversation.session.header.actions") open = injected.openStudio;
        if (declaration.name === "shell.overlay") {
          const store = injected.hooks.assetStudioOverlay as SnapshotStore<unknown>;
          const useAssetStudioOverlay = (selector: (state: unknown) => unknown) =>
            React.useSyncExternalStore(store.subscribe, () => selector(store.getSnapshot()));
          const closeStudio = () => { injected.closeStudio(); void bridge.call("host.close"); };
          root.render(React.createElement(Component, { ...injected, useAssetStudioOverlay, closeStudio }));
        }
        return () => {};
      },
    },
  };
  const disposeUpstream = await loaded.apply(context);
  open?.(bridge.sessionId);
  return () => {
    void disposeUpstream();
    for (const dispose of effects.reverse()) void dispose();
    revokeAll();
    root.unmount();
    bridge.dispose();
  };
}
