---
name: live-controls
description: Integrate Cadre cooperative pause, speed, seeded starts and typed tuning into a browser game's simulation when the user asks for Live controls.
---

Use the original [runtime asset](assets/live-runtime.mjs) rather than implementing
timer interception. [The small sample](assets/sample.html) shows the contract and
can be copied with the module into a disposable public output directory to test
support. Adapt the game source only within the person's requested change. Do not
replace their engine, reset saves, run install/build hooks or start a model task
solely because this skill is available.

`createLiveRuntime` returns a version-1 controls object. Assign it as
`window.cadreGame.controls` while preserving the game's existing version-1
`ready`, `state()` and `input(action)` methods. Import the module from the public
export itself; no remote runtime or Cadre bearer address is needed.

Wire simulation progression through `runtime.advance(requestAnimationFrameTime)`
and a synchronous `onStep(seconds, context)` callback. Use `context.random` and
`context.timeMs` for deterministic simulation. Keep rendering separate so pause
can hold game state while controls remain responsive. Pause stops only this
cooperative simulation: timers, promises, media and network work outside it are
not suspended. Do not describe that as generic full-engine support. Returning a
promise faults the runtime; asynchronous work already started cannot be canceled.

Define a synchronous `reset(context)` and optionally named starts with their own
reset callbacks. Reset preserves current values, pause/rate and runtime saves.
Replay also needs identical initial values/saves, callbacks and input/step
sequence; matching seed/start alone is insufficient. The PRNG is xorshift32-v1,
mapping seed zero to `0x6d2b79f5`. Seeds are unsigned 32-bit integers.

Values are booleans, bounded finite numbers with positive steps, or enums with
dense unique string options. Supply `applyValues(next)` to update actual game
behavior. Keep callbacks synchronous. Change the schema revision whenever value
meaning, ranges, starts or save scope changes. A callback failure faults the
runtime; recover with an explicit successful reset, without claiming rollback.

Moments pair authored `targetMs` with an optional game-reported first observation
from `runtime.mark(id)`, relative to the current start. They are untrusted progress
reports, not judge scores or measured phone evidence.

Runtime saves use `save(name, boundedJSON)` and `getSave(name)` inside the declared
temporary `saveScope`. They are in-memory for one native player, not durable game
profiles. Never replace this scoped map with browser-wide storage clearing. The
person must explicitly confirm clearing the exact scope identifier and revision;
normal reset preserves it. Reload starts a fresh nonpersistent native view.

The host sends closed commands with schema revision, command identifier and a
strictly increasing sequence; a failed attempted callback still consumes its
sequence. Read `describe().lastSequence` when writing an in-game control, and
never automatically retry an ambiguous operation. At most 240 fixed simulation
steps are performed in one frame; dropped time is reported instead of hidden.

Verify the real game: independently observe stable simulation tick/time while
paused, measured 1×/2×/4× progression, repeated seeded starts with recorded initial
conditions, and typed values changing actual behavior. Report unsupported engine
systems and remaining unmeasured behavior explicitly. A controls acknowledgment
does not establish any of those effects.


Optional source persistence uses the original grouped values format. Copy
[source-values.json](assets/source-values.json) verbatim to the workspace's
`public/data/values.json` and copy [source-sample.html](assets/source-sample.html)
as the public export's HTML entry beside `live-runtime.mjs` to try the bound
sample. The sample declares the SHA-256 of those exact UTF-8 bytes. After a
source save, rebuild the export and replace its declared hash; do not reuse the
old binding. Run a build only when the person's task authorizes it.

For another game, register optional `sourceValues: {path, version}` with exactly
`data/values.json` or `public/data/values.json` and the lower-case SHA-256 of the
source bytes used by its build. The declaration is cooperative metadata, not
independent build provenance. Use complete lower-case `group.key` runtime ids,
with the same complete value set, number bounds/step and ordered enum options
as source. Supported JSON wraps each group in `values`; primitive booleans and
metadata entries are supported. Flat groups, unknown fields, duplicates,
restart-only entries, negative-zero numbers and mismatched schemas refuse the
entire save.

Apply remains temporary. The person chooses **Read source changes**, reviews
old/new literals, then chooses **Save current values to source**. No-op previews
offer no save. Tokens are single use and bind the entire native snapshot. A
successful save preserves the captured game, marks it stale and requires an
explicit rebuilt/reloaded run before another source save. An ambiguous save is
never retried. This source writer shares native-process/exclusive custody;
external tools, generic file writes, shell jobs and sync do not participate in
that fence, so stop them before saving. No arbitrary paths or source code run.

Godot headless pacing is a separate explicit workflow in Game Preview. A Godot
project can supply `data/pace.json` (or `public/data/pace.json`) with up to 24
moments: `{ "moments": { "first_lap": { "name": "First lap", "seconds": 30,
"from": "round" } } }`. Positive `minutes` may replace `seconds`; missing or
invalid targets are unknown, and a valid `minutes` value can supply the target
when `seconds` is invalid. Targets beyond six hours are unknown. Use lower-case
identifiers with underscores, up to 64 bytes.

Provide `res://pace_bot.gd` as a Node with `player` and `seed` properties and an
optional no-argument `finished` signal. Its `Pace` autoload must implement
`reset()` and expose `step` and `marks`; reset clears marks. Record
`marks[id] = { "at": secondsSinceStart, "round": secondsSinceRoundStart }` at the
actual cooperative event. The runner supplies profiles `busy`, `normal`,
`casual`, seed 123 and `step = 1 / 60`; each profile gets a fresh private copy.
No values are tuned. A 600 simulated second cap and 90 second total wall limit
can end the run before a target is reached.

Reading targets executes no project code. Measuring requires the owner's host
confirmation because Godot imports and runs project code with owner access.
Never describe the copy as an OS sandbox or marks as independent measurements.
Do not initiate a measurement merely because this skill exists. Report engine
version, captured revision, seed, cap and any failure; do not fabricate missing
outcomes, human play quality or physical-device performance.
