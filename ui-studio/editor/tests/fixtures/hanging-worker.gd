extends SceneTree

var server := TCPServer.new()
var peer: StreamPeerTCP

func _initialize() -> void:
	var arguments := OS.get_cmdline_user_args()
	var port := 0
	for index in arguments.size():
		if arguments[index] == "--port" and index + 1 < arguments.size():
			port = int(arguments[index + 1])
	if port <= 0 or server.listen(port, "127.0.0.1") != OK:
		quit(64)
	DisplayServer.window_set_mode(DisplayServer.WINDOW_MODE_MINIMIZED)

func _process(_delta: float) -> bool:
	if peer == null and server.is_connection_available():
		peer = server.take_connection()
	if peer != null:
		peer.poll()
		var available := peer.get_available_bytes()
		if available > 0:
			peer.get_data(available)
	return false
