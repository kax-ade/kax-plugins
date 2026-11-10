# Changelog

## 0.6.0-cadre.10 (local candidate)

- Keep the optional host activity lease until runtime capture and cancellation cleanup finish.

## 0.6.0-cadre.8 (local candidate)

- Edit serialized scene text, including Chinese and multiline labels, through the scene inspector.
- Edit Label/Button font size and font color, including alpha, with live Godot previews, shared layout persistence, undo and redo.
- Read inherited/default font theme values and allow only the two supported font overrides on Label/Button and their native subclasses.

## 0.6.0-cadre.5 (local candidate)

- Fit scene previews to the actual pane and preserve manual zoom until Fit.
- Keep scene tree, inspector, and controls reachable in narrow panes.
- Cancel an active node drag when the viewport scale changes.

## 0.6.0-cadre.4 (local candidate)

- Keeps Add and canvas actions in separate rows at every editor width, so zoom and Fit controls remain clickable.
- Preserves the selection when clicking canvas controls, allowing Fit selection to use the selected elements.
- Places inspector labels above numeric fields so longer labels never overlap the values.

## 0.6.0-cadre.3 (local candidate)

- Keeps scene-layout exports separate by layout ID, including saved copies of the same source scene.
- Shares one temporary root across concurrent project previews and waits for its creation during disposal.
- Saves edits made while leaving or exporting a screen, including edits made during subsequent saves. Failed saves retain the draft and undo history for retry; late replies cannot rebind a different layout.

## 0.6.0-cadre.2 (local candidate)

- Keeps local edits and undo history through delayed shared refreshes, failed saves and save-as-copy recovery; returning from scene editing waits for all saves.
- Protects locked content, scopes canvas shortcuts to the editor, and cancels drag/pan gestures on pointer cancellation or lost focus.
- Converts scene positioning through parent scale and rotation, keeps successive absolute bounds edits current, and clears temporary drag transforms. Displays effective local Control sizes separately from canvas bounds so scaled and rotated nodes retain accurate dimensions.
- Opens the selected scene copy, keeps project selection available at narrow widths, and provides a scene inspector drawer.
- Separates exported screen packages by layout identity and shares one render service across concurrent first requests.

## 0.6.0

- Replaces every package, plugin, RPC, storage, and temporary-path identifier with the UI Studio identity, without compatibility aliases.

## 0.5.1

- Renames the product to UI Studio while retaining its earlier technical IDs and saved-project format for compatibility.

## 0.5.0

- Adds a Session-independent UI Studio right panel opened from the DSH sidebar, scoped through WorkspaceRegistry while retaining the conversation tab.
- Persists a stable project UUID and versioned layout documents inside `.ui-studio`, so layouts follow the game repo across clones and collaborators.
- Restores existing `.tscn` editing through the script-free Godot renderer and non-destructive `GodotLayoutPatchV1` operations.
- Adds manual blank layouts, a shared layout library, legacy-draft migration, revision/etag conflict detection, cross-process lock files, remote polling and save-as-copy recovery.
- Sends an exported design to a reusable/new Workspace Session only when the user explicitly chooses **Send to Agent**; the designer still never edits source scenes directly.

## 0.4.1

- Removed the v0.3 serialized-scene editor, its mode switch, fallback route, client components, styles and UI tests. UI Studio now always opens the Asset Canvas.
- Replaced silent fallback on an outdated Host bundle with an actionable reinstall-and-restart error.

## 0.4.0

- Fixed narrow Asset Canvas layouts so 611px-class workspaces inherit the compact drawer system, keep Canvas as the only inline workspace column, and allow the active Assets/Inspect control or Escape to close its drawer.
- Isolated asset thumbnails from the UI Studio render worker, moved bounded PNG resizing to a cancellable worker thread, and made the browser thumbnail pump yield immediately to edit/save/export control requests.
- Coalesced concurrent cold/expired asset-catalog lookups into one scan and retained the verified snapshot across an editing session, preventing autosave from launching one full-project scan per referenced HUD asset.
- Made draft binding stale-cache-safe: save/open validate referenced files and project boundaries from the existing authoritative snapshot, while refresh/export remain the only paths that require a new full catalog scan.
- Kept debounced design lint on the same authoritative snapshot, so property edits cannot start a full-project refresh that competes with save/navigation.

