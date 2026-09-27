extends SceneTree

const MAX_REQUEST_BYTES := 8 * 1024 * 1024
const CONTROL_PROPERTIES := {
	"position": true, "size": true, "rotation": true, "rotation_degrees": true,
	"scale": true, "pivot_offset": true, "anchor_left": true, "anchor_top": true,
	"anchor_right": true, "anchor_bottom": true, "offset_left": true, "offset_top": true,
	"offset_right": true, "offset_bottom": true, "grow_horizontal": true,
	# Serialized, and it decides whether offsets or the parent Container win.
	# A Control moved out of a Container keeps `layout_mode = 2` otherwise, and
	# every offset the design specifies is ignored.
	"layout_mode": true,
	"grow_vertical": true, "custom_minimum_size": true, "size_flags_horizontal": true,
	"size_flags_vertical": true, "size_flags_stretch_ratio": true, "visible": true,
	"z_index": true, "z_as_relative": true, "modulate": true, "self_modulate": true,
}
const NODE2D_PROPERTIES := {
	"position": true, "rotation": true, "rotation_degrees": true, "scale": true,
	"skew": true, "visible": true, "z_index": true, "z_as_relative": true,
	"modulate": true, "self_modulate": true,
}
const CONTAINER_OVERRIDDEN_PROPERTIES := {
	"position": true, "size": true, "anchor_left": true, "anchor_top": true,
	"anchor_right": true, "anchor_bottom": true, "offset_left": true,
	"offset_top": true, "offset_right": true, "offset_bottom": true,
}
const STATIC_BINDING_METADATA := "_dsh_static_visual_bindings"

var server := TCPServer.new()
var peer: StreamPeerTCP
var receive_buffer := PackedByteArray()
var expected_token := ""
var authenticated := false
var host_lease_established := false
var shutting_down := false
var busy := false

func _initialize() -> void:
	var arguments := OS.get_cmdline_user_args()
	var port := int(_argument(arguments, "--port", "0"))
	expected_token = _argument(arguments, "--token", "")
	if port <= 0 or expected_token.is_empty():
		printerr("dsh worker requires --port and --token")
		quit(64)
		return
	var error := server.listen(port, "127.0.0.1")
	if error != OK:
		printerr("dsh worker listen failed: ", error)
		quit(70)
		return
	DisplayServer.window_set_flag(DisplayServer.WINDOW_FLAG_NO_FOCUS, true)
	if OS.get_name() != "macOS":
		DisplayServer.window_set_mode(DisplayServer.WINDOW_MODE_MINIMIZED)

func _argument(arguments: PackedStringArray, key: String, fallback: String) -> String:
	for index in arguments.size():
		if arguments[index] == key and index + 1 < arguments.size():
			return arguments[index + 1]
	return fallback

func _process(_delta: float) -> bool:
	if peer == null and server.is_connection_available():
		peer = server.take_connection()
		peer.set_no_delay(true)
		authenticated = false
	if peer != null:
		peer.poll()
		if peer.get_status() != StreamPeerTCP.STATUS_CONNECTED:
			var host_was_connected := host_lease_established
			_disconnect()
			if host_was_connected and not shutting_down:
				call_deferred("_orphan_shutdown")
		else:
			_read_available()
	return false

func _read_available() -> void:
	var available := peer.get_available_bytes()
	if available <= 0:
		return
	var result := peer.get_data(available)
	if result[0] != OK:
		_disconnect()
		return
	receive_buffer.append_array(result[1])
	if receive_buffer.size() > MAX_REQUEST_BYTES:
		_disconnect()
		return
	while true:
		var newline := receive_buffer.find(10)
		if newline < 0:
			return
		var line := receive_buffer.slice(0, newline).get_string_from_utf8()
		receive_buffer = receive_buffer.slice(newline + 1)
		_handle_line(line)

