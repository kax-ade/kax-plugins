import assert from 'node:assert/strict'
import { build } from 'esbuild'
import { fileURLToPath } from 'node:url'
const { chromium, webkit, expect } = await import(process.env.UI_STUDIO_PLAYWRIGHT_MODULE
  ?? new URL('../../../../../packages/client/node_modules/@playwright/test/index.mjs', import.meta.url).href)
const bundle = await build({ stdin: { contents: `
import {copyText} from './src/client/clipboard.ts';
// Prevent the test from changing the user's actual system clipboard.
document.addEventListener('copy', event => {
  document.body.dataset.copied = document.activeElement.value;
  event.preventDefault();
});
document.querySelector('button').onclick = async () => {
  try { await copyText('/project/.ui-studio/review'); document.querySelector('output').textContent = 'Copied'; }
  catch { document.querySelector('output').textContent = 'Copy failed'; }
};`, resolveDir: fileURLToPath(new URL('../../', import.meta.url)), loader: 'ts' }, bundle: true, write: false, platform: 'browser', format: 'iife' })
for (const browserType of [chromium, webkit]) {
const browser = await browserType.launch({ headless: true })
try {
  const page = await browser.newPage()
  await page.setContent('<iframe sandbox="allow-scripts" title="Opaque plugin"></iframe>')
  await page.locator('iframe').evaluate((frame, script) => { frame.srcdoc = '<button>Copy full path</button><output></output><script>' + script + '</script>' }, bundle.outputFiles[0].text)
  const frame = page.frameLocator('iframe')
  await frame.getByRole('button', { name: 'Copy full path' }).click()
  await expect(frame.locator('output')).toHaveText('Copied')
  assert.equal(await frame.locator('body').getAttribute('data-copied'), '/project/.ui-studio/review')
  assert.equal(await frame.locator('textarea').count(), 0)
  console.log(`${browserType.name()}: export path copy works in an opaque sandboxed frame; system clipboard untouched.`)
} finally { await browser.close() }

}
