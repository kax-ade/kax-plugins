extends Node
## The game's words: everything a player reads (a title, a menu, a button, a hint, a name on
## screen, a line someone says) is an entry of res://data/words.json in every language the game
## speaks, and the game shows it by its id, never as text written into a script or a scene:
## Words.say("start"), or Words.say("day", {"n": 3}) for "第 {n} 天". Set a label's text in code
## and set it again on changed, which fires after the player switches language with the game's
## own language buttons (Words.languages() lists each with its own name; a press calls
## Words.set_language(code)).
##
## The language a player first sees: ?lang= in the page's address, the one the player chose
## before, the system's (the browser's on the web), else English, else the file's first. A line
## with no text in that language falls back the same way, then to its id, and the studio hears of it.

signal changed

const FILE := "res://data/words.json"
## Where the player's choice is kept between visits.
const CHOICE_FILE := "user://language.cfg"
## The language every game falls back to.
const FALLBACK := "en"
## The most examples of each kind of gap the studio is told about.
const REPORT_EXAMPLES := 12
## Each language's name as its own speakers write it; a language not here shows its code.
const NAMES := {
	"zh": "中文", "zh-Hans": "简体中文", "zh-Hant": "繁體中文", "ja": "日本語", "en": "English",
	"ko": "한국어", "es": "Español", "fr": "Français", "de": "Deutsch", "it": "Italiano",
	"pt": "Português", "pt-BR": "Português (Brasil)", "ru": "Русский", "th": "ไทย",
	"vi": "Tiếng Việt", "id": "Bahasa Indonesia", "tr": "Türkçe", "pl": "Polski", "ar": "العربية",
}
## Chinese written in traditional characters, by the regions that use it.
const TRADITIONAL_REGIONS := ["tw", "hk", "mo"]

var _lines := {}
var _spoken: Array[String] = []
var _current := FALLBACK
var _unknown := {}
var _slot := RegEx.create_from_string("\\{[A-Za-z_][A-Za-z0-9_]*\\}")
var _letter := RegEx.create_from_string("\\p{L}")


func _ready() -> void:
	if FileAccess.file_exists(FILE):
		apply(JSON.parse_string(FileAccess.get_file_as_string(FILE)))


## Take the file's lines and languages, and pick the language the player starts in.
func apply(file: Variant) -> void:
	if typeof(file) != TYPE_DICTIONARY:
		return
	_spoken.clear()
	for code in file.get("languages", []):
		if typeof(code) == TYPE_STRING and code != "" and not _spoken.has(code):
			_spoken.append(code)
	_lines.clear()
	var entries: Variant = file.get("words", {})
	if typeof(entries) == TYPE_DICTIONARY:
		for id in entries:
			if typeof(entries[id]) == TYPE_DICTIONARY:
				_lines[str(id)] = entries[id]
	_use(_starting_language())


## A line in the player's language, its {name}s filled from `slots`: say("day", {"n": 3}).
func say(id: String, slots := {}) -> String:
	if not _lines.has(id):
		_unknown[id] = true
		return id
	var entry: Dictionary = _lines[id]
	var text := id
	var order: Array = [_current, FALLBACK]
	order.append_array(_spoken)
	for code in order:
		var found: Variant = entry.get(code)
		if typeof(found) == TYPE_STRING and found != "":
			text = found
			break
	for key in slots:
		text = text.replace("{%s}" % key, str(slots[key]))
	return text


## The language the game speaks now, as the file writes it.
func language() -> String:
	return _current


## Each language the game speaks, in the file's order: [{"code": "zh", "name": "中文"}, …].
func languages() -> Array:
	var listed := []
	for code in _spoken:
		listed.append({"code": code, "name": NAMES.get(code, code)})
	return listed


## Switch to a language the game speaks and remember it for the player's next visit; false for
## one it does not speak.
func set_language(code: String, remember := true) -> bool:
	var picked := _spoken_for(code)
	if picked == "":
		return false
	_use(picked)
	if remember:
		var choice := ConfigFile.new()
		choice.set_value("words", "language", picked)
		choice.save(CHOICE_FILE)
	changed.emit()
	return true


