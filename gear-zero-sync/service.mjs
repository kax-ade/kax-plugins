// Both plugins ship their own dependencies; neither requires the other to be enabled.
import { chromium } from "playwright-core";
import { PNG } from "pngjs";
import { pathToFileURL } from "node:url";
import { runCapture, watchLanguageReads } from "../gear-zero-shared/capture.mjs";
export { watchLanguageReads };
export const capture = (...args) => runCapture(chromium, PNG, ...args);
if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  capture(process.argv[2], process.argv[3], process.argv[4], process.argv[5], process.argv[6] === "language-check").catch(error => { console.error(error.message); process.exitCode = 1; });
}
