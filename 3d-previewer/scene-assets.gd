extends SceneTree
# Runs only against a private, script-free resource snapshot prepared by the Rust host.
var entries: Array = []
var warnings: Array = []
var selected: Array = []
var root_source: Node

func _initialize() -> void:
	var args := OS.get_cmdline_user_args()
	if args.size() != 1:
		quit(2)
		return
	var request = JSON.parse_string(FileAccess.get_file_as_string(args[0]))
	var packed = load("res://" + request.scene)
	if not packed is PackedScene:
		printerr("Scene could not be loaded")
		quit(2)
		return
	root_source = packed.instantiate(PackedScene.GEN_EDIT_STATE_DISABLED)
	selected = request.get("nodes", [])
	var visual := Node3D.new()
	visual.name = "SceneAsset"
	copy_visual(root_source, visual, Transform3D.IDENTITY, ".", false)
	if not selected.is_empty():
		for path in selected:
			if not entries.any(func(entry): return entry.path == path):
				printerr("Selected node no longer exists: " + str(path))
				quit(3)
				return
	if visual.get_child_count() == 0:
		printerr("This selection contains no supported visible geometry")
		quit(4)
		return
	var document := GLTFDocument.new()
	document.image_format = "PNG"
	var state := GLTFState.new()
	var error := document.append_from_scene(visual, state)
	if error == OK:
		error = document.write_to_filesystem(state, request.output + "/preview.glb")
	if error != OK:
		printerr("GLB export failed: " + str(error))
		quit(5)
		return
	var file := FileAccess.open(request.output + "/manifest.json", FileAccess.WRITE)
	var unique_warnings: Array = []
	for warning in warnings:
		var base: String = str(warning).split(": ", true, 1)[0].split("#")[0] + ": " + str(warning).split(": ", true, 1)[1]
		if not unique_warnings.has(base):
			unique_warnings.append(base)
	file.store_string(JSON.stringify({"nodes": entries, "warnings": unique_warnings}))
	file.close()
	visual.free()
	root_source.free()
	quit()

func copy_visual(source: Node, output: Node3D, parent_transform: Transform3D, path: String, parent_hidden: bool) -> void:
	var transform := parent_transform
	var hidden := parent_hidden
	if source is Node3D:
		transform = parent_transform * source.transform
		hidden = hidden or not source.visible
	var start := entries.size()
	var entry := {"path": path, "name": str(source.name), "type": source.get_class(), "meshes": 0, "visible": not hidden, "materials": [], "position": [transform.origin.x, transform.origin.y, transform.origin.z]}
	entries.append(entry)
	var included := selected.is_empty() or selected.any(func(p): return p == "." or path == p or path.begins_with(str(p) + "/"))
	if source is MeshInstance3D and source.mesh != null:
		entry.meshes = 1
		entry.meshKind = source.mesh.get_class()
		if source.has_meta("canopy"):
			entry.name = "树冠 · " + str(source.name)
		for i in source.mesh.get_surface_count():
			var mat = source.get_active_material(i)
			if mat != null:
				entry.materials.append(str(mat.resource_name) if not mat.resource_name.is_empty() else mat.get_class())
		if included and not hidden:
			var mesh := MeshInstance3D.new()
			mesh.mesh = source.mesh
			mesh.material_override = source.material_override
			for i in source.mesh.get_surface_count():
				mesh.set_surface_override_material(i, source.get_surface_override_material(i))
			add_mesh(mesh, output, transform, path)
	elif source is MultiMeshInstance3D and source.multimesh != null and source.multimesh.mesh != null:
		var multi: MultiMesh = source.multimesh
		var count := multi.instance_count if multi.visible_instance_count < 0 else multi.visible_instance_count
		entry.meshes = count
		entry.instances = count
		if included and not hidden:
			if count > 5000:
				warnings.append(path + ": more than 5000 instances; preview omitted")
			else:
				for i in count:
					var mesh := MeshInstance3D.new()
					mesh.mesh = multi.mesh
					mesh.material_override = source.material_override
					if multi.use_colors:
						for surface in mesh.mesh.get_surface_count():
							var material = source.material_override if source.material_override else mesh.mesh.surface_get_material(surface)
							if material is BaseMaterial3D:
								material = material.duplicate()
								material.albedo_color *= multi.get_instance_color(i)
								mesh.material_override = null
								mesh.set_surface_override_material(surface, material)
					add_mesh(mesh, output, transform * multi.get_instance_transform(i), path + "#" + str(i))
	for child in source.get_children():
		var child_path := str(child.name) if path == "." else path + "/" + str(child.name)
		copy_visual(child, output, transform, child_path, hidden)
	for i in range(start + 1, entries.size()):
		# Only direct children's totals; descendants are already accounted for by their parent.
		var p: String = entries[i].path
		if p.get_base_dir() == path or (path == "." and not p.contains("/")):
			entry.meshes += entries[i].meshes
	if entry.meshes == 0:
		entries.remove_at(start)

func add_mesh(mesh: MeshInstance3D, output: Node3D, transform: Transform3D, path: String) -> void:
	mesh.name = "CadreNode_" + path.to_utf8_buffer().hex_encode()
	mesh.set_meta("cadre_node_path", path)
	mesh.transform = transform
	var original_override = mesh.material_override
	if original_override is ShaderMaterial:
		mesh.material_override = null
	for i in mesh.mesh.get_surface_count():
		var material = original_override if original_override else mesh.get_active_material(i)
		if material is ShaderMaterial:
			warnings.append(path + ": custom shader is not reproduced in the PBR preview")
			var fallback := StandardMaterial3D.new()
			fallback.albedo_color = Color("9e94bd")
			mesh.set_surface_override_material(i, fallback)
	output.add_child(mesh)
	mesh.owner = output
