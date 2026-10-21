/**
 * Unreal's **Python Remote Execution** protocol, the client half -- what the engine's own
 * `PythonScriptPlugin/Content/Python/remote_execution.py` speaks, in Node.
 *
 * - Discovery is UDP multicast (239.0.0.1:6766 by default, TTL 0 so it never leaves the host): a
 *   `ping` from us, a `pong` from every editor that has remote execution on, carrying its user,
 *   machine, engine and project.
 * - A command goes over TCP, and **the editor connects to us**: we listen, multicast an
 *   `open_connection` naming our address and the editor's node id, accept, send one `command`, read
 *   one `command_result`, and say `close_connection`.
 *
 * Every message is one JSON object `{version: 1, magic: "ue_py", type, source, dest?, data?}`. There
 * is no framing: the editor reads whatever is pending on a tick and parses it as one message, so a
 * command is kept small -- the work itself travels in files -- and a result is read until it parses.
 */
import { randomUUID } from "node:crypto";
import { createSocket } from "node:dgram";
import { createServer } from "node:net";

export const DEFAULTS = { group: "239.0.0.1", port: 6766, bind: "127.0.0.1", ttl: 0 };
const VERSION = 1;
const MAGIC = "ue_py";

export const message = (type, source, dest, data) => JSON.stringify({ version: VERSION, magic: MAGIC, type, source, ...(dest ? { dest } : {}), ...(data ? { data } : {}) });

/** A message, or undefined for anything that is not one of the protocol's. */
export function parseMessage(text) {
  try {
    const m = JSON.parse(text);
    return m && m.version === VERSION && m.magic === MAGIC && typeof m.type === "string" && typeof m.source === "string" ? m : undefined;
  } catch {
    return undefined;
  }
}

/**
 * The address a discovery socket binds. Linux and macOS deliver a multicast datagram only to a socket
 * bound to the group or to the wildcard, so one bound to `127.0.0.1` hears nothing; and a socket bound
 * to the group sends from it, which the loopback drops. So POSIX binds the wildcard, as the engine's
 * own client does -- membership and the multicast interface stay on `options.bind`, and with TTL 0 the
 * group never leaves the host. Windows delivers by membership and binds the interface.
 */
export const groupBindAddress = (options, platform = process.platform) => (platform === "win32" ? options.bind : "0.0.0.0");

/**
 * Whether a datagram came from this host. The wildcard bind lets unicast from any host that can reach
 * the port in too, and a forged `pong` would list an editor that is not there or end a discovery
 * early; the group itself is loopback-only (TTL 0, membership on `options.bind`), so anything else is
 * dropped.
 */
export const fromThisHost = (address, options) => address === options.bind || address.startsWith("127.");

/** A UDP socket on the discovery group, as the engine's own client sets one up. */
async function groupSocket(options, onMessage) {
  const socket = createSocket({ type: "udp4", reuseAddr: true });
  socket.on("message", (bytes, rinfo) => {
    if (!fromThisHost(rinfo.address, options)) return;
    const m = parseMessage(bytes.toString("utf8"));
    if (m) onMessage(m);
  });
  try {
    await new Promise((resolve, reject) => {
      socket.once("error", reject);
      socket.bind(options.port, groupBindAddress(options), () => { socket.off("error", reject); resolve(); });
    });
    socket.setMulticastLoopback(true);
    socket.setMulticastTTL(options.ttl);
    socket.setMulticastInterface(options.bind);
    socket.addMembership(options.group, options.bind);
  } catch (error) {
    // A socket half set up (bound, but no membership on an interface that went away) is closed,
    // not left holding the port for the life of the service.
    try { socket.close(); } catch { /* never bound */ }
    throw error;
  }
  return socket;
}

/**
 * The editors answering on this host: `[{ nodeId, user, machine, engineVersion, engineRoot,
 * projectRoot, projectName }]`, after listening for `waitMs` -- or sooner, as soon as a node satisfies
 * `until`.
 */
export async function discover({ waitMs = 1500, until, ...overrides } = {}) {
  const options = { ...DEFAULTS, ...overrides };
  const self = randomUUID();
  const nodes = new Map();
  let early;
  const found = new Promise((resolve) => { early = resolve; });
  const socket = await groupSocket(options, (m) => {
    if (m.type !== "pong" || m.source === self || (m.dest && m.dest !== self)) return;
    const d = m.data ?? {};
    nodes.set(m.source, {
      nodeId: m.source, user: d.user, machine: d.machine, engineVersion: d.engine_version,
      engineRoot: d.engine_root, projectRoot: d.project_root, projectName: d.project_name,
    });
    if (until && until(nodes.get(m.source))) early();
  });
  const ping = () => socket.send(message("ping", self), options.port, options.group);
  try {
    ping();
    const timer = setInterval(ping, 500);
    let wait;
    await Promise.race([found, new Promise((resolve) => { wait = setTimeout(resolve, waitMs); })]);
    clearTimeout(wait);
    clearInterval(timer);
  } finally {
    socket.close();
  }
  return [...nodes.values()];
}

/**
 * Run `command` (Python) in the editor `nodeId`; resolves to `{ success, result, output }`, where
 * output is the editor's `[{ type, output }]` log lines the command printed. `execMode` is the
 * engine's: `ExecuteFile` (a script, the default), `ExecuteStatement` or `EvaluateStatement`.
 */
export async function runCommand(nodeId, command, { execMode = "ExecuteFile", timeoutMs = 30_000, ...overrides } = {}) {
  const options = { ...DEFAULTS, ...overrides };
  const self = randomUUID();
  const udp = await groupSocket(options, () => {});
  const server = createServer();
  try {
    await new Promise((resolve, reject) => {
      server.once("error", reject);
      server.listen(0, options.bind, () => { server.off("error", reject); resolve(); });
    });
  } catch (error) {
    udp.close();
    throw error;
  }
  const { port } = server.address();
  const broadcast = (type, data) => udp.send(message(type, self, nodeId, data), options.port, options.group);
  let opener;
  let deadline;
  let channel;
  try {
    return await new Promise((resolve, reject) => {
      deadline = setTimeout(() => reject(Object.assign(new Error(`The editor did not answer within ${Math.round(timeoutMs / 1000)} s.`), { code: "EDITOR_TIMEOUT" })), timeoutMs);
      server.once("connection", (accepted) => {
        channel = accepted;
        clearInterval(opener);
        let received = "";
        channel.setEncoding("utf8");
        channel.on("data", (chunk) => {
          received += chunk;
          const m = parseMessage(received);
          if (!m) return; // not all of it yet
          if (m.type !== "command_result" || (m.dest && m.dest !== self)) return reject(new Error(`The editor answered with "${m.type}".`));
          channel.end();
          resolve({ success: Boolean(m.data?.success), result: m.data?.result ?? "", output: m.data?.output ?? [] });
        });
        channel.on("error", reject);
        channel.write(message("command", self, nodeId, { command, unattended: true, exec_mode: execMode }));
      });
      broadcast("open_connection", { command_ip: options.bind, command_port: port });
      // The editor reads its socket on a tick; one slow tick should not lose the request.
      opener = setInterval(() => broadcast("open_connection", { command_ip: options.bind, command_port: port }), 1000);
    });
  } finally {
    clearInterval(opener);
    clearTimeout(deadline);
    // An editor that connected but never answered whole would hold this socket -- and the service
    // that owns it -- open for good.
    channel?.destroy();
    try { broadcast("close_connection"); } catch { /* the socket may already be gone */ }
    await new Promise((resolve) => setTimeout(resolve, 50));
    udp.close();
    server.close();
  }
}
