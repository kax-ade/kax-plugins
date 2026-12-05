# Game Preview

An optional local Mac desktop player for an existing static HTML export. Inspect
the relative built-output folder and entry, then explicitly Play. Source changes
mark the captured revision stale; Reload stops it and captures a new one. No
install scripts, build commands or development servers are started.

The native host owns the game WebView and authenticated address. The controls
frame receives public status only. The game has separate temporary storage, no
Cadre commands or OS permissions, and cannot open another window or navigate
away from its frozen entry. Hidden tabs/documents stop their game; Play captures
again. Brief host-menu occlusion hides the native surface.

The optional original `window.cadreGame` v1 contract reports `ready` (a boolean)
and `state()` (bounded JSON). Optional `input(action)` accepts batches of up to
32 validated key, normalized pointer, or reset actions. A game-only PNG snapshot
uses the native WebKit view, with a 2048-pixel axis and 4 MiB file limit. Observations are labelled untrusted game output;
load completion alone does not establish a working game. Ordinary exports can
play without a contract. Never include secrets in public build files.

The native player also offers an explicit, bounded input tape. **Record input**
captures trusted keyboard and pointer events for at most 10 seconds and 256
events; **Stop recording** returns the tape only after native validation, and
**Replay input** dispatches the same events in order as synthetic, untrusted
events. Timestamps are retained for context but replay does not promise timing,
determinism, scores or game state. Tapes are scoped to the current run and are
dropped on Stop, Reload, tab hide or disposal. Unsupported or oversized tapes
are refused without retry.

Cadre core must include the matching native player/service support. Browser,
remote and unsupported desktop connections show an unavailable state. Hidden automated playtests and trusted build/Vite execution
are being added separately; no passing playtest is fabricated here.

Opt-in Live controls extend the same version-1 game contract with synchronous
`controls.describe()` and `controls.apply(command)`. Read controls after Play;
unsupported games continue to play normally. Pause/resume and 1×/2×/4× affect
only the cooperative simulation, while timers, audio, network and other code may
continue. Starts and typed value edits are explicit. Apply changes values temporarily until
reload; reported moments are untrusted game output, not playtest scores.

The `live-controls` agent skill ships an original importable fixed-step runtime
and small static sample under `skills/live-controls/assets/`. Integrating that
runtime requires game-source changes within the user's request. It does not run
build/install hooks or enable the plugin automatically. Seeded replay also needs
the same values, saves, callbacks, inputs and step sequence; matching seed alone
is insufficient.

Normal reset preserves the runtime's temporary saves. Reset-and-clear requires
an explicit confirmation naming the current run and exact declared save scope.
Only the runtime's bounded in-memory save map is cleared. No browser-wide store
or game file is deleted, and no command retries automatically after ambiguous
completion. Reload creates a fresh nonpersistent player.


Optional source-bound games offer **Read source changes** followed by **Save
current values to source**. Only complete typed values matching the original
grouped JSON at `data/values.json` or `public/data/values.json` are supported.
The declared build-time SHA-256 must match the current file. Saving splices only
previewed literals, marks the immutable captured game stale, and requires an
explicit rebuild/reload before another save. The source sample and binding
instructions live in the `live-controls` skill. External/shell/fs/sync writers do
not share the native writer fence; stop them before saving. Unknown completion
is never retried automatically.

## Godot pacing

Game Preview can inspect `data/pace.json` (or `public/data/pace.json`) and, after
explicit confirmation, run the project's `pace_bot.gd` through busy, normal and
casual cooperative profiles. The report records the captured revision, engine
version, seed, cap and any missing or failed moments. Reading targets does not
run project code, and measurements are not a substitute for human play or
physical-device performance.

## Exact-source builds and retained captures

The optional exact-source checkbox binds the host quote to a clean repository-root commit, builds in a private detached checkout, rechecks tracked source and HEAD, then freezes the output. It does not install dependencies or link/copy mutable workspace node_modules. Scripts still execute with your account access. Ordinary builds retain only output-content identity. Phone Check's explicit post-build setting runs its native checker against the same frozen capture. Hosts advertising receipt handoff can reopen retained bytes through the normal native player; expiry fails explicitly.