- Adds a semantic visual asset catalog with smart collections, stable IDs, lazy previews, reference chains, and component-state families.
- Makes recommended design pages and an editable Asset Canvas the default workflow, with deterministic Gameplay HUD, Chest Popup, and Main Menu drafts.
- Adds Godot-native primitives, responsive canvas editing, design linting, versioned screen-design contracts, agent handoff packages, and static implementation verification.
- Hardens handoff integrity by binding every opaque asset ID to its Host-canonical path and compatible resource kind; semantic image slots never fall back to scenes or unrelated category entries.
- Makes logical groups honest visual controls: moving a group shifts every visible descendant, while duplicate, hide, lock, autosave, PNG rendering, and exported coordinates preserve the same subtree.
- Replaces substring-based implementation checks with a fail-closed `.tscn` verifier for unique design IDs, types, hierarchy, attached resource graphs, anchors, geometry and windowed screenshot SSIM; an unused resource declaration or one reused node can no longer produce a false PASS.
- Creates new Buttons from a complete project normal/hover/pressed/disabled family and blocks handoff of incomplete Button contracts.
- Replaces a selected image in place, preserving its stable ID, semantic group, anchors and geometry; tokenized search accepts spaces, underscores and dashes in asset names.
- Serializes revisioned autosaves and ignores stale lint/catalog responses, so slower requests cannot overwrite the latest visible design or diagnostics. Page changes, export and verification flush the latest draft first.
- Gives the editor mode, collections, selection tools, canvas controls and Godot-native Add controls a minimum 44px interaction target; asynchronous Button creation is single-flight and exposes its loading state.
- Makes responsive layout follow the plugin's measured root width rather than the browser viewport, so an open Harness sidebar cannot crop the inspector. Compact headers keep Assets, Inspect and Send visible and expose Change page, undo/redo, every Fit mode, Focus Canvas and Export in a 44px overflow menu.
- Prefetches the complete production Button family ahead of thumbnail traffic and runs thumbnails one at a time as interruptible low-priority work. Save, lint and creation requests can no longer sit behind a queue of large base64 previews.
- Keeps the script-free scene editor available as an advanced secondary mode; project scripts remain disabled and source scenes are never modified by the designer.

## 0.3.0 — 2026-08-30

- Added safe static discovery of read-only preview backgrounds, including DaoDun-style `AssetDB` manifests.
- Godot now measures target alpha coverage and composites verified asset/solid context below sparse HUD scenes without adding context nodes to snapshots or patches.
- Added background mode controls, candidate persistence, context fingerprint checks, composite exports, and explicit agent instructions that keep the backdrop reference-only.
- Runtime-built scenes now advertise referenced editable scenes such as `HUD.tscn`.
- Reworked narrow layouts around a canvas-first surface with tree/inspector drawers, fit modes, responsive refitting, and Focus Canvas.

## 0.2.0 — 2026-08-28

### Shutdown and failure paths

- **Shutdown teardown can no longer throw out of a signal or exit handler.**
  Removing the temporary mirror while a build was still writing into it raised
  `ENOTEMPTY`, which skipped the handler's own listener removal and signal
  re-delivery, stopped every later listener including the host's own shutdown
  handler, and turned Ctrl-C into an uncaught exception. Teardown now retries,
  keeps the cleanup watcher alive when it cannot finish, and never propagates.
