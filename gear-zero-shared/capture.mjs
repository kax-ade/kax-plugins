import { captureGamePage } from "./capture-page.mjs";
// One-shot capture worker. Rust owns its timeout, process group and operation directory.
// Same 1280 x 720 Playwright capture sequence as Gear Zero's cloud screenshot worker.
import { createServer } from "node:http";
import { readFile, realpath, stat, writeFile, rm } from "node:fs/promises";
import { resolve, sep, extname, dirname } from "node:path";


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

export async function runCapture(chromium, PNG, root, target, endpoint, kind = "web", languageCheck = false) {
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
      let content;
      try { content = JSON.parse(await readFile(resolve(dirname(root), "language-input.json"), "utf8")); }
      catch (error) { if (error.code !== "ENOENT") throw error; }
      if (content) {
        const extraEntryExists = await stat(resolve(root, "en/index.html")).then(s => s.isFile(), () => false);
        const entry = content.language === "en" ? "index.html"
          : content.englishEntry === "none" ? null
          : content.englishEntry === "auto" ? extraEntryExists ? "en/index.html" : content.supportedLanguages?.includes("en") ? "index.html" : null
          : content.englishEntry;
        const report = { read: false, entry, extraEntryExists, rendition: content.language !== "en" && entry === "en/index.html", ready: false };
        if (entry) {
          try {
            if (entry === "en/index.html" && !extraEntryExists) throw new Error("Declared en/index.html is missing from the frozen build");
            const context = await browser.newContext({ locale: "zh-CN", viewport: { width: 1280, height: 720 }, deviceScaleFactor: 1 });
            const page = await context.newPage();
            await page.addInitScript(watchLanguageReads);
            // The same readiness, resource and pixel checks used by the upload
            // screenshot validate actual JS/WASM/PCK loads and redirect loops.
            await captureGamePage(page, `http://127.0.0.1:${server.address().port}/${entry}?lang=en`, target + ".png", PNG, { kind, timeoutMs: 95000 });
            report.ready = true;
          } catch (error) { report.error = error.message; }
        }
        await writeFile(target, JSON.stringify(report));
        return;
      }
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
    await rm(target, { force: true });
    const context = await browser.newContext({ viewport: { width: 1280, height: 720 }, deviceScaleFactor: 1 });
    const page = await context.newPage();
    await captureGamePage(page, `http://127.0.0.1:${server.address().port}/`, target, PNG, { kind });
  } finally {
    try { await browser?.close(); } finally {
      server.closeAllConnections();
      await new Promise(ok => server.close(ok));
    }
  }
}