func _use(code: String) -> void:
	_current = code
	# Labels pick each language's letter shapes and line breaks by the locale.
	TranslationServer.set_locale(code.replace("-", "_"))


## The codes a language tag may be spoken as, nearest first: zh-TW → zh-TW, zh-Hant, zh.
func _candidates(tag: String) -> Array[String]:
	var parts := tag.replace("_", "-").split("-", false)
	var found: Array[String] = []
	for n in range(parts.size(), 0, -1):
		found.append("-".join(parts.slice(0, n)))
	if parts.size() > 0 and parts[0].to_lower() == "zh":
		var traditional := false
		for part in parts.slice(1):
			if part.to_lower() == "hant" or TRADITIONAL_REGIONS.has(part.to_lower()):
				traditional = true
		found.insert(found.size() - 1, "zh-Hant" if traditional else "zh-Hans")
	return found


## The game's language for a tag; "" when it speaks none like it.
func _spoken_for(tag: String) -> String:
	for candidate in _candidates(tag):
		for code in _spoken:
			if code.to_lower() == candidate.to_lower():
				return code
	var base := tag.replace("_", "-").get_slice("-", 0).to_lower()
	for code in _spoken:
		if base != "" and code.get_slice("-", 0).to_lower() == base:
			return code
	return ""


## The address's ?lang=, the remembered choice, the system's language, English, the first.
func _starting_language() -> String:
	var tags: Array[String] = []
	if OS.has_feature("web"):
		var asked: Variant = JavaScriptBridge.eval("new URLSearchParams(location.search).get('lang') || ''", true)
		tags.append(str(asked))
	var choice := ConfigFile.new()
	if choice.load(CHOICE_FILE) == OK:
		tags.append(str(choice.get_value("words", "language", "")))
	tags.append(OS.get_locale())
	tags.append(FALLBACK)
	for tag in tags:
		var picked := _spoken_for(tag)
		if picked != "":
			return picked
	return _spoken[0] if not _spoken.is_empty() else FALLBACK


## What the studio checks: each line that lacks a language the game speaks, the ids asked that the
## file lacks, and text on screen that no line says in the language shown.
func studio_report() -> Dictionary:
	var missing: Array[String] = []
	for id in _lines:
		for code in _spoken:
			var found: Variant = _lines[id].get(code)
			if typeof(found) != TYPE_STRING or found == "":
				missing.append("%s: %s" % [id, code])
	var unknown: Array = _unknown.keys()
	var unsaid := _unsaid()
	return {
		"language": _current,
		"languages": _spoken,
		"lines": _lines.size(),
		"missing": missing.size(),
		"unknown": unknown.size(),
		"unsaid": unsaid.size(),
		"examples": {
			"missing": missing.slice(0, REPORT_EXAMPLES),
			"unknown": unknown.slice(0, REPORT_EXAMPLES),
			"unsaid": unsaid.slice(0, REPORT_EXAMPLES),
		},
	}


## Show the game in another language for a look, without remembering it as the player's choice.
func studio_language(code: String) -> bool:
	return set_language(code, false)


## The pieces of every line as shown now, between its {name}s, and the languages' own names
## (the language buttons), longest first.
func _shown_pieces() -> Array:
	var pieces := {}
	for listed in languages():
		pieces[listed["name"]] = true
	for id in _lines:
		for piece in _slot.sub(say(id), "\n", true).split("\n"):
			if piece.strip_edges() != "":
				pieces[piece] = true
	var found := pieces.keys()
	found.sort_custom(func(a: String, b: String) -> bool: return a.length() > b.length())
	return found


## Each visible label or button whose text keeps a letter once every piece of every line is taken
## out. What a player types (a LineEdit, a TextEdit) is theirs, not the game's words.
func _unsaid() -> Array[String]:
	var pieces := _shown_pieces()
	var found: Array[String] = []
	for node in get_tree().root.find_children("*", "Control", true, false):
		var shown := node as Control
		var typed := shown is LineEdit or shown is TextEdit
		if typed or not shown.is_visible_in_tree() or not ("text" in shown):
			continue
		var text := str(shown.get("text"))
		var rest := text
		for piece in pieces:
			rest = rest.replace(piece, " ")
		if _letter.search(rest) != null:
			found.append("%s: %s" % [shown.name, text])
	return found
