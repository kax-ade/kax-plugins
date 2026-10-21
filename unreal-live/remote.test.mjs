import assert from "node:assert/strict";
import { createSocket } from "node:dgram";
import { connect } from "node:net";
import { networkInterfaces } from "node:os";
import { test } from "node:test";
import { DEFAULTS, discover, fromThisHost, groupBindAddress, message, parseMessage, runCommand } from "./remote.mjs";

// A fake editor speaking the engine's protocol, on its own port so no real editor answers -- the
// same exchange UE 5.7.4 had with this client: pong to a ping; on open_connection, connect back,
// read one command, answer one command_result.
const PORT = 16766;

async function fakeEditor({ nodeId = "FAKE-NODE", projectRoot = "D:/Game/", answer, chunked = false, partial = false } = {}) {
  const socket = createSocket({ type: "udp4", reuseAddr: true });
  const seen = [];
  const state = { channelClosed: false };
  socket.on("message", (bytes) => {
    const m = parseMessage(bytes.toString("utf8"));
    if (!m || m.source === nodeId) return;
    seen.push(m.type);
    if (m.type === "ping") {
      socket.send(message("pong", nodeId, m.source, { user: "u", machine: "m", engine_version: "5.7.4", engine_root: "C:/UE/Engine/", project_root: projectRoot, project_name: "Game" }), PORT, "239.0.0.1");
    } else if (m.type === "open_connection" && m.dest === nodeId && !socket.connected) {
      socket.connected = true;
      const channel = connect(m.data.command_port, m.data.command_ip);
      channel.on("close", () => { state.channelClosed = true; });
      channel.on("error", () => {});
      let got = "";
      channel.on("data", (chunk) => {
        got += chunk;
        const command = parseMessage(got);
        if (!command) return;
        const reply = message("command_result", nodeId, m.source, answer(command.data));
        if (partial) return channel.write(reply.slice(0, 20));
        if (!chunked) return channel.write(reply);
        // A large result arrives over several reads; the client must wait for all of it.
        const cut = Math.floor(reply.length / 3);
        channel.write(reply.slice(0, cut));
        setTimeout(() => channel.write(reply.slice(cut, 2 * cut)), 30);
        setTimeout(() => channel.write(reply.slice(2 * cut)), 60);
      });
    }
  });
  await new Promise((resolve) => socket.bind(PORT, groupBindAddress(DEFAULTS), resolve));
  socket.setMulticastLoopback(true);
  socket.setMulticastTTL(0);
  socket.setMulticastInterface("127.0.0.1");
  socket.addMembership("239.0.0.1", "127.0.0.1");
  return { seen, state, close: () => socket.close() };
}

test("messages: the protocol's envelope, and anything else ignored", () => {
  assert.deepEqual(JSON.parse(message("ping", "me")), { version: 1, magic: "ue_py", type: "ping", source: "me" });
  assert.equal(parseMessage(JSON.stringify({ version: 2, magic: "ue_py", type: "ping", source: "x" })), undefined);
  assert.equal(parseMessage(JSON.stringify({ version: 1, magic: "other", type: "ping", source: "x" })), undefined);
  assert.equal(parseMessage("{\"version\":1"), undefined);
});

test("the discovery socket binds the wildcard on POSIX and the interface on Windows", () => {
  assert.equal(groupBindAddress(DEFAULTS, "linux"), "0.0.0.0");
  assert.equal(groupBindAddress(DEFAULTS, "darwin"), "0.0.0.0");
  assert.equal(groupBindAddress(DEFAULTS, "win32"), "127.0.0.1");
});

test("a datagram from another host is dropped: the group is loopback-only, the wildcard bind is not", () => {
  assert.equal(fromThisHost("127.0.0.1", DEFAULTS), true);
  assert.equal(fromThisHost("127.1.2.3", DEFAULTS), true);
  assert.equal(fromThisHost("192.0.2.7", DEFAULTS), false);
  assert.equal(fromThisHost("192.0.2.7", { ...DEFAULTS, bind: "192.0.2.7" }), true);
});

test("discover ignores a pong sent straight to its port from a non-loopback address", async (t) => {
  // This host's own LAN address stands in for another host: the datagram arrives by unicast, not on
  // the loopback group, which is what the wildcard bind would otherwise let in.
  const lan = Object.values(networkInterfaces()).flat().find((i) => i?.family === "IPv4" && !i.internal)?.address;
  if (!lan) return t.skip("no non-loopback IPv4 address on this machine to send from");
  const forger = createSocket({ type: "udp4" });
  await new Promise((resolve) => forger.bind(0, lan, resolve));
  const forge = setInterval(() => forger.send(message("pong", "FORGED", undefined, { project_name: "Game" }), PORT, lan), 100);
  try {
    assert.deepEqual(await discover({ port: PORT, waitMs: 1200 }), []);
  } finally {
    clearInterval(forge);
    forger.close();
  }
});

test("discover finds an editor by its pong, and stops as soon as the wanted one answers", async () => {
  const editor = await fakeEditor();
  try {
    const started = Date.now();
    const nodes = await discover({ port: PORT, waitMs: 5000, until: (n) => n.projectName === "Game" });
    assert.ok(Date.now() - started < 3000, "returned early");
    assert.deepEqual(nodes, [{ nodeId: "FAKE-NODE", user: "u", machine: "m", engineVersion: "5.7.4", engineRoot: "C:/UE/Engine/", projectRoot: "D:/Game/", projectName: "Game" }]);
  } finally {
    editor.close();
  }
});

test("runCommand: the editor connects back, runs one command, and a result split across reads is read whole", async () => {
  const big = "x".repeat(50_000);
  const editor = await fakeEditor({ chunked: true, answer: (data) => ({ success: true, command: data.command, result: data.exec_mode, output: [{ type: "Info", output: big }] }) });
  try {
    const result = await runCommand("FAKE-NODE", "print(1)", { port: PORT, execMode: "EvaluateStatement", timeoutMs: 10_000 });
    assert.equal(result.success, true);
    assert.equal(result.result, "EvaluateStatement");
    assert.equal(result.output[0].output.length, 50_000);
    assert.ok(editor.seen.includes("open_connection"));
    await new Promise((r) => setTimeout(r, 100));
    assert.ok(editor.seen.includes("close_connection"), "the connection is closed afterwards");
  } finally {
    editor.close();
  }
});

test("runCommand gives up with EDITOR_TIMEOUT when no editor connects", async () => {
  await assert.rejects(runCommand("NOBODY", "1", { port: PORT, timeoutMs: 1500 }), (e) => e.code === "EDITOR_TIMEOUT");
});

test("an editor that answers half a message: a timeout, and the connection is dropped, not kept open", async () => {
  const editor = await fakeEditor({ partial: true, answer: () => ({ success: true, result: "", output: [] }) });
  try {
    await assert.rejects(runCommand("FAKE-NODE", "1", { port: PORT, timeoutMs: 1500 }), (e) => e.code === "EDITOR_TIMEOUT");
    await new Promise((r) => setTimeout(r, 200));
    assert.equal(editor.state.channelClosed, true);
  } finally {
    editor.close();
  }
});
