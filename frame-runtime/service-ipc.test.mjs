import { test } from "node:test";
import assert from "node:assert/strict";
import { PassThrough } from "node:stream";
import { encodeFrame, serve, MAX_JSON, MAX_BLOB } from "./service-ipc.mjs";

function frames(buffer) {
  const out = [];
  let offset = 0;
  while (offset + 8 <= buffer.length) {
    const j = buffer.readUInt32BE(offset), b = buffer.readUInt32BE(offset + 4);
    out.push({ head: JSON.parse(buffer.subarray(offset + 8, offset + 8 + j).toString()), blob: buffer.subarray(offset + 8 + j, offset + 8 + j + b) });
    offset += 8 + j + b;
  }
  return out;
}

test("serve answers each request by op, carries a blob both ways, and reports a thrown error", async () => {
  const stdin = new PassThrough();
  const stdout = new PassThrough();
  const chunks = [];
  stdout.on("data", (c) => chunks.push(c));
  serve({
    echo: async (request, blob) => [{ op: request.op, bytes: blob.length, write: request.can_write }, Buffer.from("out")],
    boom: async () => { const e = new Error("no"); e.code = "BOOM"; e.recoverable = true; throw e; },
  }, { stdin, stdout, exit: () => {} });
  stdin.write(encodeFrame({ id: 1, op: "echo", workspace: "/w", can_write: true, body: {} }, Buffer.from("in")));
  stdin.write(encodeFrame({ id: 2, op: "boom", workspace: "/w", can_write: false, body: {} }));
  stdin.write(encodeFrame({ id: 3, op: "missing", workspace: "/w", can_write: false, body: {} }));
  stdin.write(encodeFrame({ id: 4, op: "constructor", workspace: "/w", can_write: false, body: {} }));
  await new Promise((r) => setTimeout(r, 50));
  const answered = frames(Buffer.concat(chunks)).sort((a, b) => a.head.id - b.head.id);
  assert.deepEqual(answered[0].head, { id: 1, ok: { value: { op: "echo", bytes: 2, write: true } } });
  assert.equal(answered[0].blob.toString(), "out");
  assert.deepEqual(answered[1].head, { id: 2, err: { code: "BOOM", message: "no", recoverable: true } });
  assert.equal(answered[2].head.err.code, "UNKNOWN_METHOD");
  assert.equal(answered[3].head.err.code, "UNKNOWN_METHOD", "an Object.prototype member is not a handler");
});

test("a one-element tuple is the value, so an array answer travels as [array]", async () => {
  const stdin = new PassThrough(); const stdout = new PassThrough(); const chunks = [];
  stdout.on("data", (c) => chunks.push(c));
  serve({
    one: async () => [{ a: 1 }],
    list: async () => [["x", "y"]],
    bad: async () => [null, "not a buffer"],
  }, { stdin, stdout, exit: () => {} });
  stdin.write(encodeFrame({ id: 1, op: "one", workspace: "/w", can_write: false, body: {} }));
  stdin.write(encodeFrame({ id: 2, op: "list", workspace: "/w", can_write: false, body: {} }));
  stdin.write(encodeFrame({ id: 3, op: "bad", workspace: "/w", can_write: false, body: {} }));
  await new Promise((r) => setTimeout(r, 50));
  const answered = frames(Buffer.concat(chunks)).sort((a, b) => a.head.id - b.head.id);
  assert.deepEqual(answered[0].head, { id: 1, ok: { value: { a: 1 } } });
  assert.deepEqual(answered[1].head, { id: 2, ok: { value: ["x", "y"] } });
  assert.equal(answered[2].head.err.code, "INTERNAL_ERROR");
  assert.match(answered[2].head.err.message, /non-Buffer blob/);
});

test("a Proxy of handlers is consulted per op, so a service can keep one dispatch function", async () => {
  const stdin = new PassThrough(); const stdout = new PassThrough(); const chunks = [];
  stdout.on("data", (c) => chunks.push(c));
  const dispatch = async (request) => [{ saw: request.op }];
  serve(new Proxy({}, { get: (_, op) => (request, blob) => dispatch({ ...request, op }, blob) }), { stdin, stdout, exit: () => {} });
  stdin.write(encodeFrame({ id: 1, op: "anything", workspace: "/w", can_write: false, body: {} }));
  await new Promise((r) => setTimeout(r, 50));
  assert.deepEqual(frames(Buffer.concat(chunks))[0].head, { id: 1, ok: { value: { saw: "anything" } } });
});

