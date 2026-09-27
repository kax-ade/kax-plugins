import assert from 'node:assert/strict'
import { mkdtemp, writeFile } from 'node:fs/promises'
import { createServer } from 'node:http'
import { tmpdir } from 'node:os'
import path from 'node:path'
import { fileURLToPath } from 'node:url'
import { build } from 'esbuild'

const { chromium, expect } = await import(process.env.UI_STUDIO_PLAYWRIGHT_MODULE
  ?? new URL('../../../../../packages/client/node_modules/@playwright/test/index.mjs', import.meta.url).href)
const root = fileURLToPath(new URL('../../', import.meta.url))
const output = await mkdtemp(path.join(tmpdir(), 'ui-studio-scene-viewport-'))
const contents = `
import React from 'react'; import {createRoot} from 'react-dom/client';
import {SceneStudio} from './src/client/SceneStudio.tsx';
import {styles} from './src/client/styles.ts';
import {createPatch} from './src/shared/operations.ts';
const projectId='scene-viewport';
const patch=createPatch({projectId,scenePath:'scenes/hud.tscn',viewport:{width:1152,height:720},fingerprint:[]});
const record={document:{schemaVersion:1,id:'scene-hud',projectId,name:'Lantern Run HUD',createdAt:'',updatedAt:'',revision:1,payload:{kind:'scene-patch',scenePath:patch.scenePath,patch}},version:{revision:1,etag:'one'}};
const transform=(x,y)=>({type:'Transform2D',x:{type:'Vector2',x:1,y:0},y:{type:'Vector2',x:0,y:1},origin:{type:'Vector2',x,y}});
const nodes=[{name:'HUD',type:'Control',path:'/HUD',parentPath:null,bounds:{x:0,y:0,width:1152,height:720},constraints:{editable:false,containerManaged:false,inherited:false,reason:'Root viewport'}},{name:'Title',type:'Label',path:'/HUD/Title',parentPath:'/HUD',bounds:{x:64,y:90,width:420,height:80},constraints:{editable:true,containerManaged:false,inherited:false}},{name:'Delivery',type:'Button',path:'/HUD/Delivery',parentPath:'/HUD',bounds:{x:750,y:555,width:330,height:100},constraints:{editable:false,containerManaged:true,inherited:false,reason:'Container manages this button'}}].map((node,i)=>({...node,kind:'control',visible:true,children:[],childIndex:i,localTransform:transform(node.bounds.x,node.bounds.y),globalTransform:transform(node.bounds.x,node.bounds.y),properties:{position:{type:'Vector2',x:node.bounds.x,y:node.bounds.y},size:{type:'Vector2',x:node.bounds.width,y:node.bounds.height},text:node.name,visible:true}}));
nodes.push({...nodes[0],name:'Hidden panel',path:'/HUD/Hidden',parentPath:'/HUD',visible:false,properties:{...nodes[0].properties,visible:false}},{...nodes[1],name:'Hidden child',path:'/HUD/Hidden/Child',parentPath:'/HUD/Hidden'});
const imageDataUrl='data:image/svg+xml,'+encodeURIComponent('<svg xmlns="http://www.w3.org/2000/svg" width="1152" height="720"><rect width="1152" height="720" fill="#11253a"/><rect x="3" y="3" width="1146" height="714" fill="none" stroke="#aadfbc" stroke-width="6"/><text x="64" y="150" font-size="54" fill="#e6eacd" font-family="sans-serif">LANTERN RUN</text><path d="M64 220H1080 M64 510H1080" stroke="#416073" stroke-width="2"/><circle cx="950" cy="180" r="65" fill="#cad7aa"/><rect x="750" y="555" width="330" height="100" rx="14" fill="#87c7a3"/><text x="786" y="618" font-size="32" fill="#122838" font-family="sans-serif">DELIVER LIGHT</text><text x="64" y="640" font-size="22" fill="#8fb0c1" font-family="sans-serif">1152 × 720 · all four corners visible</text></svg>');
const rendered={imageDataUrl,snapshot:{schemaVersion:1,projectId,scenePath:patch.scenePath,viewport:patch.viewport,fingerprint:[],diagnostics:[],capturedAt:'',nodes}};
const call=async(endpoint)=>endpoint==='layout.head'?{version:record.version}:endpoint==='scene.preview'?rendered:endpoint==='design.export'?{directory:'/project/.ui-studio/scenes/scene-hud',files:{patch:'layout.patch.json',snapshot:'scene.snapshot.json',instructions:'agent-instructions.md',before:'before.png',after:'after.png'},agentPrompt:'Implement the exported layout'}:{layout:record};
document.head.appendChild(Object.assign(document.createElement('style'),{textContent:styles}));
createRoot(document.getElementById('root')).render(<SceneStudio projectId={projectId} layout={record} rendered={rendered} call={call} queueAgentMessage={()=>{}} onBack={()=>{}}/>);
`
const bundle = await build({ stdin: { contents, loader: 'tsx', resolveDir: root }, bundle: true, write: false, platform: 'browser' })
const server = createServer((req, res) => {
  res.setHeader('Content-Type', req.url === '/app.js' ? 'text/javascript' : 'text/html')
  res.end(req.url === '/app.js' ? bundle.outputFiles[0].text : '<style>html,body{margin:0;width:100%;height:100%;background:#17222c}#root{width:365px;height:780px}</style><body data-ds-dark-theme><div id="root"></div><script src="/app.js"></script>')
})
await new Promise(resolve => server.listen(0, '127.0.0.1', resolve))
const browser = await chromium.launch({ headless: true })
const report = []
console.log(`Scene viewport evidence: ${output}`)
try {
  for (const width of [365, 600, 1280]) {
    // Keep the browser wide: the Cadre buddy pane resizes independently of it.
    const page = await browser.newPage({ viewport: { width: 1440, height: 900 } })
    const errors = []; page.on('pageerror', error => errors.push(error.message))
    await page.goto(`http://127.0.0.1:${server.address().port}`)
    await page.locator('#root').evaluate((element, width) => { element.style.width = width + 'px' }, width)
    await page.getByAltText('Godot scene preview').waitFor()
    const geometry = () => page.evaluate(() => {
      const scroll = document.querySelector('.gac-scene-scroll'); const art = document.querySelector('.gac-scene-artboard')
      const s = scroll.getBoundingClientRect(), a = art.getBoundingClientRect()
      return { fits: a.left >= s.left - 1 && a.top >= s.top - 1 && a.right <= s.right + 1 && a.bottom <= s.bottom + 1,
        noOverflow: scroll.scrollWidth <= scroll.clientWidth + 1 && scroll.scrollHeight <= scroll.clientHeight + 1,
        zoom: a.width / 1152, width: a.width, viewportWidth: s.width, viewportHeight: s.height }
    })
    await page.screenshot({ path: path.join(output, `initial-${width}.png`), animations: 'disabled' })
    await expect.poll(async () => (await geometry()).fits, { message: `${width}px: all scene corners fit the actual pane` }).toBe(true)
    await expect.poll(async () => (await geometry()).noOverflow, { message: `${width}px: scaled artboard does not retain unscaled scroll overflow` }).toBe(true)
    await expect(page.getByRole('button', { name: 'Select Hidden child', exact: true })).toHaveCount(0)
    const initial = await geometry()
    assert.ok(initial.width > initial.viewportWidth * .75, `${width}px: preview uses the available canvas`)
    const fit = page.getByRole('button', { name: 'Fit viewport', exact: true })
    const zoomIn = page.getByRole('button', { name: 'Zoom in', exact: true })
    const zoomOut = page.getByRole('button', { name: 'Zoom out', exact: true })
    const treeToggle = page.getByRole('button', { name: 'Scene tree', exact: true })
    if (width < 981) {
      await treeToggle.click()
      await expect(page.getByRole('dialog', { name: 'Scene tree', exact: true })).toBeVisible()
    }
    // Selecting a full-size parent must not put a click shield over its descendants.
    await page.locator('.gac-scene-tree').getByRole('button', { name: /HUD Control/ }).click()
    await page.getByRole('button', { name: 'Select Title', exact: true }).click({ timeout: 1500 })
    const selected = () => page.locator('[data-scene-node="/HUD/Title"].is-selected')
    // The same scene controls must be operable without a pointer.
    await page.getByRole('button', { name: 'Select Delivery', exact: true }).focus()
    await page.keyboard.press('Enter')
    await expect(page.locator('[data-scene-node="/HUD/Delivery"].is-selected')).toHaveCount(1)
    await page.getByRole('button', { name: 'Select Title', exact: true }).focus()
    await page.keyboard.press('Space')
    await expect(selected()).toHaveCount(1)
    if (width < 981) await expect(treeToggle).toHaveAttribute('aria-expanded', 'false')
    await zoomIn.click()
    await expect(selected()).toHaveCount(1)
    await expect(fit).toHaveAttribute('aria-pressed', 'false')
    const manual = (await geometry()).zoom
    assert.ok(manual > initial.zoom)
    await page.locator('#root').evaluate((element, width) => { element.style.width = width + 'px' }, width === 365 ? 600 : 365)
    await expect.poll(async () => (await geometry()).viewportWidth).not.toBe(initial.viewportWidth)
    await expect.poll(async () => (await geometry()).zoom).toBeCloseTo(manual, 5)
    await zoomOut.click()
    await expect(selected()).toHaveCount(1)
    await fit.click()
    await expect(selected()).toHaveCount(1)
    await expect.poll(async () => (await geometry()).fits).toBe(true)
    await expect.poll(async () => (await geometry()).noOverflow).toBe(true)
    await page.locator('#root').evaluate((element, width) => { element.style.width = width + 'px' }, width)
    await expect.poll(async () => (await geometry()).viewportWidth).toBe(initial.viewportWidth)
    await expect.poll(async () => (await geometry()).zoom).toBeCloseTo(initial.zoom, 5)
    await page.locator('#root').evaluate(element => { element.style.height = '400px' })
    await expect.poll(async () => (await geometry()).viewportHeight).toBeLessThan(initial.viewportHeight)
    await expect.poll(async () => (await geometry()).zoom).toBeLessThan(initial.zoom)
    await expect.poll(async () => (await geometry()).fits).toBe(true)
    await expect.poll(async () => (await geometry()).noOverflow).toBe(true)
    await page.locator('#root').evaluate(element => { element.style.height = '780px' })
    await expect.poll(async () => (await geometry()).zoom).toBeCloseTo(initial.zoom, 5)
    await fit.focus(); await page.keyboard.press('Enter')
    await expect(fit).toHaveAttribute('aria-pressed', 'true')
    await expect(selected()).toHaveCount(1)
    // Escape cancels a pending move without creating an undo entry.
    const movingTitle = page.getByRole('button', { name: 'Select Title', exact: true })
    const movingBounds = await movingTitle.boundingBox()
    await page.mouse.move(movingBounds.x + 12, movingBounds.y + 12)
    await page.mouse.down()
    await page.mouse.move(movingBounds.x + 24, movingBounds.y + 24)
    await expect.poll(() => movingTitle.evaluate(element => element.style.transform)).not.toBe('')
    await page.keyboard.press('Escape')
    await expect.poll(() => movingTitle.evaluate(element => element.style.transform)).toBe('')
    await page.mouse.up()
    await expect(page.getByRole('button', { name: 'Undo', exact: true })).toBeDisabled()
    // A pane resize must cancel a drag that began at the previous automatic scale.
    const title = page.getByRole('button', { name: 'Select Title', exact: true })
    const titleBounds = await title.boundingBox()
    await page.mouse.move(titleBounds.x + titleBounds.width / 2, titleBounds.y + titleBounds.height / 2)
    await page.mouse.down()
    await page.mouse.move(titleBounds.x + titleBounds.width / 2 + 12, titleBounds.y + titleBounds.height / 2)
    await expect.poll(() => title.evaluate(element => element.style.transform)).not.toBe('')
    await page.locator('#root').evaluate((element, width) => { element.style.width = width + 'px' }, width === 365 ? 600 : 365)
    await expect.poll(async () => (await geometry()).zoom).not.toBeCloseTo(initial.zoom, 5)
    await expect.poll(() => title.evaluate(element => element.style.transform), { message: 'resize cancels the drag preview at the old zoom' }).toBe('')
    await page.mouse.up()
    await expect(page.getByRole('button', { name: 'Undo', exact: true })).toBeDisabled()
    await page.locator('#root').evaluate((element, width) => { element.style.width = width + 'px' }, width)
    await expect.poll(async () => (await geometry()).zoom).toBeCloseTo(initial.zoom, 5)
    // Locked controls are still selectable; their inspector must remain reachable.
    await page.getByRole('button', { name: 'Select Delivery', exact: true }).click()
    await expect(page.locator('[data-scene-node="/HUD/Delivery"].is-selected')).toHaveCount(1)
    if (width < 981) await page.getByRole('button', { name: 'Inspect', exact: true }).click()
    await expect(page.getByRole('spinbutton', { name: 'X', exact: true })).toBeVisible()
    await expect(page.getByRole('spinbutton', { name: 'X', exact: true })).toBeDisabled()
    await page.screenshot({ path: path.join(output, `inspector-${width}.png`), animations: 'disabled' })
    if (width < 981) {
      const inspector = page.getByRole('dialog', { name: 'Scene inspector', exact: true })
      await expect(inspector).toHaveAttribute('aria-modal', 'true')
      const close = inspector.getByRole('button', { name: 'Close inspector', exact: true })
      await expect(close).toBeFocused()
      await page.keyboard.press('Shift+Tab')
      assert.equal(await inspector.evaluate(e => e.contains(document.activeElement)), true)
      await page.keyboard.press('Tab'); await expect(close).toBeFocused()
      await close.click()
      await expect(page.getByRole('button', { name: 'Inspect', exact: true })).toBeFocused()
      await treeToggle.click()
      await page.screenshot({ path: path.join(output, `tree-${width}.png`), animations: 'disabled' })
      await page.keyboard.press('Escape')
      await expect(treeToggle).toHaveAttribute('aria-expanded', 'false')
    }
    for (const button of [fit, zoomIn, zoomOut, page.getByRole('button', { name: 'Export change package', exact: true }), page.getByRole('button', { name: 'Send to Agent', exact: true })]) {
      assert.equal(await button.evaluate(element => { const b = element.getBoundingClientRect(); return element.contains(document.elementFromPoint(b.x + b.width / 2, b.y + b.height / 2)) }), true, `${width}px: ${await button.innerText()} can actually be clicked`)
    }
    await page.getByRole('button', { name: 'Export change package', exact: true }).click()
    const exported = page.getByRole('status', { name: 'Export result', exact: true })
    await expect(exported).toContainText('Change package ready · 5 files')
    await expect(exported).toContainText('.ui-studio/scenes/scene-hud')
    await expect(exported.locator('code')).toHaveAttribute('title', '/project/.ui-studio/scenes/scene-hud')
    await expect.poll(async () => (await geometry()).fits).toBe(true)
    await page.getByRole('button', { name: 'Dismiss export result', exact: true }).click()
    await expect(exported).toHaveCount(0)
    await page.screenshot({ path: path.join(output, `fitted-${width}.png`), animations: 'disabled' })
    assert.deepEqual(errors, [])
    report.push({ width, initialFit: initial, manualZoomPersists: true, refitOnResize: true, selectionAndDrawers: true, controlsReachable: true })
    await page.close()
  }
  await writeFile(path.join(output, 'report.json'), JSON.stringify(report, null, 2))
  console.log(JSON.stringify({ report, screenshots: output }, null, 2))
} finally {
  await browser.close()
  await new Promise(resolve => server.close(resolve))
}