func _handle_line(line: String) -> void:
	var parser := JSON.new()
	if parser.parse(line) != OK or not (parser.data is Dictionary):
		_send({"id": "", "ok": false, "error": {"code": "BAD_JSON", "message": "Invalid JSON request."}})
		return
	var request: Dictionary = parser.data
	if not authenticated:
		if _constant_time_equal(str(request.get("token", "")), expected_token):
			authenticated = true
			host_lease_established = true
		else:
			_disconnect()
		return
	var request_id := str(request.get("id", ""))
	var action := str(request.get("action", ""))
	if action == "shutdown":
		shutting_down = true
		_send({"id": request_id, "ok": true})
		call_deferred("_shutdown")
		return
	if action != "render":
		_send({"id": request_id, "ok": false, "error": {"code": "NO_ACTION", "message": "Unsupported worker action."}})
		return
	if busy:
		_send({"id": request_id, "ok": false, "error": {"code": "WORKER_BUSY", "message": "A render is already in progress."}})
		return
	busy = true
	_render_and_reply(request_id, request)

func _shutdown() -> void:
	quit()

func _orphan_shutdown() -> void:
	quit()

func _render_and_reply(request_id: String, request: Dictionary) -> void:
	var result := await _render_scene(request)
	if result.get("ok", false):
		_send({"id": request_id, "ok": true, "value": result.value})
	else:
		_send({"id": request_id, "ok": false, "error": result.error})
	busy = false

func _render_scene(request: Dictionary) -> Dictionary:
	var scene_path := str(request.get("scenePath", ""))
	if scene_path.is_empty() or scene_path.begins_with("/") or scene_path.contains("..") or not scene_path.ends_with(".tscn"):
		return _failure("INVALID_SCENE", "Worker rejected the scene path.")
	var packed := ResourceLoader.load("res://" + scene_path, "PackedScene", ResourceLoader.CACHE_MODE_IGNORE) as PackedScene
	if packed == null:
		return _failure("SCENE_LOAD_FAILED", "Godot could not load the sanitized text scene.")
	var scene := packed.instantiate(PackedScene.GEN_EDIT_STATE_DISABLED)
	if scene == null:
		return _failure("SCENE_INSTANTIATE_FAILED", "Godot could not instantiate the sanitized text scene.")
	var requested_viewport: Dictionary = request.get("viewport", {})
	var width := clampi(int(requested_viewport.get("width", 1152)), 64, 4096)
	var height := clampi(int(requested_viewport.get("height", 648)), 64, 4096)
	var viewport := SubViewport.new()
	viewport.size = Vector2i(width, height)
	viewport.disable_3d = true
	viewport.transparent_bg = true
	viewport.render_target_update_mode = SubViewport.UPDATE_ALWAYS
	root.add_child(viewport)
	viewport.add_child(scene)
	if scene.has_meta("ui_studio_canvas_transform"):
		viewport.canvas_transform = scene.get_meta("ui_studio_canvas_transform")

	var diagnostics: Array = []
	_apply_static_visual_bindings(scene, diagnostics)
	for raw_operation in request.get("operations", []):
		if raw_operation is Dictionary:
			# A GDScript runtime error aborts the handler without anything the
			# host can observe — on macOS the worker's stderr is not even
			# captured. Verifying the outcome converts that class of failure
			# into a diagnostic instead of a preview that quietly disagrees
			# with the patch it was given.
			#
			# An abort returns null, which is falsy — the same as a deliberate
			# refusal. Distinguishing them by the diagnostic a refusal always
			# writes keeps verification running for exactly the silent-failure
			# case it exists to catch.
			var before_count := diagnostics.size()
			var applied: Variant = _apply_operation(scene, raw_operation, diagnostics)
			if applied == true or diagnostics.size() == before_count:
				_verify_operation(scene, raw_operation, diagnostics)

	# Containers and anchors settle on the next process frame.
	await process_frame
	viewport.render_target_update_mode = SubViewport.UPDATE_ONCE
	await process_frame
	RenderingServer.force_draw(false)
	RenderingServer.force_sync()
	# Snapshot after the exact layout/draw cycle used for the PNG. Capturing
	# before this draw reports the first sibling's stale geometry for every
	# Container child even though the rendered pixels are already separated.
	var nodes: Array = []
	_snapshot_node(scene, "/" + scene.name, nodes, diagnostics)
	_report_offscreen(nodes, Vector2(width, height), diagnostics)
	var target_image := viewport.get_texture().get_image()
	if target_image == null or target_image.is_empty():
		viewport.free()
		return _failure("EMPTY_RENDER", "Godot produced an empty image.")
	var target_alpha_coverage := _alpha_coverage(target_image)
	var context_applied := false
	var raw_context: Variant = request.get("context")
	if raw_context is Dictionary:
		var context: Dictionary = raw_context
		var only_when_sparse := bool(context.get("onlyWhenSparse", true))
		if not only_when_sparse or target_alpha_coverage < 0.60:
			context_applied = _add_preview_context(viewport, context, Vector2(width, height), diagnostics)
			if context_applied:
				viewport.render_target_update_mode = SubViewport.UPDATE_ONCE
				await process_frame
				RenderingServer.force_draw(false)
				RenderingServer.force_sync()
	var image := viewport.get_texture().get_image() if context_applied else target_image
	var png := image.save_png_to_buffer()
	viewport.free()
	return {
		"ok": true,
		"value": {
			"pngBase64": Marshalls.raw_to_base64(png),
			"nodes": nodes,
			"diagnostics": diagnostics,
			"targetAlphaCoverage": target_alpha_coverage,
			"contextApplied": context_applied,
		},
	}

