import assert from "node:assert/strict";
import { test } from "node:test";
import { chromium } from "playwright-core";
import { measure, mimeType } from "./runner.mjs";
import { createServer } from "node:http";
function tracedChrome(commands) {
  let browser;
  return {
    get browser() {
      return browser;
    },
    async launch(options) {
      assert.equal(options.channel, "chrome");
      browser = await chromium.launch({
        ...options,
        channel: process.env.CADRE_PHONE_CHECK_TEST_CHANNEL ?? options.channel,
      });
      const make = browser.newContext.bind(browser);
      browser.newContext = async (config) => {
        commands.push({ method: "newContext", params: config });
        const context = await make(config),
          session = context.newCDPSession.bind(context);
        context.newCDPSession = async (page) => {
          const cdp = await session(page),
            send = cdp.send.bind(cdp);
          cdp.send = async (method, params) => {
            commands.push({ method, params });
            return send(method, params);
          };
          return cdp;
        };
        return context;
      };
      return browser;
    },
  };
}

const game = `<!doctype html><canvas id="game" width="844" height="390"></canvas><script>let n=0;const c=game.getContext('2d');function frame(){c.fillStyle=n++%2?'#294f8f':'#824144';c.fillRect(0,0,844,390);requestAnimationFrame(frame)}requestAnimationFrame(frame);fetch('https://example.com/private').catch(()=>{});setTimeout(()=>console.error('measured fixture error'),300);</script>`;
test("serves WebM assets with the browser video MIME type", () => {
  assert.equal(mimeType("media/gameplay.webm"), "video/webm");
  assert.equal(mimeType("media/unknown.bin"), "application/octet-stream");
});
const frozen = {
  revision: "a".repeat(64),
  directory: "dist",
  entry: "index.html",
  bytes: game.length,
  files: new Map([["index.html", Buffer.from(game)]]),
};
test("real headless Chrome runs 4x throttle with phone viewport, samples its own page, records errors and closes", async () => {
  const commands = [],
    chrome = tracedChrome(commands);
  const report = await measure(
    chrome,
    frozen,
    { id: "real-test", durationMs: 2000 },
    new AbortController().signal,
  );
  assert.ok(
    commands.some(
      (c) =>
        c.method === "Emulation.setCPUThrottlingRate" && c.params.rate === 4,
    ),
  );
  assert.ok(
    commands.some(
      (c) =>
        c.method === "newContext" &&
        c.params.viewport.width === 844 &&
        c.params.viewport.height === 390 &&
        c.params.serviceWorkers === "block",
    ),
  );
  assert.equal(chrome.browser.isConnected(), false);
  assert.equal(report.evidence, "desktop-chromium-simulation");
  assert.equal(report.slowdown, 4);
  assert.equal(report.samples.length, 2);
  assert.ok(report.samples.every((s) => s.frames > 0));
  assert.ok(report.workload.busyShare >= 0);
  assert.ok(report.heap.peakBytes > 0);
  assert.ok(report.errors.some((e) => e.includes("measured fixture error")));
  assert.match(report.chrome, /\d/);
  assert.equal(report.complete, true);
});
test("no game animation callbacks stay unmeasured; Chrome observer does not invent FPS", async () => {
  const html = "<h1>Static page</h1>";
  const report = await measure(
    tracedChrome([]),
    { ...frozen, files: new Map([["index.html", Buffer.from(html)]]) },
    { id: "static", durationMs: 1000 },
    new AbortController().signal,
  );
  assert.equal(report.cadence.level, "unknown");
  assert.equal(report.cadence.fps, null);
});
test("cancelling an actual Chrome check closes its process and rejects rather than publishing completion", async () => {
  const controller = new AbortController();
  setTimeout(() => controller.abort(), 600);
  await assert.rejects(
    measure(
      tracedChrome([]),
      frozen,
      { id: "cancel", durationMs: 15000 },
      controller.signal,
    ),
    { code: "CANCELLED" },
  );
});

test("a game cannot load another origin or connect a WebSocket outside the frozen export", async () => {
  let requests = 0;
  const server = createServer((req, res) => {
    requests++;
    res.end("not a game asset");
  });
  server.on("upgrade", (req) => {
    requests++;
    req.socket.destroy();
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  try {
    const port = server.address().port,
      html = `<script>fetch('http://127.0.0.1:${port}/private').catch(()=>{});try{new WebSocket('ws://127.0.0.1:${port}/socket')}catch{}</script>`;
    await measure(
      tracedChrome([]),
      { ...frozen, files: new Map([["index.html", Buffer.from(html)]]) },
      { id: "network", durationMs: 1000 },
      new AbortController().signal,
    );
    assert.equal(requests, 0);
  } finally {
    server.closeAllConnections();
    await new Promise((resolve) => server.close(resolve));
  }
});
