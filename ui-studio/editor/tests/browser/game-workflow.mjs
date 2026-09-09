// Real browser + real plugin host + real Godot. Only the transport is local HTTP.
import assert from 'node:assert/strict'
import { cp, mkdir, mkdtemp, readFile, readdir, rm, writeFile } from 'node:fs/promises'
import { createServer } from 'node:http'
import os from 'node:os'
import path from 'node:path'
import { fileURLToPath } from 'node:url'
import { build } from 'esbuild'
import { PNG } from 'pngjs'
import { apply } from '../../lib/index.js'

const { chromium, expect } = await import(process.env.UI_STUDIO_PLAYWRIGHT_MODULE
  ?? new URL('../../../../../packages/client/node_modules/@playwright/test/index.mjs', import.meta.url).href)
const workspace = process.env.UI_STUDIO_GAME_WORKSPACE
if (!workspace) throw new Error('Set UI_STUDIO_GAME_WORKSPACE to the godot-games directory.')
const root = fileURLToPath(new URL('../../', import.meta.url))
const scratch = await mkdtemp(path.join(os.tmpdir(), 'ui-studio-game-qa-'))
const evidence = process.env.UI_STUDIO_EVIDENCE ?? path.join(scratch, 'evidence')
await mkdir(evidence, { recursive: true })
const games = ['tiny-legion', 'pond-kitchen', 'bus-jam'].filter(game => !process.env.UI_STUDIO_GAME_FILTER || game === process.env.UI_STUDIO_GAME_FILTER)
assert.ok(games.length, 'UI_STUDIO_GAME_FILTER must name a supported game')
for (const game of games) await cp(path.join(workspace, game), path.join(scratch, game), {
  recursive: true,
  filter: source => !['artifacts', 'build', '.ui-studio', '.git', 'node_modules', 'exports'].includes(path.basename(source)),
})
let handler
const dispose = apply({
  connection: { rpc: { handle: (_channel, callback) => { handler = callback } } },
  agents: { get: () => undefined },
  workspaceRegistry: { get: () => ({ path: scratch }) },
})
const app = `import React from 'react'; import { createRoot } from 'react-dom/client';
import { AssetStudio } from './src/client/AssetStudio.tsx'; import { styles } from './src/client/styles.ts';
document.head.appendChild(Object.assign(document.createElement('style'), { textContent: styles }));
const call = async (endpoint, payload = {}, signal) => {
 const response = await fetch('/rpc', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ endpoint, payload }), signal });
 return response.json();
};
createRoot(document.getElementById('root')).render(<AssetStudio scopeKey="qa" call={call} queueAgentMessage={() => { throw new Error('QA never sends agent messages') }} useInput={selector => selector({draft:'',imageIds:[]})} />);`
const bundle = await build({ stdin: { contents: app, loader: 'tsx', resolveDir: root }, bundle: true, write: false, platform: 'browser' })
const server = createServer(async (request, response) => {
  try {
    if (request.url === '/rpc' && request.method === 'POST') {
      const chunks = []
      for await (const chunk of request) chunks.push(chunk)
      const { endpoint, payload } = JSON.parse(Buffer.concat(chunks).toString())
      const result = await handler(endpoint, { ...payload, workspaceId: 'qa' }, new AbortController().signal)
      if (!result.ok) console.error(endpoint, JSON.stringify(result.error))
      response.setHeader('Content-Type', 'application/json'); response.end(JSON.stringify(result)); return
    }
    response.setHeader('Content-Type', request.url === '/app.js' ? 'text/javascript' : 'text/html')
    response.end(request.url === '/app.js' ? bundle.outputFiles[0].text : '<style>html,body,#root{margin:0;width:100%;height:100%}</style><body data-ds-dark-theme><div id="root" class="gac-project-body"></div><script src="/app.js"></script>')
  } catch (error) { response.statusCode = 500; response.end(String(error)) }
})
await new Promise(resolve => server.listen(0, '127.0.0.1', resolve))
const browser = await chromium.launch({ headless: true })
const report = []
try {
  for (const game of games) {
    const page = await browser.newPage({ viewport: { width: 1440, height: 900 } })
    const errors = []
    page.on('pageerror', error => errors.push(error.message))
    page.on('dialog', dialog => dialog.accept(`${game} QA layout`))
    await page.goto(`http://127.0.0.1:${server.address().port}`)
    await expect.poll(async () => page.getByLabel('Godot project').locator('option').count()).toBe(games.length + 1)
    const metadata = JSON.parse(await readFile(path.join(scratch, game, '.ui-studio', 'project.json'), 'utf8'))
    await page.getByLabel('Godot project').selectOption(metadata.projectId)
    await expect(page.getByRole('button', { name: 'Create layout', exact: true })).toBeVisible({ timeout: 60_000 })
    await page.screenshot({ path: path.join(evidence, `${game}-start.png`) })
    await page.getByRole('button', { name: 'Create layout', exact: true }).click()
    await expect(page.locator('.gac-asset-card').first()).toBeVisible({ timeout: 30_000 })
    // Real catalog cards advertise source extensions in their title.
    const asset = page.locator('.gac-asset-card[title*=".png"]').first()
    await asset.dblclick()
    await expect(page.locator('.gac-design-element.is-selected')).toHaveCount(1)
    await page.getByRole('spinbutton', { name: 'X', exact: true }).fill('120')
    await page.getByRole('button', { name: 'Button', exact: true }).click()
    await expect(page.locator('input[value="确认"]')).toBeVisible()
    await expect(page.locator('.gac-save-state')).toHaveText('Autosaved', { timeout: 30_000 })
    await expect.poll(() => page.locator('.gac-design-element img').evaluateAll(images => images.length > 0 && images.every(image => image.complete && image.naturalWidth > 0)), { timeout: 30_000 }).toBe(true)
    await page.screenshot({ path: path.join(evidence, `${game}-assets-edited.png`) })
    await page.getByRole('button', { name: 'Change page', exact: true }).click()
    await page.getByLabel('Scene to open').selectOption('main.tscn')
    await expect(page.getByRole('button', { name: 'Capture layout', exact: true })).toBeDisabled()
    await page.getByRole('checkbox', { name: 'I trust this game and allow its scripts to run for capture' }).check()
    await page.getByLabel('Capture delay').fill('5')
    await page.getByRole('button', { name: 'Capture layout', exact: true }).click()
    await expect(page.getByRole('img', { name: 'Godot scene preview' })).toBeVisible({ timeout: 120_000 })
    await expect(page.getByRole('status').filter({ hasText: 'Runtime snapshot' })).toBeVisible()
    const preview = PNG.sync.read(Buffer.from(await page.getByRole('img', { name: 'Godot scene preview' }).getAttribute('src').then(value => value.split(',')[1]), 'base64'))
    const colors = new Set()
    for (let i = 0; i < preview.data.length; i += 64) colors.add(preview.data.subarray(i, i + 3).toString('hex'))
    assert.ok(colors.size > 100, 'The reopened capture must contain game artwork, not a blank preview')
    let nativeButtonEdited = false
    let changedPixels = 0
    if (game === 'pond-kitchen') {
      await expect(page.getByRole('status', { name: 'Runtime snapshot' })).toContainText('1 transparent input region')
    }
    if (game === 'bus-jam') {
      // Edit an existing, visibly rendered native button from the real game.
      await page.screenshot({ path: path.join(evidence, `${game}-native-before.png`) })
      await page.getByRole('complementary', { name: 'Scene tree' }).getByRole('button').filter({ hasText: 'Button · 关卡' }).click()
      const x = page.getByRole('spinbutton', { name: 'X', exact: true })
      await x.fill('438'); await x.press('Enter')
      const y = page.getByRole('spinbutton', { name: 'Y', exact: true })
      await y.fill('161'); await y.press('Enter')
      await page.screenshot({ path: path.join(evidence, `${game}-native-positioned.png`) })
      await page.getByRole('textbox', { name: 'Text', exact: true }).fill('TEST')
      await page.getByRole('textbox', { name: 'Text', exact: true }).blur()
      await expect(page.getByRole('complementary', { name: 'Scene tree' })).toContainText('Button · TEST', { timeout: 60_000 })
      await expect(page.locator('.gac-save-state')).toContainText('Autosaved', { timeout: 30_000 })
      const after = PNG.sync.read(Buffer.from((await page.getByRole('img', { name: 'Godot scene preview' }).getAttribute('src')).split(',')[1], 'base64'))
      for (let i = 0; i < preview.data.length; i += 4) {
        if (Math.abs(preview.data[i] - after.data[i]) + Math.abs(preview.data[i + 1] - after.data[i + 1]) + Math.abs(preview.data[i + 2] - after.data[i + 2]) > 12) {
          const px = i / 4 % preview.width, py = Math.floor(i / 4 / preview.width)
          assert.ok((px >= 536 && px <= 605 && py >= 39 && py <= 86) || (px >= 436 && px <= 515 && py >= 159 && py <= 206), 'Only the old and new button regions should change')
          changedPixels += 1
        }
      }
      assert.ok(changedPixels > 1000, 'Moving the captured button must change visible pixels')
      nativeButtonEdited = true
      await writeFile(path.join(evidence, `${game}-native-before-preview.png`), PNG.sync.write(preview))
      await writeFile(path.join(evidence, `${game}-native-after-preview.png`), PNG.sync.write(after))
    }
    await page.getByRole('button', { name: 'Export change package', exact: true }).click()
    await expect(page.getByRole('status', { name: 'Export result' })).toBeVisible({ timeout: 90_000 })
    await page.screenshot({ path: path.join(evidence, `${game}-runtime-layout.png`) })
    await page.setViewportSize({ width: 760, height: 900 })
    await expect.poll(() => page.locator('.gac-scene-scroll').evaluate(scroll => {
      const viewport = scroll.getBoundingClientRect(), art = scroll.querySelector('.gac-scene-artboard').getBoundingClientRect()
      return art.left >= viewport.left - 1 && art.top >= viewport.top - 1 && art.right <= viewport.right + 1 && art.bottom <= viewport.bottom + 1
    })).toBe(true)
    await page.screenshot({ path: path.join(evidence, `${game}-runtime-compact.png`) })
    assert.deepEqual(errors, [])
    const captures = await readdir(path.join(scratch, game, '.ui-studio', 'captures'))
    const captured = JSON.parse(await readFile(path.join(scratch, game, '.ui-studio', 'captures', captures[0], 'capture.json'), 'utf8'))
    await cp(path.join(scratch, game, '.ui-studio', 'captures', captures[0], 'background.png'), path.join(evidence, `${game}-drawing-reference.png`))
    report.push({ game, captureExported: true, previewColors: colors.size, nativeNodes: captured.nativeNodes, assetsPlaced: true, nativeButtonAdded: true, nativeButtonEdited, changedPixels, autosaved: true, errors })
    await page.close()
  }
  await writeFile(path.join(evidence, 'report.json'), JSON.stringify(report, null, 2))
  console.log(JSON.stringify({ evidence, report }, null, 2))
} finally {
  await browser.close()
  await dispose?.()
  await new Promise(resolve => server.close(resolve))
  if (process.env.UI_STUDIO_EVIDENCE) await rm(scratch, { recursive: true, force: true, maxRetries: 5 })
}
