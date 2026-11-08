import { writeFile, rm } from "node:fs/promises";

// Installed before game scripts. A document load or an offscreen WebGL draw is
// not evidence that the player can see a game. Keep this probe in the disposable
// capture context only; the uploaded files remain byte-for-byte unchanged.
export function observeGame() {
  const state = window.__cadreFrame = { draws: 0, canvases: [], phase: null, error: null };
  const draw = context => {
    const canvas = context.canvas;
    if (!(canvas instanceof HTMLCanvasElement) || !canvas.isConnected) return;
    if (context.getParameter && (context.isContextLost() || context.getParameter(context.FRAMEBUFFER_BINDING))) return;
    state.draws++;
    if (!state.canvases.includes(canvas)) state.canvases.push(canvas);
  };
  for (const [type, methods] of [
    [window.CanvasRenderingContext2D, ["drawImage", "fillRect", "fillText", "strokeText", "fill", "stroke", "putImageData"]],
    [window.WebGLRenderingContext, ["drawArrays", "drawElements"]],
    [window.WebGL2RenderingContext, ["drawArrays", "drawElements", "drawArraysInstanced", "drawElementsInstanced", "drawRangeElements", "blitFramebuffer"]],
  ]) for (const method of methods) {
    if (!type?.prototype[method]) continue;
    const original = type.prototype[method];
    type.prototype[method] = function (...args) { const result = Reflect.apply(original, this, args); draw(this); return result; };
  }
  window.GearZeroLoading = { report(phase, _completed, _total, errorCode) {
    state.phase = phase;
    if (phase === "error") state.error = errorCode || "Game reported a loading error";
  } };
  window.addEventListener("message", event => {
    if (event.source === window && event.data?.type === "gz:load") {
      state.phase = event.data.phase;
      if (state.phase === "error") state.error = event.data.errorCode || "Game reported a loading error";
    }
  });
  window.addEventListener("error", event => { if (event.message) state.error = event.message; });
  window.addEventListener("unhandledrejection", event => { state.error = String(event.reason?.message || event.reason); });
}

export function inspectGame(kind) {
  const state = window.__cadreFrame;
  const visible = element => {
    const rect = element.getBoundingClientRect(), style = getComputedStyle(element);
    for (let parent = element; parent; parent = parent.parentElement) {
      if (Number(getComputedStyle(parent).opacity) === 0) return false;
    }
    return rect.width > 0 && rect.height > 0 && rect.bottom > 0 && rect.right > 0 && rect.top < innerHeight && rect.left < innerWidth && style.visibility !== "hidden" && style.display !== "none" && Number(style.opacity) > 0;
  };
  const large = element => { const r = element.getBoundingClientRect(); return visible(element) && Math.min(r.width, innerWidth) * Math.min(r.height, innerHeight) >= innerWidth * innerHeight * .2; };
  if (state?.error) return { error: state.error };
  const loadingText = /(?:\bloading\b|\binitializing\b|\bdownloading\b|please wait|加载|载入|読み込み|ローディング)/i;
  const errorText = /(?:failed to (?:load|fetch|start)|unable to (?:load|start)|webgl.*(?:unavailable|not supported)|uncaught|runtime error|加载失败|启动失败|发生错误)/i;
  const elements = [...document.querySelectorAll("body *")].filter(e => !["SCRIPT", "STYLE", "NOSCRIPT"].includes(e.tagName) && visible(e));
  const error = elements.find(e => e.children.length === 0 && errorText.test(e.textContent || ""));
  if (error) return { error: error.textContent.trim().slice(0, 200) };
  const loader = elements.find(e => e.getAttribute("aria-busy") === "true" || e.getAttribute("role") === "progressbar"
    || e.children.length === 0 && loadingText.test(e.textContent || "")
    || /(?:^|[-_])(?:loader|loading|spinner)(?:$|[-_])/i.test(`${e.id} ${e.className}`.replaceAll(" ", "-"))
    || kind === "godot" && ["status", "loading"].includes(e.id));
  if (loader) return { waiting: `Loading layer is still visible: ${(loader.textContent || loader.id).trim().slice(0, 120)}` };
  if (state?.phase && state.phase !== "ready" || document.querySelector('meta[name="gear-zero-loading"][content="1"]') && state?.phase !== "ready") return { waiting: `Game loading phase: ${state?.phase || "waiting for ready"}` };
  const start = elements.find(e => (e.tagName === "BUTTON" || e.getAttribute("role") === "button") && !e.disabled && (e.matches("#start, #play, #start-button, #play-button, [data-action=start]") || /^(?:start(?: game)?|play(?: now)?|begin|new game|开始(?:游戏)?|进入游戏|スタート|ゲーム開始)$/i.test((e.textContent || e.getAttribute("aria-label") || "").trim())));
  if (start) { start.setAttribute("data-cadre-start", "true"); return { start: true }; }
  const surfaces = state?.canvases.filter(large) || [];
  // DOM games have no draw call. Require an explicit game surface with content
  // and controls, or an opted-in ready signal, instead of accepting a random page.
  const dom = [...document.querySelectorAll("#game, [data-game]")].find(e => large(e) && e.querySelectorAll("*").length >= 4 && (state?.phase === "ready" || e.querySelector("button, [role=button], input")));
  if (!surfaces.length && !dom) return { waiting: "No visible rendered game surface could be confirmed" };
  const surface = surfaces[0] || dom;
  const rect = surface.getBoundingClientRect();
  const top = document.elementFromPoint(Math.max(0, Math.min(innerWidth - 1, rect.x + rect.width / 2)), Math.max(0, Math.min(innerHeight - 1, rect.y + rect.height / 2)));
  // A transparent HUD can receive pointer events without hiding the scene.
  // Only a large painted layer above the game is evidence of an opaque splash.
  for (let layer = top; layer && layer !== document.body && layer !== surface && !surface.contains(layer); layer = layer.parentElement) {
    const style = getComputedStyle(layer);
    const color = style.backgroundColor;
    const painted = style.backgroundImage !== "none" || /^(IMG|VIDEO|CANVAS)$/.test(layer.tagName)
      || color !== "transparent" && !/rgba\([^)]*,\s*0\)$/.test(color);
    if (large(layer) && painted && !state?.canvases.includes(layer)) return { waiting: "The game surface is covered by an overlay" };
  }
  return { ready: true };
}