test("an oversize frame exits with status 2 and the bounds match cadre-plugin-ipc", () => {
  assert.equal(MAX_JSON, 8 * 1024 * 1024);
  assert.equal(MAX_BLOB, 24 * 1024 * 1024);
  const stdin = new PassThrough(); const stdout = new PassThrough(); const chunks = [];
  stdout.on("data", (c) => chunks.push(c));
  const exits = [];
  serve({ echo: async () => "late" }, { stdin, stdout, exit: (code) => { exits.push(code); } });
  const header = Buffer.alloc(8); header.writeUInt32BE(MAX_JSON + 1, 0);
  stdin.write(header);
  assert.deepEqual(exits, [2]);
  // An injected `exit` returns; after it nothing further is read and `end` does not exit again.
  stdin.write(encodeFrame({ id: 9, op: "echo", workspace: "/w", can_write: false, body: {} }));
  stdin.end();
  return new Promise((r) => setTimeout(r, 50)).then(() => {
    assert.deepEqual(exits, [2]);
    assert.equal(chunks.length, 0, "no frame after the bound was broken is answered");
  });
});

test("a frame whose JSON is not a request object exits with status 2 like a frame over the bounds", async () => {
  // A well-framed length prefix around bytes that are not a JSON object: a peer whose frames cannot
  // be read is one whose next frame cannot be trusted either, and there is no `id` to answer to.
  // Neither case may escape the `data` listener as an uncaught exception.
  for (const body of ["{ not json", "null", "42", "\"text\""]) {
    const stdin = new PassThrough(); const stdout = new PassThrough(); const chunks = [];
    stdout.on("data", (c) => chunks.push(c));
    const exits = [];
    serve({ echo: async () => "late" }, { stdin, stdout, exit: (code) => { exits.push(code); } });
    const json = Buffer.from(body);
    const header = Buffer.alloc(8); header.writeUInt32BE(json.length, 0);
    stdin.write(Buffer.concat([header, json]));
    assert.deepEqual(exits, [2], body);
    stdin.write(encodeFrame({ id: 9, op: "echo", workspace: "/w", can_write: false, body: {} }));
    stdin.end();
    await new Promise((r) => setTimeout(r, 20));
    assert.deepEqual(exits, [2], body);
    assert.equal(chunks.length, 0, `${body}: nothing after the unreadable frame is answered`);
  }
});

test("a handler lookup that throws is answered as an error, not an uncaught exception", async () => {
  const stdin = new PassThrough(); const stdout = new PassThrough(); const chunks = [];
  stdout.on("data", (c) => chunks.push(c));
  serve(new Proxy({}, { get: () => { throw new Error("trap"); } }), { stdin, stdout, exit: () => {} });
  stdin.write(encodeFrame({ id: 1, op: "x", workspace: "/w", can_write: false, body: {} }));
  await new Promise((r) => setTimeout(r, 50));
  assert.deepEqual(frames(Buffer.concat(chunks))[0].head, { id: 1, err: { code: "INTERNAL_ERROR", message: "trap", recoverable: false } });
});

test("a frame split across chunks is reassembled and a void success is null", async () => {
  const stdin = new PassThrough(); const stdout = new PassThrough(); const chunks = [];
  stdout.on("data", (c) => chunks.push(c));
  serve({ noop: async () => undefined }, { stdin, stdout, exit: () => {} });
  const frame = encodeFrame({ id: 7, op: "noop", workspace: "/w", can_write: false, body: {} });
  stdin.write(frame.subarray(0, 5)); stdin.write(frame.subarray(5));
  await new Promise((r) => setTimeout(r, 50));
  assert.deepEqual(frames(Buffer.concat(chunks))[0].head, { id: 7, ok: { value: null } });
});

test("stdin ending exits 0", () => {
  const stdin = new PassThrough();
  let exited;
  serve({}, { stdin, stdout: new PassThrough(), exit: (code) => { exited = code; } });
  stdin.end();
  return new Promise((r) => setImmediate(r)).then(() => assert.equal(exited, 0));
});

test("a cancel frame aborts that request's signal, answers CANCELLED on its own id, and gets no reply itself", async () => {
  const stdin = new PassThrough(); const stdout = new PassThrough(); const chunks = [];
  stdout.on("data", (c) => chunks.push(c));
  let seen;
  serve({
    slow: (request, blob, { signal }) => new Promise((resolve, reject) => {
      seen = signal;
      const timer = setTimeout(() => resolve("finished"), 5000);
      signal.addEventListener("abort", () => { clearTimeout(timer); reject(new Error("aborted")); });
    }),
    quick: async () => "quick",
  }, { stdin, stdout, exit: () => {} });
  stdin.write(encodeFrame({ id: 1, op: "slow", workspace: "/w", can_write: false, body: {} }));
  await new Promise((r) => setTimeout(r, 20));
  assert.equal(seen.aborted, false);
  stdin.write(encodeFrame({ cancel: 1 }));
  // A cancel for an id that is not in flight is ignored.
  stdin.write(encodeFrame({ cancel: 99 }));
  stdin.write(encodeFrame({ id: 2, op: "quick", workspace: "/w", can_write: false, body: {} }));
  await new Promise((r) => setTimeout(r, 50));
  const answered = frames(Buffer.concat(chunks)).sort((a, b) => a.head.id - b.head.id);
  assert.equal(seen.aborted, true);
  assert.equal(answered.length, 2, "exactly one answer per request, none for the cancel frames");
  assert.deepEqual(answered[0].head, { id: 1, err: { code: "CANCELLED", message: "The call was cancelled.", recoverable: true } });
  assert.deepEqual(answered[1].head, { id: 2, ok: { value: "quick" } });
});