func _alpha_coverage(source: Image) -> float:
	var sample := source.duplicate()
	sample.resize(64, 64, Image.INTERPOLATE_NEAREST)
	var opaque := 0
	for y in range(sample.get_height()):
		for x in range(sample.get_width()):
			if sample.get_pixel(x, y).a > 0.05:
				opaque += 1
	return float(opaque) / float(maxi(1, sample.get_width() * sample.get_height()))

func _add_preview_context(viewport: SubViewport, context: Dictionary, size: Vector2, diagnostics: Array) -> bool:
	var mode := str(context.get("mode", ""))
	var layer := CanvasLayer.new()
	layer.layer = -100
	layer.name = "_DshPreviewContext"
	var background := TextureRect.new()
	background.position = Vector2.ZERO
	background.size = size
	background.mouse_filter = Control.MOUSE_FILTER_IGNORE
	background.expand_mode = TextureRect.EXPAND_IGNORE_SIZE
	background.stretch_mode = TextureRect.STRETCH_KEEP_ASPECT_COVERED
	if mode == "solid":
		background.self_modulate = Color.from_string(str(context.get("color", "#263044")), Color("263044"))
		var pixel := Image.create(1, 1, false, Image.FORMAT_RGBA8)
		pixel.fill(Color.WHITE)
		background.texture = ImageTexture.create_from_image(pixel)
	elif mode == "asset":
		var resource_path := str(context.get("resourcePath", ""))
		if resource_path.is_empty() or resource_path.begins_with("/") or resource_path.contains(".."):
			_diagnostic(diagnostics, "warning", "PREVIEW_CONTEXT_REJECTED", "The read-only preview background path was rejected.", "")
			layer.free()
			return false
		var texture := ResourceLoader.load("res://" + resource_path, "Texture2D", ResourceLoader.CACHE_MODE_IGNORE) as Texture2D
		# A background discovered through a script/manifest may not be referenced
		# by any sanitized scene, so it can legitimately have no imported cache.
		# Decode passive image bytes directly as a safe fallback; this never loads
		# project scripts or writes into the source project.
		if texture == null:
			var source_image := Image.new()
			if source_image.load("res://" + resource_path) == OK:
				texture = ImageTexture.create_from_image(source_image)
		if texture == null:
			_diagnostic(diagnostics, "warning", "PREVIEW_CONTEXT_MISSING", "The read-only preview background could not be loaded.", "")
			layer.free()
			return false
		background.texture = texture
	else:
		layer.free()
		return false
	layer.add_child(background)
	viewport.add_child(layer)
	return true

