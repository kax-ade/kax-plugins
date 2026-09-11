import { en } from "./en.js";

export type Translate = (source: string, ...values: unknown[]) => string;

/** The host setting wins; otherwise use the document language, then browser preferences, then English. */
export function viewLocale(root: HTMLElement, hostLocale?: string): "en" | "zh-CN" {
  const document = root.ownerDocument;
  const tags = hostLocale ? [hostLocale] : document.documentElement.lang ? [document.documentElement.lang]
    : document.defaultView?.navigator.languages ?? [];
  for (const tag of tags) {
    if (/^zh(?:-|$)/i.test(tag)) return "zh-CN";
    if (/^en(?:-|$)/i.test(tag)) return "en";
  }
  return "en";
}

export function translator(locale: string): Translate {
  return (source, ...values) => {
    const translated = /^zh(?:-|$)/i.test(locale) ? source : en[source];
    const message = typeof translated === "string" ? translated : source;
    // Replace once: names, paths and chat text containing {0} remain literal user content.
    return message.replace(/\{(\d+)\}/g, (token, index: string) => Number(index) < values.length ? String(values[Number(index)]) : token);
  };
}
