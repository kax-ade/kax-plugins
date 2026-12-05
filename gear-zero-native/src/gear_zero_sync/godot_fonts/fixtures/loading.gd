extends CanvasLayer
## The game's loading cover, and the way a 3D game gets from it to its first view without freezing
## the page that plays it.
##
## In a browser, the first frame that draws a material compiles that material's shaders, and a Web
## export runs a frame as one task the page cannot draw over. A world shown all at once freezes the
## page for as long as all of its shaders take: a second or two on a Mac, 15 to 20 on a phone, and up
## to a minute on a Windows laptop, where every shader goes through Direct3D. A material the player
## first meets mid-run (the first night, the first enemy, the first explosion) freezes the game
## there instead. So the game builds behind this cover, shows its world a few materials a frame
## (reveal), draws once everything that only appears later (warm), and only then lifts the cover:
##
##     func _ready() -> void:
##         Loading.begin()
##         await Loading.next_frame()     # the cover is the page's first frame
##         await _build()                 # the level, the player, the HUD, paced
##         await Loading.reveal(self)     # shown a few materials a frame
##         await Loading.warm(_later())   # one of each later thing, drawn once and freed
##         Loading.finish()
##
## The game is paused under the cover, so nothing of it moves while it loads and every run reaches
## finish() in the same state; a pause key the game reads lifts nothing until the cover does. Each
## step moves the cover's line, and on the Web tells the page framing the game how far it is (Gear
## Zero's loading protocol), so the page says the game is still getting ready instead of leaving the
## player at a loading bar that has stopped. A frame that only shows materials drawn before costs
## nothing, so a fast machine is through in a few frames; how much a frame shows grows and shrinks
## with what each frame really costs. A long build is paced too: _build() awaits pace() between the
## things it makes, and the page draws the cover, its line moving, whenever a frame has built for
## long enough.

## The ground and the progress line of Gear Zero's loading page: the cover carries on from it.
const GROUND := Color("#131d20")
const LINE := Color("#80eaff")
## How long a frame may take, in milliseconds, before the next shows fewer materials.
const FRAME_BUDGET_MS := 250.0
## The most sets of materials one frame shows.
const MOST_A_FRAME := 16
## How long a build may run in one frame, in milliseconds, before pace() lets the page draw.
const BUILD_SLICE_MS := 100.0
## Where the cover's line heads while the game builds: each frame pace() lets the page draw takes it
## a tenth of the rest of the way there, and reveal() goes on from where it stands.
const BUILD_SHARE := 0.2
## The least a frame that compiles nothing is taken to cost, in milliseconds: one frame of a 60 Hz
## screen. A page that once drew two frames back to back, catching up, would otherwise set the bar
## below what any real frame costs, and warm() would never draw more than one thing a frame.
const EMPTY_LEAST_MS := 1000.0 / 60.0
## What the page's console says of shaders the world holds more than one of with the same code.
const MADE_AGAIN := "Gear Zero: %d shaders have the same code, and each compiles on its own: make it once and share it (it begins \"%s\")."
## How far in front of the camera warm() puts what it draws, in metres.
const WARM_DISTANCE := 2.0
## The render layer warm() draws on (layer 20, the last), so its light lights only what it warms.
const WARM_LAYER := 1 << 19

var _line: ColorRect
var _track: ColorRect
var _shown := 0.0
var _steps := -1
## Which loading this is: a scene loaded again (a new run) starts a new one, and the old one's
## steps stop where they are.
var _loading := 0
## Whether the game was paused when the cover went up, so finish() leaves it as it was.
var _was_paused := false
## The cheapest frame seen yet, in milliseconds: what a frame costs that compiles nothing.
var _empty_ms := INF
## Copies of world shapes reveal() found out of the camera's sight, for warm() to draw.
var _unseen: Array[Node3D] = []
## What warm() drew, kept for the game's whole life: a material nobody holds is freed with its
## compiled shaders, and the next of that thing would compile them again.
var _kept := {}
## Whether begin() stopped the window drawing 3D, for reveal() to start again. The cover hides the
## world but does not stop it being drawn, so a world the scene file already holds would otherwise
## compile all of its shaders in the cover's first frame.
var _world_off := false
## The frame the build last let the page draw before, and when that frame began building.
var _slice_frame := -1
var _slice_usec := 0