func _apply_static_visual_bindings(node: Node, diagnostics: Array) -> void:
	var raw_bindings: Variant = node.get_meta(STATIC_BINDING_METADATA, [])
	if raw_bindings is Array:
		for raw_binding in raw_bindings:
			if not (raw_binding is Dictionary):
				continue
			var binding: Dictionary = raw_binding
			var node_path := str(binding.get("nodePath", ""))
			var property := str(binding.get("property", ""))
			if node_path.is_empty() or node_path.begins_with("/") or node_path.contains("..") or property != "texture":
				_diagnostic(diagnostics, "warning", "STATIC_BINDING_REJECTED", "Rejected an unsafe static visual binding.", "/" + node.name)
				continue
			var target := node.get_node_or_null(NodePath(node_path))
			var value: Variant = binding.get("value")
			if target is TextureRect and (value == null or value is Texture2D):
				target.texture = value
			else:
				_diagnostic(diagnostics, "warning", "STATIC_BINDING_REJECTED", "Static texture binding target or value was incompatible.", "/" + node.name + "/" + node_path)
	for child in node.get_children():
		_apply_static_visual_bindings(child, diagnostics)

## Returns true when the operation was applied, false when it was refused.
func _apply_operation(scene: Node, operation: Dictionary, diagnostics: Array) -> bool:
	var kind := str(operation.get("kind", ""))
	var node_path := str(operation.get("nodePath", ""))
	var nodes := _node_map(scene)
	var node: Node = nodes.get(node_path)
	if node != null and node.get_meta("ui_studio_reference", false):
		_diagnostic(diagnostics, "error", "REFERENCE_LOCKED", "Runtime drawing is a locked visual reference, not an editable node.", node_path)
		return false
	if node == null:
		_diagnostic(diagnostics, "warning", "PATCH_NODE_MISSING", "Patch node no longer exists.", node_path)
		return false
	match kind:
		"set_properties":
			var values: Dictionary = operation.get("after", {})
			# Containers lay out Control children only; a Node2D child keeps its
			# own transform, so rejecting its position would make it unmovable.
			var container_managed := node is Control and node.get_parent() is Container
			for property in values:
				var name := str(property)
				if not _property_allowed(node, name):
					_diagnostic(diagnostics, "warning", "PROPERTY_REJECTED", "Property is outside the layout allowlist: " + name, node_path)
					continue
				# A Container recomputes its children's geometry every layout
				# pass, so these assignments are discarded a frame later. Say so
				# instead of silently producing an operation that does nothing.
				if container_managed and CONTAINER_OVERRIDDEN_PROPERTIES.has(name):
					_diagnostic(diagnostics, "warning", "CONTAINER_PROPERTY_IGNORED", "Parent Container overwrites " + name + "; use order, size flags or custom_minimum_size instead.", node_path)
					continue
				node.set(name, _decode_value(values[property]))
		"reorder":
			if node == scene or node.get_parent() == null:
				_diagnostic(diagnostics, "warning", "ROOT_OPERATION_REJECTED", "The scene root cannot be reordered.", node_path)
				return false
			var target_index := clampi(int(operation.get("toIndex", 0)), 0, node.get_parent().get_child_count() - 1)
			node.get_parent().move_child(node, target_index)
			if node.get_index() != target_index:
				_diagnostic(diagnostics, "error", "OPERATION_NOT_APPLIED", "The preview did not reorder this node.", node_path)
				return false
		"reparent":
			var parent_path := str(operation.get("toParentPath", ""))
			var new_parent: Node = nodes.get(parent_path)
			if new_parent is Container and new_parent.get_meta("ui_studio_reference", false):
				_diagnostic(diagnostics, "error", "REFERENCE_LOCKED", "This Container includes locked captured drawing.", node_path)
				return false
			# `is_ancestor_of` is the Godot 4 spelling. Calling a method that
			# does not exist aborts this entire function without raising
			# anything the host can see, which is how reparent shipped as a
			# silent no-op.
			if node == scene or new_parent == null or new_parent == node or node.is_ancestor_of(new_parent):
				_diagnostic(diagnostics, "warning", "REPARENT_REJECTED", "Invalid or cyclic reparent operation.", node_path)
				return false
			# Godot renames a node that collides with a sibling, so the design
			# would silently describe a different node than the one that moved.
			var intended := str(node.name)
			var occupied := new_parent.get_node_or_null(NodePath(intended)) != null
			node.reparent(new_parent, true)
			new_parent.move_child(node, clampi(int(operation.get("toIndex", 0)), 0, new_parent.get_child_count() - 1))
			if node.get_parent() != new_parent:
				_diagnostic(diagnostics, "error", "REPARENT_FAILED", "Godot did not move this node under " + parent_path + ".", node_path)
				return false
			if str(node.name) != intended:
				if occupied:
					_diagnostic(diagnostics, "error", "NAME_COLLISION", parent_path + " already has a child named " + intended + "; Godot renamed the moved node to " + str(node.name) + ". Rename one of them before exporting.", parent_path + "/" + str(node.name))
				else:
					_diagnostic(diagnostics, "error", "NAME_REWRITTEN", "Godot rewrote the node name " + intended + " to " + str(node.name) + "; Godot node names cannot contain . : @ / or %.", parent_path + "/" + str(node.name))
				return false
		"duplicate":
			if node == scene:
				_diagnostic(diagnostics, "warning", "ROOT_OPERATION_REJECTED", "The scene root cannot be duplicated.", node_path)
				return false
			var parent_path := str(operation.get("parentPath", ""))
			var duplicate_parent: Node = nodes.get(parent_path)
			if duplicate_parent is Container and duplicate_parent.get_meta("ui_studio_reference", false):
				_diagnostic(diagnostics, "error", "REFERENCE_LOCKED", "This Container includes locked captured drawing.", node_path)
				return false
			if duplicate_parent == null:
				_diagnostic(diagnostics, "warning", "PARENT_MISSING", "Duplicate parent no longer exists.", node_path)
				return false
			var intended_name := str(operation.get("newName", str(node.name) + "Copy"))
			var name_taken := duplicate_parent.get_node_or_null(NodePath(intended_name)) != null
			var copy := node.duplicate()
			copy.name = intended_name
			duplicate_parent.add_child(copy)
			duplicate_parent.move_child(copy, clampi(int(operation.get("toIndex", 0)), 0, duplicate_parent.get_child_count() - 1))
			if str(copy.name) != intended_name:
				if name_taken:
					_diagnostic(diagnostics, "error", "NAME_COLLISION", parent_path + " already has a child named " + intended_name + "; Godot named the copy " + str(copy.name) + " instead.", parent_path + "/" + str(copy.name))
				else:
					_diagnostic(diagnostics, "error", "NAME_REWRITTEN", "Godot rewrote the copy name " + intended_name + " to " + str(copy.name) + "; Godot node names cannot contain . : @ / or %.", parent_path + "/" + str(copy.name))
				return false
		"delete":
			if node == scene:
				_diagnostic(diagnostics, "warning", "ROOT_OPERATION_REJECTED", "The scene root cannot be deleted.", node_path)
				return false
			node.free()
		_:
			_diagnostic(diagnostics, "warning", "OPERATION_REJECTED", "Unknown layout operation.", node_path)
			return false
	return true

