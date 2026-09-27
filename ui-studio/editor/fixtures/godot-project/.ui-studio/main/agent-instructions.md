# Apply Godot layout design

Target scene: `main.tscn`
Design resolution: 640×360
Patch schema: `GodotLayoutPatchV1` v1 (plugin 0.2.0)

## Required workflow

1. Before editing anything, recompute SHA-256 for every file below. Stop and report a conflict if any value differs.
2. Read `layout.patch.json` (the operations, authoritative) and `scene.snapshot.json` (**the scene as it looks after the whole patch is applied** — its `fingerprint` field is still the pre-edit source hash). This summary is guidance.
3. Apply every supported operation to the source Godot project. Preserve typed Vector2, Rect2 and Color semantics.
4. `position` and `size` are runtime Control properties, not serialized ones. To move or resize a Control in a `.tscn`, write `offset_left/top/right/bottom` (alongside `anchor_*`); `scene.snapshot.json` carries the resulting offsets for every node. For children of Containers, change sibling order, size flags and custom minimum size instead of forcing position or size values the Container will overwrite.
5. For Node2D nodes, preserve local/global transform intent, including rotation, scale, skew, visibility and z-index.
6. Open/import the project with Godot 4, validate the edited scene, render the same 640×360 viewport, and compare it with `after.png` (`before.png` is the source baseline).
7. Report changed files, validation results, visual differences, and every operation that could not be applied exactly. Do not silently skip operations.

## Base fingerprint

- `main.tscn`: `10262098a687db9ff4aca9ff0020a40f57f65897d122e605eb5bdb82cfde7e3c`
- `parts/badge.tscn`: `f9cbab0fcde5231f42235f6cbb6318db8f47aa00fbf7486600a9b1648b500040`
- `project.godot`: `102515d0e117759466bc9409946a351ae80b9534ccc1be80f4372d7c79e0781b`

## Operations

- No layout operations were recorded.

## Target state

Write the properties in the third column; they are the serialized values that
reproduce the design. The rect in the last column is where the node ends up on
screen at 640×360 — use it to verify, never to type, since a
Control's rect is relative to its parent and `position`/`size` are runtime
properties that a `.tscn` does not store.

_No nodes changed geometry._

## Designer notes

_No scene notes._

### Per-node intent

_No per-node notes._

## Preview limitations

The preview renders a sanitized copy of the project with all scripts removed, so script-driven layout, runtime-generated content and `_draw()` output are absent from both PNGs. Treat such nodes as positioned by their serialized properties only. Scripts are deliberately outside the fingerprint above: a `.gd` change will not invalidate this design even though it may change what the scene really looks like at runtime.

Nodes outside the supported editing surface:

- None.

## Preview diagnostics

- **warning / PROJECT_SCRIPT_IGNORED:** Executable script resources were removed from main.tscn; script drawing and runtime behavior are not previewed.