- **A keydown the view cannot attribute to itself is ignored.** Guarding the
  target with `instanceof Element` mapped a synthetic event to `null`, and
  optional chaining then let it past *both* guards — so a `keydown` dispatched
  on `document` by other host code deleted the selected node while the designer
  was typing in a text field. The check is duck-typed, since this ships as an
  injected bundle where `instanceof` is realm-sensitive.

- **A worker that launches but never becomes ready now reports a timeout.** The
  readiness loop tore itself down through `stop()`, and `stop()` waited for the
  in-flight start — which was the readiness loop. `WORKER_START_TIMEOUT` was
  unreachable: the tab kept a spinner with no error and no retry, and every
  later stop, including the one `dispose()` awaits, inherited a promise that
  never settled. On macOS that is the only path a launch failure can take.
- **Disposal can no longer race a project's first mirror build.** `dispose()`
  cleared its bookkeeping and removed the temporary root while a build was
  still running; the build then re-created the mirror and registered a worker
  nobody referenced — unstoppable, because the host removes its exit hooks
  before awaiting the disposer. Disposal now waits for in-flight work, a build
  that finds the service disposed cleans up after itself, and a render that
  outlives disposal says so instead of failing inside `spawn`.

### Reparent works

`reparent` was a **silent no-op**. The guard called `Node.is_descendant_of`,
which does not exist in Godot 4 (the method is `is_ancestor_of`, and the test
was inverted). Calling a nonexistent method aborts the GDScript handler without
raising anything the host can see — and on macOS the worker launches through
`open`, so its stderr was never captured either. The tree offered drag-and-drop
reparenting, the overlay moved the node, the engine did not, and the exported
package shipped a `layout.patch.json` that disagreed with its own `after.png`
by a third of the frame. Every structural operation is now verified against the
tree after it is applied — `duplicate` and `delete` against the resulting tree,
`reparent` and `reorder` against the parent and index they were handed — so a
silent failure becomes a diagnostic instead of a preview that quietly lies.
Verification is skipped only for an operation that reported its own refusal: a
GDScript abort and a deliberate refusal are indistinguishable by return value,
so the diagnostic a refusal always writes is what tells them apart. Otherwise
every legitimate refusal would also claim the preview and the design disagreed,
in the exported instructions the receiving agent reads.

Moving a node into a parent that already has a child of that name is refused in
the tree; a duplicate is auto-uniquified instead. Either way the worker reports
`NAME_COLLISION` if Godot still renames the node, because it then silently
describes the namesake that never moved — worth 11% of the frame in a measured
export, with no diagnostic at all. Repeated names like `Label`, `Icon` and
`Panel` under different parents are the norm in real projects. A name Godot
merely *rewrote* (node names cannot contain `.` `:` `@` `/` `%`) is reported as
`NAME_REWRITTEN` rather than as a clash that does not exist.

**Export refuses a design the preview could not reproduce.** Any error-severity
diagnostic now blocks the package: shipping one would hand an agent a patch
that contradicts its own reference images. Errors are also always visible in
the inspector rather than only while the affected node happens to be selected,
and a drop the scene tree turns down finally says why.

### Export reference quality

The exported package is what an agent implements from, so it now carries the
information that previously only survived in raw JSON:

- **A test now enforces the property the package exists for**: an
  implementation that follows only the Target state table must reproduce
  `after.png` pixel for pixel. Reviewing the generator by eye kept missing
  defects because it always *looked* right. Eleven cases re-implement the
  exported scene — parsing the table, editing a copy of the `.tscn`,
  re-rendering — across all five operation kinds, a plain scene and an
  inherited one, an override inside an instanced sub-scene, and fractional
  values. Several cover failures that measured 9% and 12% of a frame before
  they were found, and the suite caught four more the first time it ran.
- The **Where the block goes** column tells the implementer, per node, whether
  to edit an existing block, relocate one with its descendants, declare a new
  one, copy a block for a duplicate, or add a per-instance override — derived
  from the scene's own text rather than guessed from the node path. A block's
  provenance is not visible from its path: an inherited scene declares almost
  nothing, and a duplicate needs a `type=` that an override must not have.
