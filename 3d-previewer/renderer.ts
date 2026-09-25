import type { PbrEnvironment } from "./contract.js";
export const SYNTHETIC_ROOT = "/__cadre_pbr/";
type PbrSpec = {
  model: string;
  autoRotate?: boolean;
  background?: string;
  env?: PbrEnvironment | "room";
  envBackground?: boolean;
  exposure?: number;
  label?: string;
  locale?: string;
};

type PbrClient = {
  renderFence(container: HTMLElement, spec: PbrSpec): Promise<void>;
};

type ModuleDefinition = {
  id: string;
  factory(require: (id: string) => never): PbrClient;
};

declare global {
  interface Window {
    __ModuleLoader__: { load(definition: ModuleDefinition): void };
  }
  interface HTMLElement {
    _pbrCleanup?: () => void;
  }
}

let resolveClient!: (client: PbrClient) => void;
export const pbrClient = new Promise<PbrClient>((resolve) => { resolveClient = resolve; });

// Installed synchronously, before the build-appended upstream module executes.
window.__ModuleLoader__ = {
  load(definition): void {
    if (definition.id !== "pbr-render") return;
    resolveClient(definition.factory((id) => { throw new Error(`pbr-render requested unavailable module ${id}`); }));
  },
};


/**
 * Three uses ImageBitmapLoader (and therefore our fetch override) on modern engines, but falls back
 * to `<img src>` on older WebKit. Turn only synthetic model-resource image assignments into blob
 * URLs created inside this opaque frame, leaving every other image assignment untouched.
 */
export function installImageSourceBridge(fetchResource: typeof fetch): () => void {
  const prototype = HTMLImageElement.prototype;
  const original = Object.getOwnPropertyDescriptor(prototype, "src");
  if (original?.set === undefined) return () => undefined;
  const set = function setBridgedImageSource(this: HTMLImageElement, value: string): void {
    const raw = String(value);
    let synthetic: boolean;
    try {
      const base = raw.startsWith("/") ? "https://cadre.invalid" : location.href;
      synthetic = new URL(raw, base).pathname.startsWith(SYNTHETIC_ROOT);
    } catch {
      original.set!.call(this, raw);
      return;
    }
    if (!synthetic) {
      original.set!.call(this, raw);
      return;
    }
    void fetchResource(raw).then(async (answer) => {
      const objectUrl = URL.createObjectURL(await answer.blob());
      const release = () => URL.revokeObjectURL(objectUrl);
      this.addEventListener("load", release, { once: true });
      this.addEventListener("error", release, { once: true });
      original.set!.call(this, objectUrl);
    }).catch(() => this.dispatchEvent(new Event("error")));
  };
  Object.defineProperty(prototype, "src", { ...original, set });
  return () => {
    if (Object.getOwnPropertyDescriptor(prototype, "src")?.set === set) {
      Object.defineProperty(prototype, "src", original);
    }
  };
}
