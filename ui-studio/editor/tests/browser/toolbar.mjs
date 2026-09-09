import assert from 'node:assert/strict'
import { mkdtemp } from 'node:fs/promises'
import { createServer } from 'node:http'
import { tmpdir } from 'node:os'
import path from 'node:path'
import { fileURLToPath } from 'node:url'
import { build } from 'esbuild'

// Reuse the combined plugin workspace's browser runner; standalone checkouts
// can point UI_STUDIO_PLAYWRIGHT_MODULE at an installed Playwright module.
const { chromium, expect } = await import(process.env.UI_STUDIO_PLAYWRIGHT_MODULE
  ?? new URL('../../../../../packages/client/node_modules/@playwright/test/index.mjs', import.meta.url).href)
const root = fileURLToPath(new URL('../../', import.meta.url))
const output = await mkdtemp(path.join(tmpdir(), 'ui-studio-toolbar-'))
const contents = `
import React from 'react'; import {createRoot} from 'react-dom/client';
import {AssetStudio} from './src/client/AssetStudio.tsx';
import {styles} from './src/client/styles.ts';
import {defaultAnchors} from './src/shared/screen-design.ts';
import {PLUGIN_VERSION} from './src/shared/types.ts';
const projectId = 'toolbar-project';
const design = {schemaVersion:1,pluginVersion:PLUGIN_VERSION,id:'toolbar-design',projectId,name:'Toolbar regression',pageKind:'blank',viewport:{width:640,height:360},safeArea:{left:0,top:0,right:640,bottom:360},baseFingerprint:[],notes:'',createdAt:'',updatedAt:'',elements:[{id:'background',name:'Background',kind:'rectangle',godotType:'ColorRect',parentId:null,childIds:[],x:0,y:0,width:640,height:360,rotation:0,opacity:1,zIndex:-100,visible:true,locked:true,contextOnly:true,anchors:defaultAnchors('full-rect'),confidence:'manual',provenance:'Browser fixture.'}]};
design.elements.push(...[{id:'precise',name:'Precise title',kind:'text',godotType:'Label',text:'Precise title',x:101,y:101,width:120,height:44},{id:'second',name:'Second shape',kind:'rectangle',godotType:'ColorRect',x:400,y:200,width:100,height:64}].map(e=>({...design.elements[0],...e,zIndex:1,locked:false,contextOnly:false})));
let revision=1;
const record = {document:{schemaVersion:1,id:design.id,projectId,name:design.name,createdAt:'',updatedAt:'',revision:1,payload:{kind:'screen-design',design}},version:{revision:1,etag:'one'}};
const lint={designId:design.id,checkedAt:'',issues:[],errorCount:0,warningCount:0,canExport:true};
const call=async(endpoint,payload={})=>{
const values={status:{available:true},'project.discover':{projects:[{id:projectId,name:'Fixture',relativePath:'.'}]},'layout.list':{layouts:[]},'scene.list':{scenes:[]},'design.suggest':{suggestions:[]},'asset.list':{assets:[],collections:[],total:0,offset:0,limit:60},'design.createBlank':{design,layout:{...record,version:{revision,etag:String(revision)}},lint},'design.export':{directory:'/fixture/ui-new-screen',files:{design:'screen.json',target:'target.png'},lint,agentPrompt:'Implement'},'design.verify':{status:'fail',structureCoverage:0,layoutCoverage:0,assetCoverage:0,issues:[{id:'missing-target',severity:'error',code:'MISSING_NODE',message:'Target scene ui/new-screen.tscn does not exist.',elementIds:[]}],notes:[]},'design.lint':{design:payload.design,lint},'design.save':{design:payload.design,layout:{...record,version:{revision:endpoint==='design.save'?++revision:revision,etag:String(revision)}}},'layout.head':{version:{revision,etag:String(revision)}}};
if(!(endpoint in values))throw new Error(endpoint);return {ok:true,value:values[endpoint]};};
window.prompt=()=>design.name;
document.head.appendChild(Object.assign(document.createElement('style'),{textContent:styles}));
createRoot(document.getElementById('root')).render(<AssetStudio call={call} queueAgentMessage={()=>{}} useInput={select=>select({draft:'',imageIds:[]})}/>);
`
const bundle = await build({ stdin: { contents, loader: 'tsx', resolveDir: root }, bundle: true, write: false, platform: 'browser' })
const server = createServer((req, res) => {
  res.setHeader('Content-Type', req.url === '/app.js' ? 'text/javascript' : 'text/html')
  res.end(req.url === '/app.js' ? bundle.outputFiles[0].text : '<style>html,body,#root{margin:0;width:100%;height:100%}</style><body data-ds-dark-theme><div id="root" class="gac-project-body"></div><script src="/app.js"></script>')
})
await new Promise(resolve => server.listen(0, '127.0.0.1', resolve))
const browser = await chromium.launch({ headless: true })
const report = []
try {
  for (const width of [1280, 600, 900, 1600]) {
    const page = await browser.newPage({ viewport: { width, height: 900 } })
    const errors = []; page.on('pageerror', error => errors.push(error.message))
    await page.goto(`http://127.0.0.1:${server.address().port}`)
    await page.getByRole('button', { name: 'Create layout', exact: true }).click()
    if (width === 1280) {
      const precise = page.locator('.gac-design-element').filter({ hasText: 'Precise title' })
      await precise.click()
      await expect.poll(() => precise.evaluate(e => e.style.left)).toBe('101px')
      await expect.poll(() => precise.evaluate(e => e.style.top)).toBe('101px')
      const b = await precise.boundingBox()
      await page.mouse.move(b.x + 10, b.y + 10); await page.mouse.down()
      await page.mouse.move(b.x + 60, b.y + 30); await page.keyboard.press('Escape'); await page.mouse.up()
      await expect.poll(() => precise.evaluate(e => e.style.left)).toBe('101px')
      await expect.poll(() => precise.evaluate(e => e.style.top)).toBe('101px')
      await precise.click()
      await page.locator('.gac-design-element').filter({ has: page.locator('.gac-primitive-rectangle') }).last().click({ modifiers: ['Shift'] })
      await expect(page.locator('.gac-selection-tools')).toContainText('2 selected')
      const second = page.locator('.gac-design-element').filter({ has: page.locator('.gac-primitive-rectangle') }).last()
      const box = await second.boundingBox()
      await page.mouse.move(box.x + 20, box.y + 20); await page.mouse.down(); await page.mouse.move(box.x + 60, box.y + 30); await page.mouse.up()
      await expect(page.locator('.gac-selection-tools')).toContainText('2 selected')
      assert.equal(await second.evaluate(e => parseFloat(e.style.left)) - await precise.evaluate(e => parseFloat(e.style.left)), 299)
      await page.getByRole('button', { name: 'Group', exact: true }).click()
      await expect(page.locator('.gac-design-group')).toHaveCount(1)
      await page.getByRole('button', { name: 'Ungroup', exact: true }).click()
      await expect(page.locator('.gac-design-group')).toHaveCount(0)
      await second.click(); await page.getByRole('button', { name: 'Lock', exact: true }).click()
      const unlockedBox = await precise.boundingBox()
      await page.mouse.move(unlockedBox.x + 10, unlockedBox.y + 10); await page.mouse.down(); await page.mouse.move(unlockedBox.x + 40, unlockedBox.y + 10); await page.mouse.up()
      await second.click()
      await expect(page.getByRole('button', { name: 'Unlock', exact: true })).toBeVisible()
      await page.getByRole('button', { name: 'Unlock', exact: true }).click()
    }
    await page.getByRole('button', { name: 'Text', exact: true }).click()
    await page.getByRole('button', { name: 'Rectangle', exact: true }).click()
    const actions = page.locator('.gac-canvas-actions')
    const add = page.locator('.gac-add-bar')
    const hitTest = async button => {
      await button.scrollIntoViewIfNeeded()
      assert.equal(await button.evaluate(element => {
        const box = element.getBoundingClientRect()
        return element.contains(document.elementFromPoint(box.x + box.width / 2, box.y + box.height / 2))
      }), true, `${width}px: ${await button.innerText()} is covered`)
    }
    const fit = actions.getByRole('button', { name: 'Fit selection', exact: true })
    await hitTest(fit)
    await page.locator('.gac-canvas-topline strong').click()
    await expect(fit).toBeEnabled()
    await actions.getByRole('button', { name: 'Zoom out', exact: true }).click()
    await expect(page.locator('.gac-design-element.is-selected')).toHaveCount(1)
    const before = await page.locator('.gac-canvas-transform').getAttribute('style')
    await fit.click({ timeout: 1800 })
    await expect.poll(() => page.locator('.gac-canvas-transform').getAttribute('style')).not.toBe(before)
    await expect(page.locator('.gac-design-element.is-selected')).toHaveCount(1)
    for (const button of [...await actions.getByRole('button').all(), ...await add.getByRole('button').all()]) await hitTest(button)
    const [actionBox, addBox] = await Promise.all([actions.boundingBox(), add.boundingBox()])
    assert.ok(addBox.y + addBox.height <= actionBox.y, `${width}px: toolbars overlap`)
    assert.ok(addBox.y > (await page.locator('.gac-canvas-shell').boundingBox()).y + 150, 'the toolbars leave usable canvas space')
    if (await page.getByRole('button', { name: 'Inspect', exact: true }).count()) await page.getByRole('button', { name: 'Inspect', exact: true }).click()
    if (width < 900) {
      const inspector = page.getByRole('dialog', { name: 'Design inspector', exact: true })
      await expect(inspector).toHaveAttribute('aria-modal', 'true')
      const close = inspector.getByRole('button', { name: 'Close panel', exact: true })
      await expect(close).toBeFocused(); await page.keyboard.press('Shift+Tab')
      assert.equal(await inspector.evaluate(e => e.contains(document.activeElement)), true)
      await page.keyboard.press('Tab'); await expect(close).toBeFocused()
    }
    for (const name of ['WIDTH', 'HEIGHT', 'ROTATE']) {
      const input = page.getByRole('spinbutton', { name, exact: true })
      await expect(input).toBeVisible()
      assert.equal(await input.evaluate(element => {
        const label = element.parentElement.querySelector('span').getBoundingClientRect()
        return label.bottom <= element.getBoundingClientRect().top
      }), true, `${width}px: ${name} overlaps its value`)
    }
    await page.screenshot({ animations: 'disabled', path: path.join(output, `toolbar-${width}.png`) })
    if (width === 600) {
      await page.locator('.gac-overflow summary').click()
      await page.locator('.gac-overflow-menu').getByRole('button', { name: 'Change page', exact: true }).click()
      const create = page.getByRole('button', { name: 'Create layout', exact: true })
      await expect(create).toBeVisible(); await create.focus(); await page.keyboard.press('Tab')
      await expect(create).not.toBeFocused()
      await create.click(); await page.getByRole('button', { name: 'Inspect', exact: true }).click()
      await expect(page.getByRole('dialog', { name: 'Design inspector' })).toBeVisible()
      await page.keyboard.press('Escape')
      await expect(page.getByRole('button', { name: 'Inspect', exact: true })).toBeFocused()
    }
    if (width === 1280) {
      await page.getByRole('button', { name: 'Export change package', exact: true }).click()
      await page.getByRole('button', { name: 'Verify Agent result', exact: true }).click()
      const issues = page.getByRole('list', { name: 'Verification issues' })
      await expect(issues).toContainText('Target scene ui/new-screen.tscn does not exist.')
      await page.setViewportSize({ width: 365, height: 900 })
      await page.getByRole('button', { name: 'Inspect', exact: true }).click()
      await issues.scrollIntoViewIfNeeded()
      await page.screenshot({ animations: 'disabled', path: path.join(output, 'verification-365.png') })
      assert.equal(await issues.evaluate(e => e.scrollWidth <= e.clientWidth + 1), true)
    }
    assert.deepEqual(errors, [])
    report.push({ width, fitSelectionClicked: true, everyButtonReachable: true, labelsSeparate: true })
    await page.close()
  }
  console.log(JSON.stringify({ report, screenshots: output }, null, 2))
} finally {
  await browser.close()
  await new Promise(resolve => server.close(resolve))
}