func _verify_operation(scene: Node, operation: Dictionary, diagnostics: Array) -> void:
	var kind := str(operation.get("kind", ""))
	var node_path := str(operation.get("nodePath", ""))
	var nodes := _node_map(scene)
	match kind:
		# `reparent` verifies itself inline against the parent it was handed,
		# which is exact; matching on a path here would be satisfied by a
		# same-named node that never moved.
		"duplicate":
			# Must match the default `_apply_operation` uses, or a successful
			# duplicate reports itself as not applied.
			var source: Node = nodes.get(node_path)
			var fallback := (str(source.name) if source != null else node_path.get_file()) + "Copy"
			var copy_path := str(operation.get("parentPath", "")) + "/" + str(operation.get("newName", fallback))
			if not nodes.has(copy_path):
				_diagnostic(diagnostics, "error", "OPERATION_NOT_APPLIED", "The preview did not create " + copy_path + ".", node_path)
		"delete":
			if nodes.has(node_path):
				_diagnostic(diagnostics, "error", "OPERATION_NOT_APPLIED", "The preview did not delete this node.", node_path)

func _node_map(scene: Node) -> Dictionary:
	var result := {}
	_map_node(scene, "/" + scene.name, result)
	return result

func _map_node(node: Node, node_path: String, result: Dictionary) -> void:
	result[node_path] = node
	for child in node.get_children():
		_map_node(child, node_path + "/" + child.name, result)