func _ready() -> void:
	layer = 128
	process_mode = Node.PROCESS_MODE_ALWAYS
	var ground := ColorRect.new()
	ground.color = GROUND
	ground.set_anchors_and_offsets_preset(Control.PRESET_FULL_RECT)
	add_child(ground)
	_track = ColorRect.new()
	_track.color = Color(LINE, 0.18)
	_track.set_anchors_and_offsets_preset(Control.PRESET_CENTER)
	_track.offset_left = -120.0
	_track.offset_right = 120.0
	_track.offset_top = -1.5
	_track.offset_bottom = 1.5
	add_child(_track)
	_line = ColorRect.new()
	_line.color = LINE
	_line.anchor_bottom = 1.0
	_line.anchor_right = 0.0
	_track.add_child(_line)
	visible = false
	_holding(false)


## Put the cover over the game and pause it, the line at the start. The next frame the page draws
## is the cover.
func begin() -> void:
	_loading += 1
	_shown = 0.0
	_steps = -1
	for copy in _unseen:
		if is_instance_valid(copy):
			copy.free()
	_unseen.clear()
	if not visible:
		_was_paused = get_tree().paused
	get_tree().paused = true
	visible = true
	_holding(true)
	_world(false)
	_show(0.0)


## The cover's line at `fraction` (0 to 1) of the way, and the page told.
func progress(fraction: float) -> void:
	_show(clampf(fraction, _shown, 1.0))


## Lift the cover: the game runs, paused or not as it was when the cover went up.
func finish() -> void:
	_show(1.0)
	_world(true)
	visible = false
	_holding(false)
	get_tree().paused = _was_paused
	_report("'ready'")


## Wait until a frame has been drawn since this was called (the frame after next, so the one in
## between drew what the caller just added).
func next_frame() -> void:
	var started := Time.get_ticks_usec()
	await get_tree().process_frame
	await get_tree().process_frame
	_empty_ms = minf(_empty_ms, (Time.get_ticks_usec() - started) / 1000.0)
	_new_slice()


## Let the page draw a frame once this one has built for BUILD_SLICE_MS, moving the cover's line a
## little; return at once while it has not. A build that makes many things (a level's rows, a town's
## buildings, a forest's trees) awaits it between them, so a slow phone draws the cover on while it
## builds instead of freezing the page for the whole build.
func pace() -> void:
	if Engine.get_process_frames() != _slice_frame:
		_new_slice()
		return
	if (Time.get_ticks_usec() - _slice_usec) / 1000.0 < BUILD_SLICE_MS:
		return
	if visible:
		progress(_shown + (BUILD_SHARE - _shown) * 0.1)
	await get_tree().process_frame
	_new_slice()


