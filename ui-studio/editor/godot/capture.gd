extends Node
## Explicit trusted runtime capture. Saved scenes contain native resources only.
var baked_resources: Dictionary = {}

func _ready() -> void:
	process_mode = Node.PROCESS_MODE_ALWAYS
	call_deferred("_capture")

func _frame_image() -> Image:
	# Minimized windows do not receive regular draw events. Settle layout and
	# explicitly render without showing or focusing the capture window.
	await get_tree().process_frame
	RenderingServer.force_draw(false)
	RenderingServer.force_sync()
	return get_viewport().get_texture().get_image()

func _texture(image: Image) -> PortableCompressedTexture2D:
	image = image.duplicate()
	if image.is_compressed() and image.decompress() != OK:
		push_error("Could not decompress a captured texture.")
		get_tree().quit(1)
		return null
	image.convert(Image.FORMAT_RGBA8)
	var texture := PortableCompressedTexture2D.new()
	texture.keep_compressed_buffer = true
	texture.create_from_image(image, PortableCompressedTexture2D.COMPRESSION_MODE_LOSSLESS)
	return texture

func _needs_reference(item: CanvasItem) -> bool:
	return item.has_method("_draw") or item is SubViewportContainer or item is GPUParticles2D or item is CPUParticles2D

func _capture() -> void:
	var config: Dictionary = JSON.parse_string(FileAccess.get_file_as_string("res://ui_studio_capture.json"))
	# Some window managers ignore the initial minimized project setting.
	get_tree().root.mode = Window.MODE_MINIMIZED
	if OS.get_user_data_dir().simplify_path() != str(config.userData).simplify_path():
		push_error("Runtime capture refused: user data is not isolated.")
		get_tree().quit(1)
		return
	await get_tree().create_timer(float(config.delaySeconds)).timeout
	var scene := get_tree().current_scene
	if scene == null:
		push_error("The game has no active scene to capture.")
		get_tree().quit(1)
		return
	get_tree().paused = true
	for branch in get_tree().root.get_children():
		if branch != self:
			_freeze(branch)
	for tween in get_tree().get_processed_tweens():
		tween.pause()
	var directory := "res://" + str(config.directory)
	var before := await _frame_image()
	if before == null or before.is_empty() or before.save_png(directory + "/background.png") != OK:
		get_tree().quit(1)
		return
	var items: Array[CanvasItem] = []
	# Autoloads can own HUDs too. Keep every visual root branch.
	var branches: Array[Node] = []
	for branch in get_tree().root.get_children():
		if branch == self:
			continue
		var branch_items: Array[CanvasItem] = []
		_collect(branch, branch_items)
		if not branch_items.is_empty():
			branches.append(branch)
			items.append_array(branch_items)
	var colors: Array[Color] = []
	var modulates: Array[Color] = []
	var native_count := 0
	for item in items:
		colors.append(item.self_modulate)
		modulates.append(item.modulate)
		item.self_modulate = Color.TRANSPARENT
		item.modulate = Color.WHITE
		if not _needs_reference(item) and (item is Label or item is BaseButton or item is TextureRect or item is Sprite2D):
			native_count += 1
	var transparent := get_viewport().transparent_bg
	get_viewport().transparent_bg = true
	var drawing: Dictionary = {}
	for i in range(items.size()):
		var item := items[i]
		if not _needs_reference(item):
			continue
		item.self_modulate = colors[i]
		var image := await _frame_image()
		item.self_modulate = Color.TRANSPARENT
		drawing[get_tree().root.get_path_to(item)] = {"texture": _texture(image), "transform": item.get_global_transform_with_canvas().affine_inverse()}
	for i in range(items.size()):
		items[i].self_modulate = colors[i]
		items[i].modulate = modulates[i]
	get_viewport().transparent_bg = transparent
	# No scripts, signal connections, groups or instancing metadata.
	var wrapper := Control.new()
	wrapper.name = "CapturedLayout"
	wrapper.set_meta("ui_studio_capture_source", config.sourceScene)
	# Save the actual smoothed camera view, not its still-moving target.
	wrapper.set_meta("ui_studio_canvas_transform", get_viewport().canvas_transform)
	wrapper.size = Vector2(get_viewport().get_visible_rect().size)
	if not transparent:
		var clear_layer := CanvasLayer.new()
		clear_layer.name = "RuntimeBackground"
		clear_layer.layer = -2147483648
		clear_layer.set_meta("ui_studio_reference", true)
		wrapper.add_child(clear_layer)
		var background := ColorRect.new()
		background.name = "RuntimeClearColor"
		background.size = wrapper.size
		background.color = RenderingServer.get_default_clear_color()
		background.set_meta("ui_studio_reference", true)
		background.mouse_filter = Control.MOUSE_FILTER_IGNORE
		clear_layer.add_child(background)
	for branch in branches:
		wrapper.add_child(branch.duplicate(0))
	for node_path in drawing:
		var node := wrapper.get_node(NodePath(node_path)) as CanvasItem
		# A native Label/Button with custom drawing is a reference as a whole:
		# exposing its baked text as editable would leave ghosts after edits.
		node.self_modulate = Color.TRANSPARENT
		node.set_meta("ui_studio_reference", true)
		var reference := Sprite2D.new()
		reference.name = "RuntimeDrawingReference"
		reference.centered = false
		reference.texture = drawing[node_path].texture
		reference.transform = drawing[node_path].transform
		reference.show_behind_parent = true
		reference.set_meta("ui_studio_reference", true)
		node.add_child(reference)
		node.move_child(reference, 0)
	_own(wrapper, wrapper)
	var packed := PackedScene.new()
	if packed.pack(wrapper) != OK or ResourceSaver.save(packed, directory + "/scene.tscn", ResourceSaver.FLAG_BUNDLE_RESOURCES) != OK:
		get_tree().quit(1)
		return
	var result := FileAccess.open(directory + "/capture.json", FileAccess.WRITE)
	result.store_string(JSON.stringify({"sourceScene": config.sourceScene, "nativeNodes": native_count, "userData": OS.get_user_data_dir(), "note": "Unlocked native nodes are editable. Drawing, its ancestors and shared Container layouts stay locked. Custom drawing stays locked in its original layer."}))
	result.close()
	wrapper.free()
	get_tree().quit()