func _property_allowed(node: Node, property: String) -> bool:
	if property == "text":
		return _has_text_property(node)
	if property == "theme_override_font_sizes/font_size" or property == "theme_override_colors/font_color":
		return node is Label or node is Button
	if node is Control:
		return CONTROL_PROPERTIES.has(property)
	if node is Node2D:
		return NODE2D_PROPERTIES.has(property)
	return false

func _has_text_property(node: Node) -> bool:
	# Labels, buttons and text inputs expose a serialized String `text`
	# property; assigning it never executes project code.
	return node is Control and "text" in node and node.get("text") is String

func _decode_value(value: Variant) -> Variant:
	if value is Dictionary:
		match str(value.get("type", "")):
			"Vector2": return Vector2(float(value.get("x", 0)), float(value.get("y", 0)))
			"Color": return Color(float(value.get("r", 0)), float(value.get("g", 0)), float(value.get("b", 0)), float(value.get("a", 1)))
			"Rect2": return Rect2(float(value.get("x", 0)), float(value.get("y", 0)), float(value.get("width", 0)), float(value.get("height", 0)))
	return value

func _snapshot_node(node: Node, node_path: String, nodes: Array, diagnostics: Array) -> void:
	var kind := "structural"
	var editable := false
	if node.get_class() == "TileMap" or node.get_class() == "TileMapLayer":
		kind = "unsupported"
		_diagnostic(diagnostics, "warning", "NODE_UNSUPPORTED", "TileMap editing is outside this MVP.", node_path)
	elif node is Control:
		kind = "control"
		editable = true
	elif node is Node2D:
		kind = "node2d"
		editable = true
	elif node is CanvasItem:
		kind = "canvas"

	var child_paths: Array = []
	for child in node.get_children():
		child_paths.append(node_path + "/" + child.name)
	var container_managed := node is Control and node.get_parent() is Container
	var inherited := not node.scene_file_path.is_empty() and node_path.count("/") > 1
	var reason := ""
	if node.get_meta("ui_studio_reference", false):
		editable = false
		reason = "Locked to preserve captured drawing, its ancestors, or a shared Container layout. Edit unlocked native nodes or create a new asset layout."
	elif container_managed:
		reason = "Parent Container controls child geometry; edit order, size flags and custom minimum size."
	elif not editable:
		reason = "This node has no editable 2D/UI layout properties in the MVP."
	var button := node as Button
	if button != null and node.get_class() == "Button" and button.icon == null and button.get_theme_color("font_color").a == 0 and button.get_theme_stylebox("normal") is StyleBoxEmpty:
		var appearance := "This button's normal text and background are transparent. Moving it changes its input region; artwork drawn by its parent stays in place."
		reason = (reason + " " if not reason.is_empty() else "") + appearance
		_diagnostic(diagnostics, "info", "TRANSPARENT_BUTTON", appearance, node_path)
	if node.has_meta("ui_studio_capture_source"):
		_diagnostic(diagnostics, "info", "RUNTIME_CAPTURE", "Captured " + str(node.get_meta("ui_studio_capture_source")) + ": unlocked native nodes are editable. Drawing, its ancestors and shared Container layouts are locked. This is a snapshot, not a live game.", node_path)
		diagnostics[-1]["sourcePath"] = str(node.get_meta("ui_studio_capture_source"))
	var canvas_item := node as CanvasItem
	var local_transform := _transform_value(canvas_item.get_transform()) if canvas_item != null else _transform_value(Transform2D.IDENTITY)
	var global_transform := _transform_value(canvas_item.get_global_transform_with_canvas()) if canvas_item != null else _transform_value(Transform2D.IDENTITY)
	nodes.append({
		"path": node_path,
		"parentPath": null if node.get_parent() == null or node.get_parent() is SubViewport else node_path.get_base_dir(),
		"name": str(node.name),
		"type": node.get_class(),
		"kind": kind,
		"childIndex": node.get_index(),
		"children": child_paths,
		# CanvasLayer is not a CanvasItem but does have a real `visible` that
		# hides everything beneath it — and HUDs are routinely rooted in one.
		"visible": canvas_item.visible if canvas_item != null else (node.visible if node is CanvasLayer else true),
		"bounds": _bounds(node),
		"localTransform": local_transform,
		"globalTransform": global_transform,
		"properties": _layout_properties(node),
		"constraints": {
			"containerManaged": container_managed,
			"inherited": inherited,
			"editable": editable,
			"reason": reason,
		},
	})
	for child in node.get_children():
		_snapshot_node(child, node_path + "/" + child.name, nodes, diagnostics)

