/**
 * What the Unreal plugins' panel frames share: calling their own service through the bridge, and
 * the two locales the host pushes.
 *
 * A frame is an opaque-origin document; it reaches its service only through `bridge.call`, and the
 * daemon answers a Node service's call as `{ ok: true, value }` or `{ ok: false, error }`. The
 * workspace a call runs against is the host's to supply from the session the section is bound to --
 * a frame never names one.
 */

export interface FrameBridge {
  call(method: string, params?: unknown, options?: { timeoutMs?: number }): Promise<unknown>;
}

export class ServiceError extends Error {
  constructor(message: string, readonly code: string) {
    super(message);
  }
}

/** The service's value, or a `ServiceError` with the service's own code and sentence. */
export async function callService<T>(bridge: FrameBridge, method: string, params: Record<string, unknown> = {}): Promise<T> {
  const result = (await bridge.call(method, params)) as { ok?: boolean; value?: unknown; error?: { code?: string; message?: string } } | undefined;
  if (result?.ok === false) throw new ServiceError(result.error?.message ?? "The service refused.", result.error?.code ?? "ERROR");
  return (result?.ok === true ? result.value : result) as T;
}

export type Locale = "en" | "zh-CN";
export const localeOf = (tag: string | undefined): Locale => (tag?.toLowerCase().startsWith("zh") ? "zh-CN" : "en");

/** `{{name}}` placeholders filled from `values`. */
export function fill(template: string, values: Record<string, string | number> = {}): string {
  return template.replace(/\{\{(\w+)\}\}/g, (_, key: string) => String(values[key] ?? ""));
}

/** `75` -> `1m 15s`. */
export function elapsed(seconds: number | undefined): string {
  if (seconds === undefined) return "";
  if (seconds < 60) return `${seconds}s`;
  const minutes = Math.floor(seconds / 60);
  if (minutes < 60) return `${minutes}m ${seconds % 60}s`;
  return `${Math.floor(minutes / 60)}h ${minutes % 60}m`;
}

/** An element with a class and, optionally, text -- the only DOM builder these frames need. */
export function el<K extends keyof HTMLElementTagNameMap>(doc: Document, tag: K, className?: string, text?: string): HTMLElementTagNameMap[K] {
  const node = doc.createElement(tag);
  if (className) node.className = className;
  if (text !== undefined) node.textContent = text;
  return node;
}