- `layout_mode` is captured and written. A Control that leaves a Container
  keeps the Container's value otherwise, and every offset the design specifies
  is ignored.
- Per-node designer notes reach `agent-instructions.md` instead of being
  dropped; operation lines state the values they set, not only the property
  names — and mark a Control's `position`/`size` as the runtime values they
  are, pointing at the offsets to write instead.
- A node inside an instanced sub-scene is listed with the instance it belongs
  to, and the workflow explains that such an edit is a per-instance override
  block written in *this* scene. Hiding those rows instead left designs the UI
  happily produced with no instructions at all.
- Values in the write column keep full precision. A scale of `1.375` rounded to
  `1.38` moves pixels; the rounded form is now used only for the reference rect.
- A **Target state** table gives, for every node the design moved, the
  serialized properties to write into the `.tscn` — offsets and anchors for a
  Control, size flags and minimum size for a Container child, the transform
  for a Node2D — alongside the resulting on-screen rect, explicitly marked as
  reference only. Quoting viewport coordinates next to "write the serialized
  offsets" handed the agent numbers it must not type. Siblings that a reorder
  or a Container relayout moved without an operation of their own are listed
  too — including the siblings left behind by a reparent and pushed down by a
  duplicate — since nothing else would tell the agent they shifted. Rows also
  carry the non-geometry properties the design set, so a colour or text edit
  is not reduced to a geometry row under a header promising the whole
  instruction.
- The instructions state that `scene.snapshot.json` is the *post-patch* view,
  that Controls are written through `offset_*` rather than `position`/`size`,
  which nodes were unsupported, and that scripts sit outside the fingerprint.

### Working on real projects

Validated end to end against a 60-scene Godot 4.6 game with autoloads, an
editor plugin, imported art and CJK fonts. What that surfaced:

- A scene that builds its UI in `_ready()` serializes little more than its
  root, so the script-free preview is legitimately blank. `SCENE_BUILT_AT_RUNTIME`
  now says so on the artboard instead of leaving a canvas that looks broken.
- A missing import cache names the assets it affects rather than reporting an
  opaque count on every scene in the project.
- Opening a scene selects the first node the designer can actually edit.
  Scenes rooted in a `CanvasLayer` — the usual shape for a HUD — used to open
  the inspector on a read-only structural node.
- `pnpm test:real-project` re-runs the suite against any Godot 4 project via
  `GDU_REAL_PROJECT`, and skips when the project is absent.

### Correctness of the design baseline

- **A mirror that disagrees with the source can no longer be rendered.**
  Previously a reopened scene rendered stale pixels while reporting the
  current source hash, so an exported package could describe content the
  project did not contain — and still pass the receiving agent's SHA-256
  re-verification. Staleness is now judged by content: the mirror records the
  hash of every text source it read, and a render rebuilds it when any of them
  differs, when the scene gains a dependency, or when one disappears. A
  timestamp check would have missed both a `tar -x` / `rsync -a` / `cp -p` /
  backup restore that preserves mtimes and a deleted dependency, which changes
  no surviving file at all.
- A Container lays out its `Control` children only, so a `Node2D` beneath one
  keeps its own transform. It was briefly reported as container-managed, which
  left it unmovable and produced two contradictory warnings.
- `NODE_OFFSCREEN` no longer fires for the children of a hidden node — a menu
  parked off-canvas is never drawn — and each offscreen node now carries a
  diagnostic the inspector can show against it.
- Signal connections removed alongside their scripts are disclosed rather than
  silently dropped, and an unreadable project reports `MIRROR_BUILD_FAILED` or
  `SOURCE_UNREADABLE` instead of a raw `EACCES`. A fingerprint no longer
  silently omits the scene being designed when that scene cannot be read.
