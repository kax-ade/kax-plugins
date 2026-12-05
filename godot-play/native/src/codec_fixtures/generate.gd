# Generate with the official Godot 4.7-stable binary, commit
# 5b4e0cb0fd279832bbdd69fed5354d4e5ad26f88. This uses Godot's actual
# Variant encoder and its PackedByteArray scalar encoders, independently of Rust.
# Input layouts: core/input/input_event_codec.cpp at that commit.
extends SceneTree

func save(name: String, bytes: PackedByteArray) -> void:
	var directory = get_script().resource_path.get_base_dir()
	var file = FileAccess.open(directory.path_join(name), FileAccess.WRITE)
	assert(file != null)
	file.store_buffer(bytes)

func _initialize() -> void:
	assert(Engine.get_version_info().hex == 0x040700)
	var values = [null, true, -3, 9223372036854775807, 1.5, 0.1,
		"Godot 日本語", Vector2(1.25, -2.5), Vector2i(-8, 640),
		PackedByteArray([0, 1, 255]), ["nested"], {"enabled": true}]
	save("variants.bin", var_to_bytes(values))
	var body = var_to_bytes(["game_view:set_context_id", 0x123456789abcdef, [1234567]])
	var frame = PackedByteArray()
	frame.resize(4)
	frame.encode_u32(0, body.size())
	frame.append_array(body)
	save("context_message.bin", frame)

	var key = PackedByteArray()
	key.resize(19)
	key[0] = 0
	key[1] = 0x39 # shift, meta, echo, pressed
	key.encode_u32(2, 65)
	key.encode_u32(6, 81)
	key.encode_u32(10, 65)
	key.encode_u32(14, 97)
	key[18] = 1
	save("key.bin", key)

	var button = PackedByteArray()
	button.resize(12)
	button[0] = 1
	button[1] = 0x62 # control, pressed, double click
	button[2] = 1
	button.encode_float(3, 12.5)
	button.encode_float(7, -4.25)
	button[11] = 1
	save("mouse_button.bin", button)

	var motion = PackedByteArray()
	motion.resize(31)
	motion[0] = 2
	motion[1] = 4 # alt
	motion.encode_float(2, 100.5)
	motion.encode_float(6, 200.25)
	motion.encode_float(22, -3.5)
	motion.encode_float(26, 4.75)
	motion[30] = 3
	save("mouse_motion.bin", motion)

	var state = PackedByteArray()
	state.resize(32)
	state.encode_float(0, 2.0)
	state.encode_float(4, 144.0)
	state.encode_float(8, 2.0)
	state.encode_u32(12, 42)
	state.encode_double(16, 1.5)
	state.encode_double(24, 2.0)
	save("display_state.bin", state)
	quit()
