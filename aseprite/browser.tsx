import * as React from "react";
import { createRoot } from "react-dom/client";
import { PixelEditor } from "dsh-aseprite/cadre";
import { CadreBridge } from "@cadre/plugin-frame-runtime";
import { ASEPRITE_ASK, ASEPRITE_DOWNLOAD, ASEPRITE_MAX_BYTES, ASEPRITE_SAVE, ASEPRITE_STATE } from "./contract.js";

function checked(value: unknown): Record<string, unknown> {
  if (!value || typeof value !== "object") throw new Error("Pixel Studio received an invalid host response.");
  const result = value as Record<string, unknown>;
  if (typeof result.error === "string") throw new Error(result.error);
  return result;
}

function decode(data: string): Uint8Array {
  if (data.length > Math.ceil(ASEPRITE_MAX_BYTES / 3) * 4) throw new Error("This file exceeds the 16 MiB limit.");
  const decoded = atob(data);
  const bytes = Uint8Array.from(decoded, (char) => char.charCodeAt(0));
  if (!bytes.length || bytes.length > ASEPRITE_MAX_BYTES) throw new Error("This file is empty or exceeds the 16 MiB limit.");
  return bytes;
}

export async function mountPixelStudio(element: HTMLElement): Promise<() => void> {
  const bridge = new CadreBridge({ label: "Pixel Studio" });
  await bridge.connect();
  const root = createRoot(element);
  try {
    const state = checked(await bridge.call(ASEPRITE_STATE));
    const callWithBytes = async (method: string, bytes: Uint8Array, params: Record<string, unknown>) => {
      if (!bytes.length || bytes.length > ASEPRITE_MAX_BYTES) throw new Error("This file is empty or exceeds the 16 MiB limit.");
      const blobId = await bridge.stageBlob(bytes);
      return checked(await bridge.call(method, { ...params, blobId }));
    };
    root.render(<PixelEditor
      initialDemo={state.empty === true}
      initialName={typeof state.name === "string" ? state.name : undefined}
      initialUnsaved={state.unsaved === true}
      initialDocument={state.bytes instanceof ArrayBuffer ? new Uint8Array(state.bytes) : undefined}
      onChange={({ name, data }) => {
        if (!data.length || data.length > ASEPRITE_MAX_BYTES) throw new Error("This draft exceeds the 16 MiB limit.");
        // Complete bytes leave the frame before it can be reloaded by a workbench layout change.
        return bridge.callBinary(ASEPRITE_SAVE, data, { name }).then(checked).then((result) => {
          if (result.saved !== true) throw new Error("The draft was not saved. Export a copy before closing.");
          return { saved: true };
        });
      }}
      onDownload={async ({ name, mimeType, data }) => {
        const result = await callWithBytes(ASEPRITE_DOWNLOAD, decode(data), { name, mimeType });
        return { saved: result.saved === true, confirmed: result.confirmed === true };
      }}
      onAsk={state.canAsk === true ? async ({ prompt, image, selection }) => {
        const result = await callWithBytes(ASEPRITE_ASK, decode(image.data), { prompt, fileName: image.fileName, selection });
        if (result.sent !== true) throw new Error("The session could not accept the request. Check that it is writable and connected.");
      } : undefined}
    />);
  } catch (error) {
    root.render(<div role="alert" style={{ padding: 24, color: "#f8fafc", background: "#111827", font: "14px system-ui" }}>
      <h2>Pixel Studio could not open</h2>
      <p>{error instanceof Error ? error.message : "Please close and reopen the editor."}</p>
    </div>);
  }
  return () => { root.unmount(); bridge.dispose(); };
}