- **Concurrent rebuilds share one mirror build.** A single source change during
  a drag fires a burst of previews; each used to start its own rebuild, and
  because scratch directories were named by process and millisecond they
  overwrote one another. That could leave the mirror without a `project.godot`
  and wedge the session until the host restarted.
- **A file the mirror never captured can no longer rebuild it forever.** A
  dependency under a skipped directory, a `.theme`, a symlink, or a resource
  whose bytes are not valid UTF-8 always failed the content check, restarting
  Godot on every keystroke — around 30× slower per preview. Staleness now
  compares only what the mirror actually captured, on both sides, and hashes
  raw bytes so a non-UTF-8 resource matches.
- `SCENE_BUILT_AT_RUNTIME` no longer fires on marker, particle and effect
  scenes whose Node2D transforms are perfectly editable, and it now explains a
  blank wrapper scene whose *instanced* child is the one built at run time.
- A hidden `CanvasLayer` is reported as hidden. It is not a `CanvasItem`, so
  its visibility was assumed — and a HUD is routinely rooted in one.
- New `CONTAINER_PROPERTY_IGNORED` diagnostic: setting position, size, anchors
  or offsets on a Container child is reported instead of silently discarded a
  frame later.
- New `NODE_OFFSCREEN` diagnostic names visible nodes that fall entirely
  outside the design viewport, so a resolution change does not just look like
  an empty canvas.
- **Exactly one Godot worker is owned per project.** A rebuild stops the current
  worker, so every render in flight failed at once and each built its own
  replacement; the losers became unreachable and kept running past `dispose()`
  against a deleted mirror. Deciding whether the mirror is stale and rebuilding
  it is now one serialized step, a retired worker can never be restarted by a
  render queued before it stopped, and a render whose worker a rebuild stopped
  adopts the rebuild's worker instead of launching another.
- An unusable saved draft no longer makes a scene permanently unopenable. A
  corrupt, foreign or future-schema draft is set aside as
  `<name>.unreadable-<id>.json`, reported as `DRAFT_DISCARDED`, and the scene
  opens from source — previously it threw, and both in-app remedies needed a
  loaded scene to reach.
- `dispose()` is terminal: a later render reports `SERVICE_DISPOSED` rather than
  quietly creating a new temporary root and cleanup watcher to leak.
- Export refuses a viewport outside the range the renderer accepts, so an
  exported design cannot claim a resolution the preview could not produce, and
  a read-only project reports `EXPORT_NOT_WRITABLE` instead of a raw errno.

### Interaction fixes

- A scene that fails to open shows an error with a **Retry** action rather
  than a spinner that never resolves.
- Emptying or mistyping a numeric field reverts it instead of committing `0`
  (which used to teleport nodes and make them invisible); Escape abandons an
  edit.
- Gestures require ~4px of motion, so a click with a shaky hand no longer
  snaps an off-grid node onto the grid; a purely horizontal drag no longer
  shifts a node vertically.
- Over-dragging a west or north resize handle pins the opposite edge instead
  of teleporting the node past it.
- Viewport changes and scene/node notes go through undo history; a single undo
  can no longer discard a paragraph of design intent.
- Alignment is disabled, with a reason, when the selection has fewer than two
  freely positioned nodes.
- Export preconditions are checked before anything is written, so a refused
  send never leaves a package on disk.
- Duplicated nodes are offset and selected, so the action is visible.
- Reparenting refuses drops that cross the Control/Node2D boundary, and the
  tree shows a drop indicator.
- Size flags are named checkboxes instead of a raw bitmask; the anchor preset
  dropdown reflects the node's current anchors.
- The inspector never acts on a node that is not selected. Duplicating or
  pressing Escape could leave it live on an invisible target, so its Delete
  removed something other than what its header named.
- The scene tree owns its own arrow keys. Navigating it used to also nudge the
  selected node by a pixel per keypress, writing a trail of unintended offsets
  into the exported design.