## Show everything visible under `root` a few sets of materials a frame, moving the line up to
## `until`. It takes the shapes out of the camera's sight (their render layers) rather than hiding
## them, so what the game shows or hides stays the game's own. A set the camera does not see from
## where it stands is drawn by warm() instead, from a copy. Call it once the game is built.
func reveal(root: Node, until := 0.7) -> void:
	var loading := _loading
	var groups := {}
	var order: Array = []
	var shaders := {}
	for node in root.find_children("*", "GeometryInstance3D", true, false):
		var shape := node as GeometryInstance3D
		if not shape.is_visible_in_tree():
			continue
		_note_shaders(shape, shaders)
		var key := _materials_of(shape)
		if not groups.has(key):
			groups[key] = []
			order.append(key)
		groups[key].append([shape, shape.layers])
		shape.layers = 0
	_say_made_again(shaders)
	_world(true)
	var start := _shown
	var batch := 1
	var i := 0
	while i < order.size():
		var started := Time.get_ticks_usec()
		var end := mini(i + batch, order.size())
		for key in order.slice(i, end):
			for pair in groups[key]:
				if is_instance_valid(pair[0]):
					(pair[0] as GeometryInstance3D).layers = pair[1]
		i = end
		progress(lerpf(start, until, float(i) / order.size()))
		await next_frame()
		if loading != _loading:
			_restore(groups, order)
			return
		batch = _next_batch(batch, (Time.get_ticks_usec() - started) / 1000.0)
	var camera := get_viewport().get_camera_3d()
	for key in order:
		var seen := false
		for pair in groups[key]:
			if is_instance_valid(pair[0]) and _in_sight(camera, pair[0]):
				seen = true
				break
		var first: GeometryInstance3D = groups[key][0][0]
		if not seen and is_instance_valid(first):
			# No script, signals or groups: a copy to draw, not a second of the game's things.
			_unseen.append(first.duplicate(0) as Node3D)
	progress(until)


## Draw `things` (one of each enemy, pickup, building and effect the game makes later, made fresh
## for this and given no parent) and the world's unseen sets once each in front of the camera, a few
## a frame, then free them, moving the line up to `until`. Each batch is drawn in the light the
## world already has and, in a game with a point light (an OmniLight3D in its world or among
## `things`: a fire, a lamp, a glow), once more lit by one, as those light them; that light reaches
## only what this draws. A game with none is never lit by one, and a shader compiled for it would be
## compiled for nothing. What they are made of is kept, so the next of each the game makes compiles
## nothing.
func warm(things: Array, until := 1.0) -> void:
	var loading := _loading
	var all: Array = _unseen.duplicate()
	_unseen.clear()
	all.append_array(things)
	_world(true)
	var camera := get_viewport().get_camera_3d()
	if all.is_empty() or camera == null:
		_free_unplaced(all)
		progress(until)
		return
	var stage := Node3D.new()
	stage.name = "warm_stage"
	camera.get_tree().current_scene.add_child(stage)
	stage.global_transform = camera.global_transform.translated_local(Vector3(0.0, 0.0, -WARM_DISTANCE))
	var light: OmniLight3D = null
	if _lit_by_points(all):
		light = OmniLight3D.new()
		light.omni_range = WARM_DISTANCE * 2.0
		light.light_cull_mask = WARM_LAYER
		light.visible = false
		stage.add_child(light)
	var start := _shown
	var batch := 1
	var i := 0
	while i < all.size():
		var started := Time.get_ticks_usec()
		var end := mini(i + batch, all.size())
		var drawn := all.slice(i, end)
		for thing in drawn:
			if is_instance_valid(thing) and thing is Node3D and (thing as Node).get_parent() == null:
				_keep(thing)
				_run_effects(thing)
				stage.add_child(thing)
				(thing as Node3D).position = Vector3.ZERO
				for node in [thing] + (thing as Node).find_children("*", "GeometryInstance3D", true, false):
					if node is GeometryInstance3D:
						(node as GeometryInstance3D).layers |= WARM_LAYER
		i = end
		progress(lerpf(start, until, (i - 0.5) / all.size()))
		await next_frame()
		if loading == _loading and is_instance_valid(light):
			light.visible = true
			await next_frame()
		if loading != _loading or not is_instance_valid(stage):
			# The scene loaded again under the cover: what is left is not drawn.
			_free_unplaced(all)
			return
		if is_instance_valid(light):
			light.visible = false
		for thing in drawn:
			if is_instance_valid(thing) and (thing as Node).get_parent() == stage:
				(thing as Node).queue_free()
		progress(lerpf(start, until, float(i) / all.size()))
		batch = _next_batch(batch, (Time.get_ticks_usec() - started) / 1000.0)
	# Out of the game at once (the game runs from the next line on), freed at the frame's end.
	stage.get_parent().remove_child(stage)
	stage.queue_free()
	progress(until)


