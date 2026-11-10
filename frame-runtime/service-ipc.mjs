// The JS half of `crates/cadre-plugin-ipc`: length-prefixed frames on stdin/stdout,
//
//   u32 BE json_len | u32 BE blob_len | json | blob
//
// with the transport's two bounds, which must match `MAX_JSON_BYTES` / `MAX_BLOB_BYTES` in that
// crate byte for byte. A service imports `serve` and hands it its handlers; nothing here knows
// what an op means (the crate header says why). stdout is the protocol, so a service logs to
// stderr. The build copies this file beside every Node service as `cadre-ipc.mjs`.
export const MAX_JSON = 8 * 1024 * 1024;
export const MAX_BLOB = 24 * 1024 * 1024;

/** One frame: `head` as JSON, `blob` as the bytes. Throws rather than writing an unreadable frame. */
export function encodeFrame(head, blob = Buffer.alloc(0)) {
  const json = Buffer.from(JSON.stringify(head));
  if (json.length > MAX_JSON || blob.length > MAX_BLOB) throw new Error("frame exceeds IPC bounds");
  const header = Buffer.allocUnsafe(8);
  header.writeUInt32BE(json.length, 0);
  header.writeUInt32BE(blob.length, 4);
  return Buffer.concat([header, json, blob]);
}

/** The `ServiceError` shape from a thrown value: its `code` and `recoverable` when it carries them. */
export function serviceError(error) {
  return {
    code: typeof error?.code === "string" ? error.code : "INTERNAL_ERROR",
    message: error instanceof Error ? error.message : String(error),
    recoverable: error?.recoverable === true,
  };
}

/** Real background work scopes. Release in finally; queued work counts until it settles. */
export function createActivity() {
  let count = 0;
  const listeners = new Set();
  const changed = () => { for (const listener of listeners) listener(count > 0); };
  return {
    get busy() { return count > 0; },
    subscribe(listener) { listeners.add(listener); return () => listeners.delete(listener); },
    begin() {
      if (count >= 1024) throw new Error("service activity limit");
      if (++count === 1) changed();
      let released = false;
      return () => { if (!released) { released = true; if (--count === 0) changed(); } };
    },
    async run(work) { const finish = this.begin(); try { return await work(); } finally { finish(); } },
  };
}
export const serviceActivity = createActivity();

/**
 * Serve `handlers` (`{ [op]: async (request, blob) => value | [value] | [value, blob] }`) until
 * stdin ends. An array is the tuple, so a value that is itself an array goes back as `[array]`.
 * An op with no handler answers `UNKNOWN_METHOD`; a thrown error answers `err` with its `code`,
 * `message` and `recoverable`; a handler that returns nothing answers `null` (the crate's
 * `ServiceOk` needs an explicit value). `exit` runs with 0 when stdin ends and with 2 when a frame
 * breaks the bounds -- a peer that sent one is not a peer whose next frame boundary is known -- or
 * when a frame's JSON is not a request object: there is no `id` to answer such a frame on, and a
 * `SyntaxError` out of the `data` listener would be an uncaught exception rather than an exit.
 */
/**
 * **Cancel.** A frame `{ cancel: <id> }` -- no `op` -- aborts the `AbortSignal` handed to that
 * request's handler as its third argument (`{ signal }`), and gets **no reply of its own**: the
 * cancelled request still answers once, on its own `id`, so a peer reading one answer per request
 * stays in step. A handler that throws once its signal is aborted answers `CANCELLED`. A cancel for
 * an `id` that already answered is ignored. A daemon sends this only to a service whose manifest
 * declares `cancellable` -- an older helper would answer the frame with a stray `UNKNOWN_METHOD`.
 */
