import { mkdir, mkdtemp, readFile, readdir, rm, writeFile } from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { expect, it } from 'vitest'
import { PNG } from 'pngjs'
import { captureRuntime, setProjectSetting } from '../../src/host/runtime-capture.js'
import { discoverGodot } from '../../src/host/godot-binary.js'
import { discoverProjects } from '../../src/host/projects.js'
import { RenderService } from '../../src/host/render-service.js'
import { createPatch, appendOperation } from '../../src/shared/operations.js'
import { exportDesign } from '../../src/host/exporter.js'

it('updates settings in their own section without touching matching keys elsewhere', () => {
  expect(setProjectSetting('[application]\nname="A"\n[other]\nname="B"', 'application', 'name', '"C"')).toBe('[application]\nname="C"\n[other]\nname="B"')
  expect(setProjectSetting('[application]\nname="A"', 'autoload', 'Capture', '"*res://capture.gd"')).toContain('[autoload]\nCapture="*res://capture.gd"')
})

it('captures runtime native nodes, preserves script drawing as a locked reference, and leaves source files unchanged', async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), 'ui-capture-fixture-'))
  const originalDataName = path.basename(root)
  const dataRoot = process.platform === 'darwin' ? path.join(os.homedir(), 'Library', 'Application Support') : process.platform === 'win32' ? process.env.APPDATA! : process.env.XDG_DATA_HOME ?? path.join(os.homedir(), '.local', 'share')
  const originalData = path.join(dataRoot, originalDataName)
  await mkdir(originalData, { recursive: true })
  await writeFile(path.join(originalData, 'save.txt'), 'existing save')
  const binary = await discoverGodot()
  const service = new RenderService(binary, 30_000)
  const files = {
    'project.godot': '[application]\nconfig/name="Capture fixture"\nconfig/features=PackedStringArray("4.3")\nrun/main_scene="res://main.tscn"\n[display]\nwindow/size/viewport_width=640\nwindow/size/viewport_height=360\n',
    'main.tscn': '[gd_scene load_steps=2 format=3]\n[ext_resource type="Script" path="res://main.gd" id="1"]\n[node name="Game" type="Control"]\nlayout_mode=3\nanchors_preset=15\nanchor_right=1.0\nanchor_bottom=1.0\nscript=ExtResource("1")\n',
    'main.gd': `extends Control
func _ready():
    process_mode = Node.PROCESS_MODE_ALWAYS
    var label = Label.new()
    label.name = "Title"
    label.text = "Captured title"
    label.position = Vector2(20, 30)
    label.size = Vector2(260, 50)
    add_child(label)
    var mixed = Label.new()
    mixed.name = "CustomLabel"
    mixed.set_script(load("res://mixed.gd"))
    mixed.text = "Locked custom label"
    mixed.position = Vector2(270, 30)
    mixed.size = Vector2(260, 50)
    mixed.z_index = 2
    add_child(mixed)
    var button = Button.new()
    button.name = "NativeButton"
    button.text = "Runtime theme"
    button.position = Vector2(20, 120)
    button.size = Vector2(260, 50)
    var style = load("res://button.tres")
    style.bg_color = Color("237786")
    button.add_theme_stylebox_override("normal", style)
    add_child(button)
    var input_region = Button.new()
    input_region.name = "TransparentInput"
    input_region.text = "Input only"
    input_region.position = Vector2(20, 200)
    input_region.size = Vector2(100, 30)
    input_region.add_theme_color_override("font_color", Color.TRANSPARENT)
    input_region.add_theme_stylebox_override("normal", StyleBoxEmpty.new())
    add_child(input_region)
    var sprite = Sprite2D.new()
    sprite.name = "NativeSprite"
    sprite.texture = load("res://icon.svg")
    sprite.position = Vector2(320, 160)
    add_child(sprite)
func _process(_delta):
    if has_node("Title"):
        $Title.position.x += 1
func _draw():
    draw_rect(Rect2(0, 0, 640, 360), Color("254238"))
`,
    'mixed.gd': `extends Label
func _draw():
    draw_rect(Rect2(-10, -10, 280, 70), Color("992211"))
`,
    'button.tres': '[gd_resource type="StyleBoxFlat" format=3]\n[resource]\nbg_color=Color(1,0,0,1)\n',
    'icon.svg': '<svg xmlns="http://www.w3.org/2000/svg" width="80" height="80"><rect width="80" height="80" fill="#ffcc00"/></svg>',
    'save.gd': `extends Node
func _enter_tree():
    FileAccess.open("user://save.txt", FileAccess.WRITE).store_string("capture save")
func _ready():
    var layer = CanvasLayer.new()
    layer.layer = 10
    add_child(layer)
    var hud = ColorRect.new()
    hud.name = "AutoloadHud"
    hud.position = Vector2(580, 300)
    hud.size = Vector2(40, 40)
    hud.color = Color.GREEN
    layer.add_child(hud)
`,
    'override.cfg': `[application]\nconfig/use_custom_user_dir=true\nconfig/custom_user_dir_name="${originalDataName}"\n`,
    'alternate.cfg': `[application]\nconfig/use_custom_user_dir=true\nconfig/custom_user_dir_name="${originalDataName}"\n`,
  }
  files['main.tscn'] += '[node name="SerializedTitle" type="Label" parent="."]\ntext="Serialized node"\noffset_top=250.0\n'
  files['project.godot'] += `[autoload]\nOriginalSave="*res://save.gd"\n[application]\nconfig/use_custom_user_dir.macos=true\nconfig/use_custom_user_dir.linux=true\nconfig/use_custom_user_dir.windows=true\nconfig/custom_user_dir_name.macos="${originalDataName}"\nconfig/custom_user_dir_name.linux="${originalDataName}"\nconfig/custom_user_dir_name.windows="${originalDataName}"\nconfig/project_settings_override="res://alternate.cfg"\n`
  try {
    for (const [name, source] of Object.entries(files)) await writeFile(path.join(root, name), source)
    const project = (await discoverProjects(root))[0]
    const signal = new AbortController().signal
    await expect(captureRuntime(project, binary, { scenePath: 'main.tscn', allowScripts: false, delaySeconds: 1, viewport: project.viewport! }, signal)).rejects.toMatchObject({ code: 'CAPTURE_TRUST_REQUIRED' })
    const capture = await captureRuntime(project, binary, { scenePath: 'main.tscn', allowScripts: true, delaySeconds: 1, viewport: project.viewport! }, signal).catch(error => { console.error(error.issues); throw error })
    expect(capture.nativeNodes).toBeGreaterThan(0)
    const frozenSource = await readFile(path.join(root, capture.scenePath), 'utf8')
    expect(frozenSource).not.toContain('path="res://main.tscn"')
    expect(frozenSource).not.toContain('type="Script"')
    const before = await service.render(project, capture.scenePath, project.viewport!, undefined)
    const original = PNG.sync.read(await readFile(path.join(root, path.dirname(capture.scenePath), 'background.png')))
    const restored = PNG.sync.read(Buffer.from(before.imageDataUrl.split(',')[1], 'base64'))
    expect([restored.width, restored.height]).toEqual([original.width, original.height])
    let different = 0
    for (let i = 0; i < original.data.length; i += 4) if (Math.abs(original.data[i] - restored.data[i]) + Math.abs(original.data[i + 1] - restored.data[i + 1]) + Math.abs(original.data[i + 2] - restored.data[i + 2]) > 12) different += 1
    expect(different / (original.width * original.height)).toBeLessThan(0.005)
    expect(before.snapshot.diagnostics.some(item => item.code === 'RUNTIME_CAPTURE')).toBe(true)
    const label = before.snapshot.nodes.find(node => node.name === 'Title')!
    expect(label.properties.text).toBe('Captured title')
    expect(new Set(before.snapshot.nodes.map(node => node.path)).size).toBe(before.snapshot.nodes.length)
    expect(before.snapshot.nodes.some(node => node.name === 'AutoloadHud')).toBe(true)
    expect(label.constraints.editable).toBe(true)
    expect(before.snapshot.nodes.find(node => node.name === 'CustomLabel')?.constraints.editable).toBe(false)
    expect(before.snapshot.nodes.find(node => node.name === 'CapturedLayout')?.constraints.editable).toBe(false)
    expect(before.snapshot.nodes.find(node => node.name === 'NativeButton')?.constraints.editable).toBe(true)
    const inputRegion = before.snapshot.nodes.find(node => node.name === 'TransparentInput')!
    expect(inputRegion.constraints.editable).toBe(true)
    expect(inputRegion.constraints.reason).toContain('normal text and background are transparent')
    expect(before.snapshot.diagnostics.filter(item => item.code === 'TRANSPARENT_BUTTON').map(item => item.nodePath)).toEqual([inputRegion.path])
    expect(before.snapshot.nodes.find(node => node.name === 'NativeSprite')?.constraints.editable).toBe(true)
    expect(await readFile(path.join(originalData, 'save.txt'), 'utf8')).toBe('existing save')
    const reference = before.snapshot.nodes.find(node => node.name === 'RuntimeDrawingReference')!
    expect(reference.constraints.editable).toBe(false)
    let patch = createPatch({ projectId: project.id, scenePath: capture.scenePath, viewport: project.viewport!, fingerprint: before.snapshot.fingerprint })
    patch = appendOperation(patch, { id: 'move', kind: 'set_properties', nodePath: label.path, nodeType: label.type, before: { position: label.properties.position }, after: { position: { type: 'Vector2', x: 100, y: 80 } } })
    const after = await service.render(project, capture.scenePath, project.viewport!, patch)
    expect(after.snapshot.nodes.find(node => node.name === 'Title')?.properties.position).toEqual({ type: 'Vector2', x: 100, y: 80 })
    expect(after.imageDataUrl).not.toBe(before.imageDataUrl)
    const capturedRoot = before.snapshot.nodes.find(node => node.name === 'CapturedLayout')!
    const illegal = appendOperation(patch, { id: 'move-reference-ancestor', kind: 'set_properties', nodePath: capturedRoot.path, nodeType: capturedRoot.type, before: {}, after: { position: { type: 'Vector2', x: 60, y: 60 } } })
    await expect(exportDesign({ project, scenePath: capture.scenePath, patchValue: illegal, renderService: service })).rejects.toMatchObject({ code: 'DESIGN_NOT_REPRODUCIBLE' })
    const exported = await exportDesign({ project, scenePath: capture.scenePath, patchValue: patch, renderService: service })
    const instructions = await readFile(exported.files.instructions, 'utf8')
    expect(instructions).toContain('Original game scene: `main.tscn`')
    expect(instructions).toContain('its paths are not source declarations')
    for (const [name, source] of Object.entries(files)) expect(await readFile(path.join(root, name), 'utf8')).toBe(source)
    expect(await readdir(root)).not.toContain('.godot')
    await writeFile(path.join(root, 'main.gd'), files['main.gd'] + '\n# changed after capture\n')
    await expect(exportDesign({ project, scenePath: capture.scenePath, patchValue: patch, renderService: service })).rejects.toMatchObject({ code: 'SOURCE_CHANGED' })
    const review = await exportDesign({ project, scenePath: capture.scenePath, patchValue: patch, renderService: service, reviewOnly: true })
    expect(review.reviewOnly).toBe(true)
    expect(review.agentPrompt).toContain('Do not edit game files')
    expect(await readFile(review.files.instructions, 'utf8')).toContain('Reconcile the saved design')
    expect(JSON.parse(await readFile(review.files.sourceFingerprints!, 'utf8')).changedSinceCapture).toContain('main.gd')
    expect(JSON.parse(await readFile(review.files.patch, 'utf8')).operations).toEqual(patch.operations)
    await writeFile(path.join(root, capture.scenePath), frozenSource + '\n; changed snapshot\n')
    await expect(exportDesign({ project, scenePath: capture.scenePath, patchValue: patch, renderService: service, reviewOnly: true })).rejects.toMatchObject({ code: 'SOURCE_CHANGED' })

  } finally {
    await service.dispose()
    await rm(root, { recursive: true, force: true })
    await rm(originalData, { recursive: true, force: true })
  }
}, 120_000)


