import workerSource from "./fbx-converter.worker.mjs?cadre-worker-source";

export type FbxSnapshot = {
  gameId:string; path:string; sourceVersion:string; size:number;
  resources:{path:string;version:string;offset:number;size:number}[];
};

/** Input is a host-verified binary snapshot; the service independently validates the import. */
export function convertFbx(snapshot: FbxSnapshot, bytes: ArrayBuffer, signal: AbortSignal): Promise<Uint8Array> {
  if (!Number.isSafeInteger(snapshot.size) || snapshot.size < 40 || bytes.byteLength > 4194304 || bytes.byteLength < snapshot.size || !Array.isArray(snapshot.resources) || snapshot.resources.length > 8) return Promise.reject(new Error("Invalid bounded FBX snapshot."));
  let offset = snapshot.size;
  const resources = snapshot.resources.map(resource => {
    if (resource.offset !== offset || !Number.isSafeInteger(resource.size) || resource.size < 1 || offset + resource.size > bytes.byteLength) throw new Error("Invalid FBX sibling byte offsets.");
    offset += resource.size;
    return {name:resource.path.split("/").at(-1),bytes:bytes.slice(resource.offset,offset)};
  });
  if (offset !== bytes.byteLength) return Promise.reject(new Error("Unexpected trailing FBX snapshot bytes."));
  return new Promise((resolve,reject) => {
    if (signal.aborted) { reject(new Error("FBX conversion cancelled.")); return; }
    let worker: Worker | undefined, url: string | undefined, timer: ReturnType<typeof setTimeout> | undefined, settled = false;
    const finish = (error?: Error, result?: Uint8Array) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer); signal.removeEventListener("abort",cancel);
      worker?.terminate();
      // WebKit may fetch a large classic worker asynchronously after its constructor returns.
      // Keep the URL live through startup and conversion, then release it on every terminal path.
      if (url !== undefined) URL.revokeObjectURL(url);
      if (error) reject(error); else resolve(result!);
    };
    const cancel = () => finish(new Error("FBX conversion cancelled."));
    timer = setTimeout(() => finish(new Error("FBX conversion exceeded its 10 second deadline.")),10000);
    signal.addEventListener("abort",cancel,{once:true});
    try {
      const script = Uint8Array.from(atob(workerSource), value => value.charCodeAt(0));
      url = URL.createObjectURL(new Blob([script],{type:"text/javascript;charset=utf-8"}));
      worker = new Worker(url,{type:"classic"});
      worker.onerror = () => finish(new Error("The isolated FBX conversion worker failed."));
      worker.onmessageerror = () => finish(new Error("The isolated FBX worker returned an unreadable message."));
      worker.onmessage = event => {
        const reply = event.data as {ok?:boolean;bytes?:unknown;error?:unknown} | null;
        if (reply?.ok !== true || !(reply.bytes instanceof ArrayBuffer) || reply.bytes.byteLength < 20 || reply.bytes.byteLength > 4194304) finish(new Error(typeof reply?.error === "string" ? reply.error.slice(0,500) : "Invalid FBX conversion result."));
        else finish(undefined,new Uint8Array(reply.bytes));
      };
      const source = bytes.slice(0,snapshot.size);
      worker.postMessage({source,resources},[source,...resources.map(resource => resource.bytes)]);
    } catch { finish(new Error("The isolated FBX worker could not start or receive its snapshot.")); }
  });
}