func _visible_in_tree(entry: Dictionary, by_path: Dictionary) -> bool:
	var current: Variant = entry
	while current is Dictionary:
		var node_entry: Dictionary = current
		if not node_entry.get("visible", false):
			return false
		var parent_path: Variant = node_entry.get("parentPath")
		if not (parent_path is String) or not by_path.has(parent_path):
			return true
		current = by_path[parent_path]
	return true

# Switching design resolution silently pushes anchor-0 subtrees out of frame,
# which reads as an empty canvas. Name the nodes that left so the designer can
# re-anchor them instead of hunting for a rendering bug.
func _report_offscreen(nodes: Array, viewport_size: Vector2, diagnostics: Array) -> void:
	var frame := Rect2(Vector2.ZERO, viewport_size)
	var by_path := {}
	for entry in nodes:
		by_path[str((entry as Dictionary).get("path", ""))] = entry
	var offscreen: Array = []
	for entry in nodes:
		var node_entry: Dictionary = entry
		# A hidden subtree parked outside the frame — a pause menu or dialog —
		# is never drawn, so warning about its children is pure noise.
		if not _visible_in_tree(node_entry, by_path):
			continue
		if str(node_entry.get("kind", "")) not in ["control", "node2d"]:
			continue
		var bounds: Dictionary = node_entry.get("bounds", {})
		var width := float(bounds.get("width", 0.0))
		var height := float(bounds.get("height", 0.0))
		if width <= 0.0 or height <= 0.0:
			continue
		var rect := Rect2(float(bounds.get("x", 0.0)), float(bounds.get("y", 0.0)), width, height)
		if not frame.intersects(rect):
			offscreen.append(str(node_entry.get("path", "")))
	if offscreen.is_empty():
		return
	var listed: Array = offscreen.slice(0, 5)
	var suffix := "" if offscreen.size() <= 5 else " and %d more" % (offscreen.size() - 5)
	_diagnostic(diagnostics, "warning", "NODE_OFFSCREEN",
		"%d node%s lie entirely outside the %d×%d design viewport: %s%s." % [
			offscreen.size(), "" if offscreen.size() == 1 else "s",
			int(viewport_size.x), int(viewport_size.y), ", ".join(listed), suffix,
		])
	# Per-node entries let the inspector explain a specific node the designer
	# selected; the client only surfaces these for the current selection.
	for node_path in offscreen:
		_diagnostic(diagnostics, "warning", "NODE_OFFSCREEN",
			"This node lies entirely outside the %d×%d design viewport." % [int(viewport_size.x), int(viewport_size.y)],
			node_path)

