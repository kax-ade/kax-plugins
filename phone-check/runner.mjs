import { randomUUID } from "node:crypto";
import { extname } from "node:path";
import { summarize } from "./report.mjs";
const MIME = {
  ".html": "text/html",
  ".htm": "text/html",
  ".js": "text/javascript",
  ".mjs": "text/javascript",
  ".css": "text/css",
  ".json": "application/json",
  ".wasm": "application/wasm",
  ".svg": "image/svg+xml",
  ".png": "image/png",
  ".jpg": "image/jpeg",
  ".webp": "image/webp",
  ".woff2": "font/woff2",
  ".mp3": "audio/mpeg",
  ".ogg": "audio/ogg",
  ".mp4": "video/mp4",
  ".webm": "video/webm",
};
export function mimeType(path) {
  return MIME[extname(path)] ?? "application/octet-stream";
}
export function installProbe() {
  const original = window.requestAnimationFrame.bind(window);
  let frames = 0,
    last = null,
    longest = 0,
    seen = false,
    lost = 0;
  window.requestAnimationFrame = (callback) =>
    original((at) => {
      if (at !== last) {
        if (last !== null) longest = Math.max(longest, at - last);
        last = at;
        frames++;
        seen = true;
      }
      return callback(at);
    });
  document.addEventListener("webglcontextlost", () => lost++, true);
  for (const name of [
    "RTCPeerConnection",
    "webkitRTCPeerConnection",
    "WebTransport",
    "open",
  ])
    Object.defineProperty(window, name, {
      value: undefined,
      writable: false,
      configurable: false,
    });
  const read = () => {
    const out = {
      frames: seen ? frames : null,
      longestMs: seen
        ? Math.max(longest, last === null ? 0 : performance.now() - last)
        : null,
      contextLost: lost,
    };
    frames = 0;
    longest = 0;
    return out;
  };
  Object.defineProperty(window, "__cadrePhoneRead", {
    value: read,
    writable: false,
    configurable: false,
  });
}
export async function measure(chromium, frozen, options, signal) {
  let browser, context;
  const errors = [];
  let crashed = false;
  const run = {
    id: options.id ?? randomUUID(),
    revision: frozen.revision,
    source: {
      directory: frozen.directory,
      entry: frozen.entry,
      files: frozen.files.size,
      bytes: frozen.bytes,
    },
    startedAt: Date.now(),
    viewport: { width: 844, height: 390 },
    slowdown: 4,
    seed: 7,
    durationMs: options.durationMs,
    complete: false,
    errors,
    samples: [],
    contextLost: 0,
    crashed: false,
  };
  const timeout = AbortSignal.timeout(options.durationMs + 45000);
  const abort = () => {
    void browser?.close().catch(() => {});
  };
  signal?.addEventListener("abort", abort, { once: true });
  timeout.addEventListener("abort", abort, { once: true });
  const alive = () => {
    signal?.throwIfAborted();
    timeout.throwIfAborted();
  };
  try {
    alive();
    browser = await chromium.launch({
      channel: "chrome",
      headless: true,
      timeout: 15000,
      args: [
        "--disable-background-timer-throttling",
        "--disable-renderer-backgrounding",
        "--disable-backgrounding-occluded-windows",
        "--force-webrtc-ip-handling-policy=disable_non_proxied_udp",
      ],
    });
    alive();
    run.chrome = browser.version();
    context = await browser.newContext({
      viewport: run.viewport,
      deviceScaleFactor: 1,
      isMobile: true,
      hasTouch: true,
      serviceWorkers: "block",
      acceptDownloads: false,
    });
    const origin = "https://cadre-phone-check.invalid";
    await context.route("**/*", async (route) => {
      let url;
      try {
        url = new URL(route.request().url());
      } catch {
        return route.abort();
      }
      if (
        url.origin !== origin ||
        !["GET", "HEAD"].includes(route.request().method())
      )
        return route.abort();
      let path;
      try {
        path = decodeURIComponent(url.pathname).slice(1);
      } catch {
        return route.abort();
      }
      const bytes = frozen.files.get(path);
      if (!bytes) return route.fulfill({ status: 404, body: "" });
      return route.fulfill({
        status: 200,
        body: bytes,
        contentType: mimeType(path),
        headers: {
          "Content-Security-Policy":
            "default-src 'self' data: blob:; script-src 'self' 'unsafe-inline' 'unsafe-eval' blob:; connect-src 'self'; frame-src 'none'; worker-src 'none'; object-src 'none'; base-uri 'self'; form-action 'none'",
          "Cross-Origin-Opener-Policy": "same-origin",
          "Cross-Origin-Embedder-Policy": "require-corp",
          "Cache-Control": "no-store",
        },
      });
    });
    const page = await context.newPage();
    page.on("pageerror", (error) => {
      if (errors.length < 20) errors.push(String(error.message).slice(0, 500));
    });
    page.on("crash", () => {
      crashed = true;
    });
    page.on("console", (message) => {
      if (message.type() === "error" && errors.length < 20)
        errors.push(message.text().slice(0, 500));
    });
    page.on("popup", (popup) => {
      void popup.close();
    });
    await page.addInitScript(installProbe);
    const cdp = await context.newCDPSession(page);
    await cdp.send("Performance.enable");
    await cdp.send("Emulation.setCPUThrottlingRate", { rate: 4 });
    await page.goto(`${origin}/${frozen.entry}`, {
      waitUntil: "load",
      timeout: 25000,
    });
    alive();
    const metric = async () => {
      const { metrics } = await cdp.send("Performance.getMetrics");
      return metrics.find((m) => m.name === "TaskDuration")?.value ?? null;
    };
    let previous = await metric(),
      previousAt = performance.now();
    const start = previousAt;
    await page.evaluate(() => window.__cadrePhoneRead());
    const steps = Math.ceil(options.durationMs / 1000);
    for (let step = 0; step < steps; step++) {
      alive();
      // Fixed, documented path through the opening. No claim that all game scenes were exercised.
      if (step === 0) await page.keyboard.press("Enter");
      if (step % 5 === 0) await page.mouse.click(422, 195);
      if (step % 5 === 2) await page.keyboard.press("Space");
      if (step % 5 === 3) {
        await page.keyboard.down("ArrowRight");
        await page.waitForTimeout(100);
        await page.keyboard.up("ArrowRight");
      }
      const due = start + Math.min((step + 1) * 1000, options.durationMs);
      await page.waitForTimeout(Math.max(0, due - performance.now()));
      alive();
      const [reading, worked, heap] = await Promise.all([
        page.evaluate(() => window.__cadrePhoneRead()),
        metric(),
        cdp.send("Runtime.getHeapUsage").catch(() => null),
      ]);
      const now = performance.now(),
        spanMs = now - previousAt;
      let busy = null;
      if (worked !== null && previous !== null && worked >= previous)
        busy = Math.min(1, ((worked - previous) * 1000) / spanMs);
      run.samples.push({
        atMs: now - start,
        spanMs,
        frames: reading.frames,
        longestMs: reading.longestMs,
        busy,
        heapBytes: heap?.usedSize ?? null,
      });
      run.contextLost = reading.contextLost;
      previous = worked;
      previousAt = now;
    }
    run.actualDurationMs = performance.now() - start;
    run.crashed = crashed;
    run.complete = true;
    alive();
    return summarize(run);
  } catch (error) {
    if (signal?.aborted)
      throw Object.assign(new Error("The check was cancelled."), {
        code: "CANCELLED",
      });
    if (crashed) {
      run.crashed = true;
      run.problem = "browser-crashed";
      return summarize(run);
    }
    if (timeout.aborted)
      throw Object.assign(new Error("The check exceeded its time budget."), {
        code: "TIMED_OUT",
      });
    throw error;
  } finally {
    signal?.removeEventListener("abort", abort);
    timeout.removeEventListener("abort", abort);
    await context?.close().catch(() => {});
    await browser?.close().catch(() => {});
  }
}