## What a shape draws with: its kind and every material it renders. Shapes that agree compile the
## same shaders, so they are shown together; a kind this does not know is shown on its own.
func _materials_of(shape: GeometryInstance3D) -> String:
	var parts: Array = [shape.get_class()]
	for part in _drawn_with(shape):
		if part is Material:
			parts.append((part as Material).get_instance_id())
	if not _known(shape):
		parts.append(shape.get_instance_id())
	return str(parts)


## Every mesh, multimesh and material a shape draws with, its particles' process material included.
func _drawn_with(shape: GeometryInstance3D) -> Array:
	var parts: Array = [shape.material_override, shape.material_overlay]
	if shape is MeshInstance3D:
		var instance := shape as MeshInstance3D
		if instance.mesh != null:
			parts.append(instance.mesh)
			for surface in instance.mesh.get_surface_count():
				parts.append(instance.get_active_material(surface))
	elif shape is MultiMeshInstance3D:
		var multi := (shape as MultiMeshInstance3D).multimesh
		if multi != null:
			parts.append(multi)
			parts.append_array(_mesh_parts(multi.mesh))
	elif shape is CSGShape3D:
		parts.append(shape.get("material"))
		if shape is CSGMesh3D:
			parts.append_array(_mesh_parts((shape as CSGMesh3D).mesh))
	elif shape is GPUParticles3D:
		var particles := shape as GPUParticles3D
		parts.append(particles.process_material)
		for index in particles.draw_passes:
			parts.append_array(_mesh_parts(particles.get_draw_pass_mesh(index)))
	elif shape is CPUParticles3D:
		parts.append_array(_mesh_parts((shape as CPUParticles3D).mesh))
	return parts.filter(func(part: Variant) -> bool: return part != null)


## A mesh and the materials of its surfaces.
func _mesh_parts(mesh: Mesh) -> Array:
	if mesh == null:
		return []
	var parts: Array = [mesh]
	for surface in mesh.get_surface_count():
		parts.append(mesh.surface_get_material(surface))
	return parts


## Whether _drawn_with() knows what this kind of shape draws with.
func _known(shape: GeometryInstance3D) -> bool:
	return shape is MeshInstance3D or shape is MultiMeshInstance3D or shape is CSGShape3D \
		or shape is GPUParticles3D or shape is CPUParticles3D


## Whether the camera sees any of the shape from where it stands: a corner or the middle of its
## bounds in its view.
func _in_sight(camera: Camera3D, shape: GeometryInstance3D) -> bool:
	if camera == null:
		return false
	var bounds := shape.global_transform * shape.get_aabb()
	if camera.is_position_in_frustum(bounds.get_center()):
		return true
	for corner in 8:
		if camera.is_position_in_frustum(bounds.get_endpoint(corner)):
			return true
	return false


## Hold what a drawn thing is made of: its meshes and materials, and the scene file it came from.
func _keep(thing: Node) -> void:
	for node in [thing] + thing.find_children("*", "", true, false):
		if node.scene_file_path != "" and ResourceLoader.exists(node.scene_file_path):
			_kept[load(node.scene_file_path)] = true
		if node is GeometryInstance3D:
			for part in _drawn_with(node as GeometryInstance3D):
				_kept[part] = true


## Let a drawn thing's particles run while the game is paused under the cover, so their effect is
## drawn (and its shaders compiled) even when the game only sets it off later.
func _run_effects(thing: Node) -> void:
	for node in [thing] + thing.find_children("*", "", true, false):
		if node is GPUParticles3D or node is CPUParticles3D:
			node.process_mode = Node.PROCESS_MODE_ALWAYS
			node.set("emitting", true)


## Stop or start the window drawing 3D. Only what begin() stopped is started again.
func _world(on: bool) -> void:
	var viewport := get_viewport()
	if viewport == null:
		return
	if not on and not viewport.disable_3d:
		viewport.disable_3d = true
		_world_off = true
	elif on and _world_off:
		viewport.disable_3d = false
		_world_off = false