func _layout_properties(node: Node) -> Dictionary:
	var result := {}
	var properties := CONTROL_PROPERTIES if node is Control else NODE2D_PROPERTIES if node is Node2D else {}
	for property in properties:
		result[property] = _encode_value(node.get(property))
	if _has_text_property(node):
		result["text"] = node.get("text")
	# These theme items are shared by Label, Button and their native subclasses.
	# Read resolved values so inherited/default themes are editable before a local override exists.
	if node is Label or node is Button:
		var control := node as Control
		result["theme_override_font_sizes/font_size"] = control.get_theme_font_size("font_size")
		result["theme_override_colors/font_color"] = _encode_value(control.get_theme_color("font_color"))
	return result

func _encode_value(value: Variant) -> Variant:
	if value is Vector2:
		return {"type": "Vector2", "x": value.x, "y": value.y}
	if value is Color:
		return {"type": "Color", "r": value.r, "g": value.g, "b": value.b, "a": value.a}
	if value is Rect2:
		return {"type": "Rect2", "x": value.position.x, "y": value.position.y, "width": value.size.x, "height": value.size.y}
	if value is int or value is float or value is bool or value is String:
		return value
	return null

func _transform_value(value: Transform2D) -> Dictionary:
	return {
		"type": "Transform2D",
		"x": _encode_value(value.x),
		"y": _encode_value(value.y),
		"origin": _encode_value(value.origin),
	}

func _bounds(node: Node) -> Dictionary:
	if not (node is CanvasItem):
		return {"x": 0.0, "y": 0.0, "width": 0.0, "height": 0.0}
	var local_rect := Rect2(Vector2.ZERO, Vector2.ZERO)
	if node is Control:
		local_rect = Rect2(Vector2.ZERO, node.size)
	elif node.has_method("get_rect"):
		var value: Variant = node.call("get_rect")
		if value is Rect2:
			local_rect = value
	elif node is Polygon2D and not node.polygon.is_empty():
		local_rect = _points_rect(node.polygon)
	elif node is Line2D and not node.points.is_empty():
		local_rect = _points_rect(node.points).grow(node.width * 0.5)
	var canvas_item := node as CanvasItem
	var transform: Transform2D = canvas_item.get_global_transform_with_canvas()
	var corners := [
		transform * local_rect.position,
		transform * Vector2(local_rect.end.x, local_rect.position.y),
		transform * local_rect.end,
		transform * Vector2(local_rect.position.x, local_rect.end.y),
	]
	var minimum: Vector2 = corners[0]
	var maximum: Vector2 = corners[0]
	for point in corners:
		minimum = minimum.min(point)
		maximum = maximum.max(point)
	return {"x": minimum.x, "y": minimum.y, "width": maximum.x - minimum.x, "height": maximum.y - minimum.y}

func _points_rect(points: PackedVector2Array) -> Rect2:
	var minimum := points[0]
	var maximum := points[0]
	for point in points:
		minimum = minimum.min(point)
		maximum = maximum.max(point)
	return Rect2(minimum, maximum - minimum)

func _diagnostic(diagnostics: Array, severity: String, code: String, message: String, node_path: String = "") -> void:
	var value := {"severity": severity, "code": code, "message": message}
	if not node_path.is_empty():
		value.nodePath = node_path
	diagnostics.append(value)

func _failure(code: String, message: String) -> Dictionary:
	return {"ok": false, "error": {"code": code, "message": message, "issues": []}}

func _send(message: Dictionary) -> void:
	if peer != null:
		peer.put_data((JSON.stringify(message) + "\n").to_utf8_buffer())

func _disconnect() -> void:
	if peer != null:
		peer.disconnect_from_host()
	peer = null
	receive_buffer.clear()
	authenticated = false

func _constant_time_equal(left: String, right: String) -> bool:
	var left_bytes := left.to_utf8_buffer()
	var right_bytes := right.to_utf8_buffer()
	var diff := left_bytes.size() ^ right_bytes.size()
	var length := maxi(left_bytes.size(), right_bytes.size())
	for index in length:
		var a := left_bytes[index] if index < left_bytes.size() else 0
		var b := right_bytes[index] if index < right_bytes.size() else 0
		diff |= a ^ b
	return diff == 0