func _freeze(node: Node) -> void:
	node.process_mode = Node.PROCESS_MODE_DISABLED
	for child in node.get_children():
		_freeze(child)

func _collect(node: Node, result: Array[CanvasItem]) -> void:
	# A viewport texture is captured as a whole. Its internal coordinates are
	# unrelated to the root canvas and cannot be edited through this snapshot.
	if node is SubViewport:
		return
	if node is CanvasItem:
		result.append(node)
	for child in node.get_children():
		_collect(child, result)

func _bake(value: Variant) -> Variant:
	if value is Resource:
		if value is Script:
			return null
		var id: int = value.get_instance_id()
		if baked_resources.has(id):
			return baked_resources[id]
		if value is Texture2D:
			var image: Image = value.get_image()
			if image != null and not image.is_empty():
				var texture := _texture(image)
				baked_resources[id] = texture
				return texture
		var copy: Resource = value.duplicate(false)
		copy.set_script(null)
		baked_resources[id] = copy
		for property in copy.get_property_list():
			if property.usage & PROPERTY_USAGE_STORAGE and property.name != "script":
				var current: Variant = copy.get(property.name)
				if current is Resource or current is Array or current is Dictionary:
					copy.set(property.name, _bake(current))
		return copy
	if value is Array:
		var copy: Array = value.duplicate()
		for i in range(copy.size()):
			copy[i] = _bake(copy[i])
		return copy
	if value is Dictionary:
		var copy: Dictionary = value.duplicate()
		for key in copy:
			copy[key] = _bake(copy[key])
		return copy
	return value

func _own(node: Node, root: Node) -> void:
	# duplicate(0) retains scene_file_path. Keeping it would re-instance the
	# original scene alongside our frozen nodes when this snapshot is opened.
	node.scene_file_path = ""
	if node != root:
		node.owner = root
	node.set_script(null)
	node.process_mode = Node.PROCESS_MODE_INHERIT
	if node is Camera2D:
		node.enabled = false
		node.set_meta("ui_studio_reference", true)
	if node is AnimatedSprite2D:
		node.pause()
		node.autoplay = ""
	for property in node.get_property_list():
		if property.usage & PROPERTY_USAGE_STORAGE and property.name != "script":
			var value: Variant = node.get(property.name)
			if value is Resource or value is Array or value is Dictionary:
				node.set(property.name, _bake(value))
	for child in node.get_children():
		if child is AudioStreamPlayer or child is AudioStreamPlayer2D or child is AudioStreamPlayer3D or child is AnimationMixer or child is Timer or child is SubViewport:
			child.free()
		else:
			_own(child, root)
			# Transforming/deleting an ancestor would also alter locked drawing.
			if child.get_meta("ui_studio_reference", false):
				node.set_meta("ui_studio_reference", true)
	# A sibling's minimum size/order can move another child of a Container.
	if node is Container and node.get_meta("ui_studio_reference", false):
		_lock_tree(node)

func _lock_tree(node: Node) -> void:
	node.set_meta("ui_studio_reference", true)
	for child in node.get_children():
		_lock_tree(child)