- A numeric edit that a property rounds or clamps back to its current value is
  rejected visibly instead of leaving the field showing one number while the
  patch carried another — and no longer appends a no-op operation.
- A drag axis that moved less than the engagement threshold is left alone, so
  a pixel of vertical slop during a horizontal drag no longer shifts the node
  a whole grid step.
- A failed preview offers a retry rather than leaving a superseded render on
  screen, and **Reset draft** is enabled exactly when it will do something.
  That retry is offered only when a render is what failed — on an export error
  it used to re-render successfully, clear the message, and leave the designer
  believing a package had been written — and it fires once rather than doubling
  every later render for the rest of the session.
- Shortcuts require focus inside the design view, as documented. Focus on the
  document body used to count as "nowhere", so clicking non-focusable chrome
  elsewhere in the app left Backspace deleting nodes with no visible cause.
  Pressing anywhere in the view now claims focus.
- Delete refuses the scene root and read-only nodes from the keyboard too, and
  says why instead of doing nothing.
- A duplicated node shows its whole subtree immediately instead of appearing
  childless until the engine render lands.
- A malformed `Color` or `Vector2` — from a hand-edited draft, or any value
  missing a channel — no longer throws during render and unmount the tab. Every
  channel is validated, and an error boundary offers a reload rather than a
  blank panel.
- Accessibility: unique names for anchor/offset/position/scale/alpha fields,
  labelled note fields, `treeitem` role and focus on the same element with a
  roving tabindex and full arrow-key navigation, disabled alignment buttons
  described by their reason, a focus outline on canvas nodes, and larger
  control targets.

### Preview fidelity

- The project-wide UI theme (`gui/theme/custom`, `gui/theme/custom_font`) is now mirrored, so a preview matches the real game instead of falling back to the default Godot look.
- Signal connections are stripped alongside the scripts they target, removing missing-method errors from the preview log.
- The design viewport defaults to the project's declared resolution, and can be switched between presets (desktop, wide, mobile portrait/landscape) per draft.

### Editing surface

- `text` is editable on any Control exposing a serialized string property (Label, Button, LineEdit, …).
- `modulate` is editable on Controls and Node2Ds through a color picker with a separate alpha field.
- Anchor presets (top left … full rect) compute the anchors and offsets that preserve the node's current rect.
- Eight resize handles replace the single corner handle, and snapping now aligns the dragged edge to the grid instead of quantizing the drag delta.
- Multi-selection applies to move, duplicate, delete and the new six-way alignment tools.
- **Reset draft** returns to the source scene and stays undoable.

### Correctness

- Cancelling a preview no longer terminates the Godot worker. Requests are serialized host-side, so rapid edits reuse the running engine instead of paying a restart per keystroke.
- Concurrent renders can no longer launch two Godot processes for the same project.
- A mirror that predates a newly created scene is rebuilt automatically instead of failing to load it.
- Plugin error codes reach the browser through `details.pluginCode`; a stale-source export now offers an inline **Reload & rebase draft** action.
- Wheel zoom uses a non-passive listener, so the page no longer scrolls behind the canvas.
- Keyboard shortcuts only fire when focus is inside the design view, and gained `V`/`H`/`Escape`.
- Scene fingerprints follow `.tres` resources and the project theme, not just `.tscn` files.
- Fixed an escaping bug that broke `project.godot` key matching.

### Performance

- Project discovery is cached briefly, so a preview at typing cadence no longer rescans the workspace on every request.

## 0.1.0

First release: a **UI Studio** conversation tab that renders a text `.tscn`
through a real Godot 4 worker against a sanitized copy of the project, lets a
designer adjust the serialized layout, and exports a reference package for an
agent to implement. Selection, drag, single-handle resize, pan/zoom, grid snap,
the scene tree with drag-to-reparent, the layout inspector, per-scene drafts,
SHA-256 fingerprint guarding and one-click agent handoff all date from here.
