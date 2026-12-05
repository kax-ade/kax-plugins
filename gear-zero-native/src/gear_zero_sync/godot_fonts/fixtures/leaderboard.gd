extends Node
## The game's Gear Zero leaderboards. A game that ranks its players declares its boards in
## res://gear-zero-leaderboards.json at the project root (the app puts a copy beside the exported
## page) and reports each finished run's score here, once, as the run ends:
##
##   var result: Dictionary = await Leaderboard.submit("high-score", score)
##   if result.get("recorded", false):
##       rank_label.text = Words.say("rank", {"rank": result["rank"], "total": result["total"]})
##   elif result.get("reason", "") == "guest":
##       rank_label.text = Words.say("rank_sign_in")
##
## On Gear Zero's website the site answers {recorded = true, improved, best, rank, total} or
## {recorded = false, reason} ("guest" for a player who is not signed in). In Live nothing is
## ranked: the studio answers reason "preview" and shows what the run reported. Outside a browser,
## or on a page with no leaderboard around it, the reason is "unavailable". Never awaited before
## the player may play again: the answer can take a few seconds.

## How long an answer is waited for, and how often the page is asked whether it came.
const WAIT_SECONDS := 20.0
const POLL_SECONDS := 0.1
## The answer's fields that are whole numbers (JSON hands every number over as a float).
const WHOLE_FIELDS := ["best", "rank", "total", "score"]

var _asked := 0


## Report one finished run's score on the board board_id.
func submit(board_id: String, score: int) -> Dictionary:
	var request := "submit(%s, %d)" % [JSON.stringify(board_id), score]
	return await _ask(request, {"recorded": false, "reason": "unavailable"}, {"recorded": false, "reason": "rejected"})


## The top of a board, names and scores only: {available, board, entries, you, total}.
func top(board_id: String, limit: int = 10) -> Dictionary:
	var request := "top(%s, {limit: %d})" % [JSON.stringify(board_id), limit]
	var none := {"available": false, "reason": "unavailable", "entries": [], "you": null, "total": 0}
	var refused := none.duplicate()
	refused["reason"] = "rejected"
	return await _ask(request, none, refused)


## Ask the page's GearZeroLeaderboard and wait for its answer, read back through a window slot of
## this call's own.
func _ask(request: String, unavailable: Dictionary, rejected: Dictionary) -> Dictionary:
	if not OS.has_feature("web"):
		return unavailable
	_asked += 1
	var slot := "__gearZeroLeaderboard%d" % _asked
	var expression := (
		"(() => { const board = window.GearZeroLeaderboard; if (!board) return false; window.%s = null;"
		+ " Promise.resolve().then(() => board.%s).then("
		+ "(answer) => { window.%s = JSON.stringify(answer && typeof answer === 'object' ? answer : null); },"
		+ " () => { window.%s = 'rejected'; }); return true; })()"
	) % [slot, request, slot, slot]
	if JavaScriptBridge.eval(expression, true) != true:
		return unavailable
	var waited := 0.0
	while waited < WAIT_SECONDS:
		await get_tree().create_timer(POLL_SECONDS, true, false, true).timeout
		waited += POLL_SECONDS
		var text: Variant = JavaScriptBridge.eval("window.%s" % slot, true)
		if typeof(text) != TYPE_STRING:
			continue
		JavaScriptBridge.eval("delete window.%s" % slot, true)
		if text == "rejected":
			return rejected
		var answer: Variant = JSON.parse_string(text)
		return _whole(answer) if typeof(answer) == TYPE_DICTIONARY else unavailable
	JavaScriptBridge.eval("delete window.%s" % slot, true)
	return unavailable


## The answer with its counts as whole numbers, its entries' too.
func _whole(answer: Dictionary) -> Dictionary:
	for field in WHOLE_FIELDS:
		if typeof(answer.get(field)) == TYPE_FLOAT:
			answer[field] = int(answer[field])
	var you: Variant = answer.get("you")
	if typeof(you) == TYPE_DICTIONARY:
		answer["you"] = _whole(you)
	var entries: Variant = answer.get("entries")
	if typeof(entries) == TYPE_ARRAY:
		var rows: Array = []
		for entry in entries:
			rows.append(_whole(entry) if typeof(entry) == TYPE_DICTIONARY else entry)
		answer["entries"] = rows
	return answer