export function validateFrame(bytes, PNG) {
  if (bytes.length > 8 * 1024 * 1024) throw new Error("Screenshot exceeds 8 MiB");
  if (bytes.length < 24 || bytes.readUInt32BE(16) !== 1280 || bytes.readUInt32BE(20) !== 720) throw new Error("Screenshot must be 1280 x 720 PNG");
  const png = PNG.sync.read(bytes, { checkCRC: true });
  if (png.width !== 1280 || png.height !== 720) throw new Error("Screenshot must be 1280 x 720 PNG");
  // Measure decoded pixels, not compressed byte size: flat artwork can be a
  // small PNG, while noise on a loader can be large. Readiness is checked above.
  const bins = new Map(); let visible = 0;
  for (let i = 0; i < png.data.length; i += 16) {
    if (png.data[i + 3] < 240) continue;
    visible++;
    const key = (png.data[i] >> 4) * 256 + (png.data[i + 1] >> 4) * 16 + (png.data[i + 2] >> 4);
    bins.set(key, (bins.get(key) || 0) + 1);
  }
  if (visible < 1280 * 720 / 8 || bins.size < 8 || Math.max(...bins.values()) / visible > .985) throw new Error("Screenshot is black, blank, or nearly a single color");
  return png;
}

export async function captureGamePage(page, url, target, PNG, { kind = "web", timeoutMs = 110000, settleMs = 1200 } = {}) {
  let timer, writing;
  let stopped = false, completed = false;
  let reason = "Game did not become ready";
  const failures = [];
  const origin = new URL(url).origin;
  // Optional cross-origin telemetry may fail in the isolated preview. Required
  // remote engines still have to render and pass the runtime/readiness probes.
  const required = request => new URL(request.url()).origin === origin
    && new URL(request.url()).pathname !== "/favicon.ico"
    && ["document", "script", "stylesheet", "image", "font", "fetch", "xhr"].includes(request.resourceType());
  const onFailure = request => { if (required(request) && request.failure()?.errorText !== "net::ERR_ABORTED") failures.push(`${request.resourceType()} failed: ${request.failure()?.errorText || request.url()}`); };
  const onResponse = response => { if (response.status() >= 400 && required(response.request())) failures.push(`HTTP ${response.status()}: ${new URL(response.url()).pathname}`); };
  let navigations = 0, rejectNavigation;
  const navigationLoop = new Promise((_, reject) => { rejectNavigation = reject; });
  // A capture may cross a language or start redirect. Eight document loads
  // is a broken launcher, not a game that needs another 110 seconds.
  const onRequest = request => { if (request.isNavigationRequest() && request.frame() === page.mainFrame() && ++navigations > 8) rejectNavigation(new Error("Game navigation loop: more than 8 document loads")); };
  page.on("requestfailed", onFailure); page.on("response", onResponse); page.on("request", onRequest);
  try {
    await Promise.race([
      navigationLoop,
      new Promise((_, reject) => { timer = setTimeout(() => { stopped = true; reject(new Error(`Screenshot timed out: ${reason}`)); }, timeoutMs); }),
      (async () => {
        await page.addInitScript(observeGame);
        await page.goto(url, { waitUntil: "domcontentloaded", timeout: timeoutMs });
        let stableSince = 0, started = false;
        while (true) {
          if (failures.length) throw new Error(failures[0]);
          const frame = await page.evaluate(inspectGame, kind);
          if (frame.error) throw new Error(`Game failed: ${frame.error}`);
          if (frame.start && !started) {
            await page.locator('[data-cadre-start="true"]').first().click({ timeout: 3000 });
            started = true; stableSince = 0;
          } else if (frame.ready) {
            stableSince ||= Date.now();
            if (Date.now() - stableSince >= settleMs) {
              const png = await page.screenshot({ type: "png", timeout: Math.min(timeoutMs, 10000) });
              validateFrame(png, PNG);
              const after = await page.evaluate(inspectGame, kind);
              if (failures.length || after.error) throw new Error(failures[0] || after.error);
              if (after.ready) {
                if (stopped) return;
                writing = writeFile(target, png);
                await writing;
                completed = !stopped;
                return;
              }
              stableSince = 0;
            }
          } else { stableSince = 0; reason = frame.waiting || "Start screen did not enter the game"; }
          await page.waitForTimeout(100);
        }
      })(),
    ]);
  } finally {
    stopped = true;
    clearTimeout(timer);
    page.off("requestfailed", onFailure); page.off("response", onResponse); page.off("request", onRequest);
    // Chromium acknowledges closing a page that is still navigating and then
    // does not close it: a launcher in a redirect loop kept page.close()
    // pending until the outer deadline. Refusing every further request ends
    // the loop, so the close completes.
    await page.route("**/*", route => route.abort().catch(() => {})).catch(() => {});
    // Also terminates evaluation after the total deadline rejects the race.
    await page.close().catch(() => {});
    await writing?.catch(() => {});
    if (!completed) await rm(target, { force: true });
  }
}
