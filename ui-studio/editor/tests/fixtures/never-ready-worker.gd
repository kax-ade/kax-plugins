extends SceneTree

# Launches successfully but never opens the control socket, so the host's
# readiness loop must run out and report a timeout. Any deadlock in that path
# leaves the design tab on a spinner forever and hangs plugin shutdown.
func _initialize() -> void:
	pass

func _process(_delta: float) -> bool:
	return false