## Whether a point light lights anything in the game: an OmniLight3D in its scene, or in one of the
## things it makes later.
func _lit_by_points(things: Array) -> bool:
	var scene := get_tree().current_scene
	if scene != null and not scene.find_children("*", "OmniLight3D", true, false).is_empty():
		return true
	for thing in things:
		if is_instance_valid(thing) and thing is Node and _holds_point_light(thing):
			return true
	return false


func _holds_point_light(node: Node) -> bool:
	return node is OmniLight3D or not node.find_children("*", "OmniLight3D", true, false).is_empty()


## Note each shader `shape` draws with under its code, for _say_made_again().
func _note_shaders(shape: GeometryInstance3D, shaders: Dictionary) -> void:
	for part in _drawn_with(shape):
		if part is ShaderMaterial and (part as ShaderMaterial).shader != null:
			var shader := (part as ShaderMaterial).shader
			var same: Dictionary = shaders.get_or_add(shader.code, {})
			same[shader.get_instance_id()] = true


## Say in the page's console each shader the world holds more than one of with the same code: every
## one compiles on its own, a second or more each on a slow phone or an old Safari, where one made
## once and shared compiles once.
func _say_made_again(shaders: Dictionary) -> void:
	for code: String in shaders:
		var count := (shaders[code] as Dictionary).size()
		if count > 1:
			var begins := code.strip_edges().substr(0, 60).replace("\n", " ")
			push_warning(MADE_AGAIN % [count, begins])


## Process (and hold the pause, _hold_pause()) only while the cover is up.
func _holding(on: bool) -> void:
	set_process(on)
	set_physics_process(on)


func _process(_delta: float) -> void:
	_hold_pause()


func _physics_process(_delta: float) -> void:
	_hold_pause()


## Keep the game paused while the cover is up. A pause key the game reads (its menu, Escape) would
## otherwise let a half-built world run in the frames the build lets the page draw; the cover runs
## before the game each frame, so it pauses it again before any of it runs, and a pause the key
## lifted stays lifted once the cover does.
func _hold_pause() -> void:
	if get_tree().paused:
		return
	_was_paused = false
	get_tree().paused = true


## Start timing this frame's build from now.
func _new_slice() -> void:
	_slice_frame = Engine.get_process_frames()
	_slice_usec = Time.get_ticks_usec()


func _restore(groups: Dictionary, order: Array) -> void:
	for key in order:
		for pair in groups[key]:
			if is_instance_valid(pair[0]):
				(pair[0] as GeometryInstance3D).layers = pair[1]


func _free_unplaced(things: Array) -> void:
	for thing in things:
		if is_instance_valid(thing) and (thing as Node).get_parent() == null:
			(thing as Node).free()


## Show more sets next frame when this one cost little more than an empty frame, fewer when it ran
## past the budget.
func _next_batch(batch: int, spent_ms: float) -> int:
	var empty := maxf(_empty_ms, EMPTY_LEAST_MS) if _empty_ms < INF else 0.0
	if spent_ms < empty * 2.0 + 50.0:
		return mini(batch * 2, MOST_A_FRAME)
	if spent_ms > empty + FRAME_BUDGET_MS:
		return maxi(1, batch / 2)
	return batch


func _show(fraction: float) -> void:
	_shown = fraction
	if _line != null:
		_line.anchor_right = fraction
	var step := int(roundf(fraction * 100.0))
	if visible and step != _steps:
		_steps = step
		_report("'scene', %d, 100" % step)


## Tell Gear Zero's page framing the game how far loading is (its loading protocol): it then says the
## game is still getting ready rather than showing a loading bar that has stopped.
func _report(args: String) -> void:
	if OS.has_feature("web"):
		JavaScriptBridge.eval("window.GearZeroLoading && window.GearZeroLoading.report(%s)" % args, true)