// Codex review, P3: a finished request leaves `inFlight`, so a late cancel for it reaches nothing.
test("a cancel for a request that already answered is ignored: its signal stays live and nothing more is written", async () => {
  const stdin = new PassThrough(); const stdout = new PassThrough(); const chunks = [];
  stdout.on("data", (c) => chunks.push(c));
  let seen;
  serve({ quick: async (request, blob, { signal }) => { seen = signal; return "quick"; } }, { stdin, stdout, exit: () => {} });
  stdin.write(encodeFrame({ id: 1, op: "quick", workspace: "/w", can_write: false, body: {} }));
  await new Promise((r) => setTimeout(r, 20));
  stdin.write(encodeFrame({ cancel: 1 }));
  await new Promise((r) => setTimeout(r, 20));
  assert.equal(seen.aborted, false);
  assert.deepEqual(frames(Buffer.concat(chunks)).map((f) => f.head), [{ id: 1, ok: { value: "quick" } }]);
});

test("negotiated activity follows asynchronous work after the reply, renews and settles without polling", async () => {
  const { createActivity } = await import("./service-ipc.mjs");
  const activity = createActivity();
  const stdin = new PassThrough(), stdout = new PassThrough(), chunks = [];
  stdout.on("data", c => chunks.push(c));
  let finish, tick, stopped = false;
  serve({ start: () => { finish = activity.begin(); return "queued"; } }, {
    stdin, stdout, exit: () => {}, activity,
    interval: callback => { tick = callback; return { unref() {} }; },
    clear: () => { stopped = true; },
  });
  stdin.write(encodeFrame({ id: 1, op: "start", activityProtocol: 1 }));
  await new Promise(resolve => setImmediate(resolve));
  const heads = () => frames(Buffer.concat(chunks)).map(frame => frame.head);
  assert.equal(heads().find(head => head.id === 1).ok.value, "queued");
  assert.equal(heads().filter(head => head.activity).at(-1).activity.busy, true);
  const count = heads().length;
  tick();
  assert.equal(heads().length, count + 1, "heartbeat renews after the request returned");
  finish(); finish();
  await new Promise(resolve => setTimeout(resolve, 120));
  assert.equal(heads().filter(head => head.activity).at(-1).activity.busy, false);
  const revisions = heads().filter(head => head.activity).map(head => head.activity.sequence);
  assert.deepEqual(revisions, revisions.map((_, i) => i + 1));
  stdin.end();
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(stopped, true, "shutdown clears its only timer");
});

test("old daemons receive no unsolicited activity frames and completed requests cannot leak holds", async () => {
  const { createActivity } = await import("./service-ipc.mjs");
  const activity = createActivity();
  const stdin = new PassThrough(), stdout = new PassThrough(), chunks = [];
  stdout.on("data", c => chunks.push(c));
  let finish;
  serve({ start: () => { finish = activity.begin(); return "queued"; } }, { stdin, stdout, exit: () => {}, activity });
  stdin.write(encodeFrame({ id: 1, op: "start" }));
  await new Promise(resolve => setImmediate(resolve));
  finish();
  assert.deepEqual(frames(Buffer.concat(chunks)).map(frame => frame.head), [{ id: 1, ok: { value: "queued" } }]);
  stdin.end();
});

test("activity scopes release on failed or cancelled work and cap outstanding scopes", async () => {
  const { createActivity } = await import("./service-ipc.mjs");
  const activity = createActivity();
  const release = Array.from({ length: 1024 }, () => activity.begin());
  assert.throws(() => activity.begin(), /activity limit/);
  release.forEach(finish => finish());
  await assert.rejects(activity.run(async () => { throw new Error("failed work"); }), /failed work/);
  assert.equal(activity.busy, false);
  let finish;
  const promise = activity.run(() => new Promise(resolve => { finish = resolve; }));
  assert.equal(activity.busy, true);
  finish(); await promise;
  assert.equal(activity.busy, false);
});
