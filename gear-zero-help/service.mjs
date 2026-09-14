// One-shot capture worker. Rust owns its timeout, process group and operation directory.
// Same 1280 x 720 Playwright capture sequence as Gear Zero's cloud screenshot worker.
import { chromium } from "playwright-core";
import { createServer } from "node:http";
import { readFile, realpath, stat, writeFile } from "node:fs/promises";
import { resolve, sep, extname } from "node:path";
import { pathToFileURL } from "node:url";

// Observe an actual read of the current document's incoming parameter, not
// declarations, source strings or the language the loading page happens to use.
// ponytail: only observes URLSearchParams.get; add other parsers when a game needs them.
export function watchLanguageReads() {
  const get = URLSearchParams.prototype.get;
  window.__gearZeroLangRead = false;
  URLSearchParams.prototype.get = function (key) {
    const value = Reflect.apply(get, this, [key]);
    if (key === "lang" && value === "en" && this.toString() === new URLSearchParams(location.search).toString()) {
      window.__gearZeroLangRead = true;
    }
    return value;
  };
}

export async function capture(root, target, endpoint, kind = "web", languageCheck = false) {
  root = await realpath(root);
  const mime = { ".html": "text/html", ".js": "text/javascript", ".mjs": "text/javascript", ".css": "text/css", ".wasm": "application/wasm", ".png": "image/png", ".jpg": "image/jpeg", ".svg": "image/svg+xml", ".json": "application/json" };
  const server = createServer(async (req, res) => {
    try {
      const pathname = decodeURIComponent(new URL(req.url, "http://localhost").pathname);
      const file = await realpath(resolve(root, `.${pathname === "/" ? "/index.html" : pathname}`));
      if (!file.startsWith(root + sep) || !(await stat(file)).isFile()) throw new Error("outside build");
      res.writeHead(200, { "Content-Type": mime[extname(file)] ?? "application/octet-stream", "Cross-Origin-Opener-Policy": "same-origin", "Cross-Origin-Embedder-Policy": "require-corp", "Cache-Control": "no-store" });
      res.end(await readFile(file));
    } catch { res.writeHead(404); res.end(); }
  });
  let browser;
  try {
    await new Promise((ok, no) => { server.once("error", no); server.listen(0, "127.0.0.1", ok); });
    // An ephemeral context never opens or changes the person's Chrome profile.
    browser = await chromium.connectOverCDP(endpoint, { timeout: 15000 });
    if (languageCheck) {
      const context = await browser.newContext({ locale: "zh-CN" });
      const page = await context.newPage();
      await page.addInitScript(watchLanguageReads);
      await page.goto(`http://127.0.0.1:${server.address().port}/?lang=en`, { waitUntil: "domcontentloaded", timeout: 30000 });
      let read = false;
      try {
        await page.waitForFunction(() => window.__gearZeroLangRead === true, null, { timeout: 15000 });
        read = true;
      } catch (error) { if (error.name !== "TimeoutError") throw error; }
      await writeFile(target, JSON.stringify({ read }));
      return;
    }
    const context = await browser.newContext({ viewport: { width: 1280, height: 720 }, deviceScaleFactor: 1 });
    const page = await context.newPage();
    await page.goto(`http://127.0.0.1:${server.address().port}/`, { waitUntil: "load", timeout: 90000 });
    // Godot's standard status overlay and the custom Pond shell stay visible until ready.
    for (const selector of kind === "godot" ? ["#loading", "#status"] : []) {
      if (await page.locator(selector).count()) await page.locator(selector).waitFor({ state: "hidden", timeout: 90000 });
    }
    await page.waitForTimeout(4000);
    await page.mouse.click(640, 360);
    await page.keyboard.press("Enter");
    await page.keyboard.press("Space");
    await page.waitForTimeout(5000);
    const png = await page.screenshot({ type: "png" });
    if (png.length < 30000) throw new Error("The game frame is blank or has not finished rendering");
    await writeFile(target, png);
  } finally {
    try { await browser?.close(); } finally {
      server.closeAllConnections();
      await new Promise(ok => server.close(ok));
    }
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  capture(process.argv[2], process.argv[3], process.argv[4], process.argv[5], process.argv[6] === "language-check").catch(error => { console.error(error.message); process.exitCode = 1; });
}
