import { collectGltfExternalUris, gltfJsonOf, requiredUnsupportedExtensions } from "@cadre/3d-previewer-plugin/contract";
import { installImageSourceBridge, pbrClient } from "@cadre/3d-previewer-plugin/renderer";
import { randomId } from "@cadre/plugin-frame-runtime";
import type { Bytes } from "./contract.js";

declare global { interface HTMLElement { _pbrSnapshot?: () => string } }

export function animationLabel(name: string, index: number): string {
  const leaf = name.split("|").at(-1)?.replace(/^preset:[^:]+:/, "").trim() || "Animation";
  return `${index + 1} · ${leaf}`;
}

/** Each selection owns its detached stage, fetch scope and renderer cleanup. */
export function renderModel(stage: HTMLElement, bytes: ArrayBuffer, format: string,
  environment: (name: string) => Promise<Bytes>, alive: () => boolean, failed: (message: string) => void, thumbnail = false): { ready: Promise<void>; dispose(): void } {
  if (format !== "fbx") {
    const document = gltfJsonOf(new Uint8Array(bytes));
    const extensions = requiredUnsupportedExtensions(document);
    if (extensions.length) throw new Error(`Preview does not support: ${extensions.join(", ")}. You can import the original file.`);
    if (collectGltfExternalUris(document).length) throw new Error("This model references external textures or buffers missing from the library. You can import the original file.");
  }
  const nativeFetch = globalThis.fetch.bind(globalThis);
  const modelPath = `/__cadre_pbr/${randomId()}/model.${format}`;
  const installed: typeof fetch = async (input, init) => {
    const raw = input instanceof Request ? input.url : String(input);
    if (raw.startsWith("blob:") || raw.startsWith("data:")) return nativeFetch(input, init);
    if (!alive()) throw new Error("Preview closed.");
    const path = new URL(raw, "https://cadre.invalid").pathname;
    if (path === modelPath) return new Response(bytes);
    // A cancelled loader may finish after the next preview has installed its bridge.
    if (path.startsWith("/__cadre_pbr/") && !path.startsWith(modelPath.slice(0, modelPath.lastIndexOf("/") + 1))) throw new Error("Preview closed.");
    const name = /^\/plugins\/pbr-render\/assets\/env\/(studio|sunset|outdoor|sunrise|night)\.hdr$/.exec(path)?.[1];
    if (name) { const value = await environment(name); return new Response(value.bytes); }
    failed("This model references external files missing from the library. You can import the original file.");
    throw new Error("External model resource is unavailable.");
  };
  globalThis.fetch = installed;
  const restoreImages = installImageSourceBridge(installed);
  let disposed = false;
  const dispose = () => {
    const release = stage._pbrCleanup; stage._pbrCleanup = undefined;
    try { release?.(); } finally {
      if (!disposed) {
        disposed = true;
        restoreImages();
        if (globalThis.fetch === installed) globalThis.fetch = nativeFetch;
      }
    }
  };
  const ready = (async () => { try {
    const client = await pbrClient;
    if (!alive()) { dispose(); return; }
    await client.renderFence(stage, { model: modelPath, env: thumbnail ? "room" : "studio", locale: "en", exposure: 1, autoRotate: false });
    if (!alive()) { dispose(); return; }
    if (!stage.querySelector("canvas")) throw new Error("Unable to render this model. You can import the original file.");
    const clips = stage.querySelector<HTMLSelectElement>('[aria-label="Animation clip"]');
    if (clips) {
      Array.from(clips.options).forEach((option, index) => {
        option.title = option.textContent ?? "";
        option.textContent = animationLabel(option.title, index);
      });
      const describeClip = () => { clips.title = clips.selectedOptions[0]?.title ?? ""; };
      clips.addEventListener("change", describeClip);
      describeClip();
    }
    stage.dataset.rendered = "true";
  } catch (error) { dispose(); throw error; } })();
  return { ready, dispose };
}