export function serve(handlers, {
  stdin = process.stdin, stdout = process.stdout, exit = (code) => process.exit(code),
  activity = serviceActivity, interval = (callback, ms) => setInterval(callback, ms), clear = clearInterval,
} = {}) {
  const write = (head, blob) => stdout.write(encodeFrame(head, blob));
  const inFlight = new Map();
  let negotiated = false, sequence = 0, heartbeat, settling, advertisedBusy;
  const sendActivity = () => {
    if (!negotiated || stopped) return;
    advertisedBusy = activity.busy;
    write({ activity: { version: 1, sequence: ++sequence, busy: advertisedBusy } });
  };
  const announce = () => {
    if (!negotiated || stopped) return;
    if (activity.busy) {
      clearTimeout(settling); settling = undefined;
      if (advertisedBusy !== true) sendActivity();
    } else if (advertisedBusy === undefined) sendActivity();
    else if (advertisedBusy && settling === undefined) {
      // Coalesce rapid job batches: a busy edge is immediate, settlement needs 100 ms of quiet.
      // The channel therefore stays bounded without dropping a real job's initial hold.
      settling = setTimeout(() => { settling = undefined; sendActivity(); }, 100);
      settling.unref?.();
    }
  };
  const unsubscribe = activity.subscribe(announce);
  const negotiate = request => {
    if (request.activityProtocol !== 1 || negotiated) return;
    negotiated = true;
    announce();
    heartbeat = interval(() => { if (activity.busy) sendActivity(); }, 5000);
    heartbeat?.unref?.();
  };
  async function handle(request, blob) {
    const controller = new AbortController();
    inFlight.set(request.id, controller);
    try {
      // A plain object or a Proxy; either way `toString`/`constructor`/`__proto__` are not ops. The
      // lookup is inside the boundary so a Proxy trap that throws answers `err` like any handler.
      const handler = typeof request.op === "string" && !(request.op in Object.prototype) ? handlers[request.op] : undefined;
      if (typeof handler !== "function") {
        write({ id: request.id, err: { code: "UNKNOWN_METHOD", message: `no handler for ${request.op}`, recoverable: false } });
        return;
      }
      const answer = await handler(request, blob, { signal: controller.signal });
      // An array is always the tuple, `[value]` or `[value, blob]`; an answer that *is* an array
      // arrives as `[array]`. Sniffing for a Buffer in slot 1 would read `[value]` as the value.
      const [value, out] = Array.isArray(answer) ? answer : [answer];
      if (out !== undefined && !Buffer.isBuffer(out)) throw new TypeError(`handler for ${request.op} returned a non-Buffer blob`);
      write({ id: request.id, ok: { value: value === undefined ? null : value } }, out);
    } catch (error) {
      write({ id: request.id, err: controller.signal.aborted ? { code: "CANCELLED", message: "The call was cancelled.", recoverable: true } : serviceError(error) });
    } finally {
      inFlight.delete(request.id);
    }
  }
  let input = Buffer.alloc(0);
  // `process.exit` never returns, but an injected `exit` does: once it has run, nothing that
  // follows on stdin is read and `end` does not call it a second time.
  let stopped = false;
  const stop = (code) => {
    stopped = true; input = Buffer.alloc(0); unsubscribe(); clearTimeout(settling);
    if (heartbeat !== undefined) clear(heartbeat);
    exit(code);
  };
  stdin.on("data", (chunk) => {
    if (stopped) return;
    input = Buffer.concat([input, chunk]);
    while (input.length >= 8) {
      const jsonLength = input.readUInt32BE(0);
      const blobLength = input.readUInt32BE(4);
      if (jsonLength > MAX_JSON || blobLength > MAX_BLOB) { stop(2); return; }
      const frameLength = 8 + jsonLength + blobLength;
      if (input.length < frameLength) return;
      let request;
      try {
        request = JSON.parse(input.subarray(8, 8 + jsonLength).toString("utf8"));
      } catch {
        request = null;
      }
      // `null`, a number, a string: JSON, but not a request; `handle` would throw reading `.op`
      // and then again reading `.id` in its own catch. Treated as the bounds case above.
      if (typeof request !== "object" || request === null) { stop(2); return; }
      const blob = input.subarray(8 + jsonLength, frameLength);
      input = input.subarray(frameLength);
      if (request.op === undefined && request.cancel !== undefined) {
        inFlight.get(request.cancel)?.abort();
        continue;
      }
      negotiate(request);
      void handle(request, blob);
    }
  });
  stdin.on("end", () => { if (!stopped) stop(0); });
}