it('preserves compressed textures and a smoothed camera from a minimized capture with nested build resources', async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), 'ui-capture-native-'))
  const binary = await discoverGodot()
  const service = new RenderService(binary, 30_000)
  try {
    await mkdir(path.join(root, 'scenes/build'), { recursive: true })
    await writeFile(path.join(root, 'scenes/build/label.txt'), 'Nested resource')
    await writeFile(path.join(root, 'project.godot'), '[application]\nconfig/name="Native capture"\nconfig/features=PackedStringArray("4.3")\nrun/main_scene="res://main.tscn"\n[display]\nwindow/size/viewport_width=320\nwindow/size/viewport_height=240\n')
    await writeFile(path.join(root, 'main.tscn'), '[gd_scene load_steps=2 format=3]\n[ext_resource type="Script" path="res://main.gd" id="1"]\n[node name="Game" type="Node2D"]\nscript=ExtResource("1")\n')
    await writeFile(path.join(root, 'main.gd'), `extends Node2D
func _ready():
    var camera = Camera2D.new()
    camera.name = "Camera"
    camera.position_smoothing_enabled = true
    camera.position_smoothing_speed = 0.3
    add_child(camera)
    camera.position = Vector2(70, 35)
    var image = Image.create(32, 32, false, Image.FORMAT_RGBA8)
    image.fill(Color.BLUE)
    image.compress(Image.COMPRESS_S3TC)
    var sprite = Sprite2D.new()
    sprite.name = "CompressedSprite"
    sprite.texture = ImageTexture.create_from_image(image)
    sprite.position = Vector2(70, 35)
    add_child(sprite)
    var label = Label.new()
    label.name = "NestedLabel"
    label.text = FileAccess.get_file_as_string("res://scenes/build/label.txt")
    label.position = Vector2(20, 75)
    add_child(label)
    var state = Label.new()
    state.name = "WindowState"
    state.text = str(DisplayServer.window_get_mode()) + ":" + str(DisplayServer.window_get_flag(DisplayServer.WINDOW_FLAG_NO_FOCUS))
    state.position = Vector2(20, 110)
    add_child(state)
func _process(_delta):
    $WindowState.text = str(DisplayServer.window_get_mode()) + ":" + str(DisplayServer.window_get_flag(DisplayServer.WINDOW_FLAG_NO_FOCUS))
`)
    const project = (await discoverProjects(root))[0]
    const capture = await captureRuntime(project, binary, { scenePath: 'main.tscn', allowScripts: true, delaySeconds: 1, viewport: project.viewport! }, new AbortController().signal)
    const before = await service.render(project, capture.scenePath, project.viewport!, undefined)
    expect(before.snapshot.nodes.find(node => node.name === 'NestedLabel')?.properties.text).toBe('Nested resource')
    const windowState = before.snapshot.nodes.find(node => node.name === 'WindowState')?.properties.text
    expect(windowState).toMatch(/:true$/)
    // Xvfb without a window manager cannot minimize a window.
    if (process.platform === 'darwin') expect(windowState).toBe('1:true')
    const original = PNG.sync.read(await readFile(path.join(root, path.dirname(capture.scenePath), 'background.png')))
    const restored = PNG.sync.read(Buffer.from(before.imageDataUrl.split(',')[1], 'base64'))
    let different = 0
    let blue = 0
    for (let i = 0; i < original.data.length; i += 4) {
      if (Math.abs(original.data[i] - restored.data[i]) + Math.abs(original.data[i + 1] - restored.data[i + 1]) + Math.abs(original.data[i + 2] - restored.data[i + 2]) > 12) different += 1
      if (restored.data[i] < 20 && restored.data[i + 1] < 20 && restored.data[i + 2] > 230) blue += 1
    }
    expect(blue).toBeGreaterThan(500)
    expect(different / (original.width * original.height)).toBeLessThan(0.005)
    const label = before.snapshot.nodes.find(node => node.name === 'NestedLabel')!
    expect(label.constraints.editable).toBe(true)
    const patch = appendOperation(createPatch({ projectId: project.id, scenePath: capture.scenePath, viewport: project.viewport!, fingerprint: before.snapshot.fingerprint }), { id: 'move-label', kind: 'set_properties', nodePath: label.path, nodeType: label.type, before: {}, after: { position: { type: 'Vector2', x: 80, y: 75 } } })
    const after = await service.render(project, capture.scenePath, project.viewport!, patch)
    expect(after.imageDataUrl).not.toBe(before.imageDataUrl)
    expect(after.snapshot.nodes.find(node => node.name === 'NestedLabel')?.bounds.x).toBeCloseTo(label.bounds.x + 60, 1)
  } finally { await service.dispose(); await rm(root, { recursive: true, force: true }) }
}, 120_000)
