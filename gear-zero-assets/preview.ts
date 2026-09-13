import { collectGltfExternalUris, gltfJsonOf, requiredUnsupportedExtensions } from "@cadre/3d-previewer-plugin/contract";
import { installImageSourceBridge, pbrClient } from "@cadre/3d-previewer-plugin/renderer";
import { randomId } from "@cadre/plugin-frame-runtime";
import type { Bytes } from "./contract.js";

export function animationLabel(name: string, index: number): string {
  const leaf = name.split("|").at(-1)?.replace(/^preset:[^:]+:/, "").trim() || "动画";
  return `${index + 1} · ${leaf}`;
}

/** Each selection owns its detached stage, fetch scope and renderer cleanup. */
export function renderModel(stage: HTMLElement, bytes: ArrayBuffer, format: string,
  environment: (name: string) => Promise<Bytes>, alive: () => boolean, failed: (message: string) => void): { ready: Promise<void>; dispose(): void } {
  if (format !== "fbx") {
    const document = gltfJsonOf(new Uint8Array(bytes));
    const extensions = requiredUnsupportedExtensions(document);
    if (extensions.length) throw new Error(`预览器尚不支持：${extensions.join(", ")}。可导入原文件。`);
    if (collectGltfExternalUris(document).length) throw new Error("模型引用了库中未保存的外部贴图或缓冲文件，无法完整预览。可导入原文件。");
  }
  const nativeFetch = globalThis.fetch.bind(globalThis);
  const modelPath = `/__cadre_pbr/${randomId()}/model.${format}`;
  const installed: typeof fetch = async (input, init) => {
    const raw = input instanceof Request ? input.url : String(input);
    if (raw.startsWith("blob:") || raw.startsWith("data:")) return nativeFetch(input, init);
    if (!alive()) throw new Error("预览已关闭。");
    const path = new URL(raw, "https://cadre.invalid").pathname;
    if (path === modelPath) return new Response(bytes);
    const name = /^\/plugins\/pbr-render\/assets\/env\/(studio|sunset|outdoor|sunrise|night)\.hdr$/.exec(path)?.[1];
    if (name) { const value = await environment(name); return new Response(value.bytes); }
    failed("模型引用了库中未保存的外部文件，无法完整预览。可导入原文件。");
    throw new Error("External model resource is unavailable.");
  };
  globalThis.fetch = installed;
  const restoreImages = installImageSourceBridge(installed);
  const dispose = () => {
    const release = stage._pbrCleanup; stage._pbrCleanup = undefined;
    try { release?.(); } finally {
      restoreImages();
      if (globalThis.fetch === installed) globalThis.fetch = nativeFetch;
    }
  };
  const ready = (async () => { try {
    const client = await pbrClient;
    if (!alive()) { dispose(); return; }
    await client.renderFence(stage, { model: modelPath, env: "studio", locale: "zh-CN", exposure: 1, autoRotate: false });
    if (!alive()) { dispose(); return; }
    if (!stage.querySelector("canvas")) throw new Error("无法渲染此模型。可导入原文件。");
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
