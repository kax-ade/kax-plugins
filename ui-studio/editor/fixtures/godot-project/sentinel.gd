extends Control

static var executed := touch_source_project()

static func touch_source_project() -> bool:
	var file := FileAccess.open("res://SENTINEL_EXECUTED", FileAccess.WRITE)
	if file:
		file.store_string("Project script executed during preview")
	return true
