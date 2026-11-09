# UI Studio

An installable DeepSeek Harness Web plugin that turns an existing Godot 4 project into a visual asset library and an editable screen-design canvas. **UI Studio** explains the project’s visual systems, recommends complete pages such as Gameplay HUD and Chest Reward Popup, builds a deterministic first draft from real project art, and exports a strict contract for an agent to implement. Static previews never execute project scripts. Runtime capture requires explicit trust and runs a temporary game copy with a separate save directory. The designer does not edit original game source files.

## Install

The package ships prebuilt Host and browser bundles, so installing it runs no build script. Packing from a source checkout does: `lib/` is generated, and `prepack` builds it.

```bash
npm pack
dsh plugin --profile web add ./ui-studio-0.6.0-cadre.10.tgz
dsh web
```

The local 0.6.0-cadre.10 candidate adds automatic scene fitting, responsive scene panels, and safe drag cancellation on zoom changes. It also includes editing and save reliability fixes, independent exports for scene-layout copies, concurrent preview cleanup, and unobstructed canvas controls. Version 0.6.0 adopts the UI Studio identity throughout. It registers no compatibility aliases and
does not automatically migrate data from earlier plugin identities.

Restart the Web profile after installing or upgrading a plugin. For local development, rebuild and reinstall the tarball because DSH profile membership is intentionally not hot-swapped.

## Requirements

- `@deepseek-ai/dsh@0.1.1-rc.2`, Web profile
- Godot 4.x
- Text `.tscn` scenes in a project within three levels of a registered DSH workspace
- Node.js 22 or newer for development

Godot discovery order is plugin `godotPath`, `GODOT_BIN`, `godot`/`godot4` on `PATH`, then common platform locations. An explicit profile override looks like:

```yaml
- id: ui-studio
  config:
    godotPath: /absolute/path/to/godot
    renderTimeoutMs: 30000
```

## Workflow

1. Open **UI Studio** from the DSH sidebar and choose a Workspace in the non-modal right panel. The older conversation tab remains available, but layout state belongs to the project rather than that Session.
2. Resume a shared layout, import an existing serialized `.tscn`, create a blank layout, or choose an explained recommendation. Existing scenes open as real script-free Godot renders with a node tree; blank and recommended layouts open in Asset Canvas.
3. Open the editable draft. The canvas contains the locked arena background, run information, currency, lower-left HP/shield/level, and five lower-right skill slots using five real project icons. The left library exposes searched, paged semantic collections and collapses state families into one component card.
4. Drag assets or add Godot-native Text, Panel, Button and Rectangle elements. New Buttons use a complete project normal/hover/pressed/disabled family when available, otherwise a native Godot Button. To swap an existing HUD image, select it and double-click a library image: its stable element ID, semantic parent group, anchors and exact geometry are preserved. Multi-select, align/distribute, group, move, grid/smart-snap, resize, rotate, crop/fill, anchor, lock/hide, duplicate, delete and undo/redo. The right inspector continuously runs the deterministic linter. Layout responds to the plugin's actual measured width—even when Harness navigation is open. Compact and narrow layouts keep the Canvas as the only inline workspace region, move Assets/Inspector into modal drawers, and retain Focus Canvas, Export, undo/redo and all Fit modes under **More**. Header controls toggle their active drawer; the close control, backdrop and Escape dismiss it as well.
5. Drafts autosave under `.ui-studio/layouts/` in the game repo. Every save carries a revision and content etag; a stale editor cannot overwrite a newer shared version and can instead load it or save its local work as a copy.
6. Choose an existing target `.tscn` or a new project-relative path. **Export** writes:

```text
.ui-studio/screens/<design-name>-<layout-hash>/
├── screen-design.json
├── asset-manifest.json
├── design-tokens.json
├── lint-report.json
├── agent-instructions.md
├── initial.png
└── target.png
```

Runtime capture opens native nodes created by scripts and autoloads. Custom drawing, its ancestors and all nodes sharing its Container layout are locked visual references. Native animations are frozen at capture time. Embedded viewport content and particles are also locked image references. Captures run as background jobs with phase/status and cancellation; the Cadre host restricts script execution to the workspace owner. Historical snapshots are mirrored on demand. Capture exports check original source hashes and describe applying changes at the original UI creation sites; the frozen scene is never an implementation target. If original source files change, a separate review package preserves the saved operations and asks the agent to reconcile them without editing game files. Changes to the captured scene or preview settings still block export. Recapturing starts a new layout and retains the old one.

Imported scene layouts export their patch, snapshots and instructions under `.ui-studio/<scene-path-without-extension>-<layout-hash>/`. Copies retain separate packages even when they target the same scene.

7. **Send to Agent** is enabled only when blocking issues are resolved. From the project page it reuses or creates a blank Session for the selected Workspace, queues the generated task, and opens that Session. The designer itself never rewrites source `.tscn` files.

The handoff requires exact asset paths, node types, anchors, button state families and visual geometry. A runtime-built UI must first be extracted into a reusable serialized `.tscn`, then instantiated by its existing script; the agent is explicitly forbidden from scattering new layout constants through GDScript.

## Asset catalog and safety

`AssetCatalogV1` indexes canonical images, fonts, themes, materials, shaders and text scenes. `.import` files contribute importer metadata but never appear as duplicate cards. Assets are classified as editable, locked context or preview-only; all browser requests use opaque IDs that the Host resolves again against the authoritative session project.

Static reference discovery reads `ExtResource`, literal `preload/load`, `AssetDB.tex()`, manifest mappings and scene references. It does not execute those files. Symlinks, invalid `res://` escapes, active/external SVG content and browser-supplied machine paths are rejected or omitted.

The Canvas keeps at most 60 asset cards in the DOM per page. Visible canvas and recommendation imagery is prioritized; library thumbnails then load one at a time as interruptible low-priority work and pause for save/export/creation RPCs. PNG decoding and resizing runs in a cancellable, time-bounded worker thread with a fingerprint cache, so it cannot stall the Host event loop. Catalog `.tscn` cards use deterministic script-free metadata previews. Concurrent cold or expired catalog consumers share one authoritative scan. Draft save/open and keystroke-debounced lint use that verified snapshot while rechecking each referenced file and project boundary, so the editor control plane never waits for an unrelated full catalog refresh; refresh/export use the fresh path, and export still re-hashes every used asset before writing. The complete project Button state family is prefetched before this image traffic. Search treats spaces, underscores and dashes as equivalent token separators, so a Godot-style name such as `skill_iron_wall` is directly searchable. Failed thumbnails display a placeholder and can be explicitly retried. Library and Layers remain accessible during selection; single-node alignment uses the viewport.

## Preview safety model

The Host derives the authoritative project from `WorkspaceRegistry` for the project page, or from `ctx.agents.get(sessionId).session.header.cwd` for the compatibility tab; browser-supplied local paths are not accepted. Original projects are never opened by Godot during preview. The optional runtime capture executes trusted scripts in a temporary copy; it is not a security sandbox for untrusted games.

Before rendering, the plugin creates an isolated temporary project, copies a small allowlist of display/render/theme settings, removes external and embedded scripts plus their signal connections from every mirrored `.tscn`/`.tres`, excludes GDExtension/binaries, and links passive assets in read-only (copying them read-only where linking is unavailable). A persistent loopback-only JSONL worker loads only this sanitized mirror. Import caches and worker output stay inside the temporary project, which the plugin removes when it stops; a detached watcher removes it at host exit if a build was still writing at that moment.

Background inference reads GDScript only as text. It recognizes literal scene/resource references and optional `{ "assets": { "id": { "path": "res://…" } } }` manifests, then issues an opaque candidate ID to the browser. The worker draws a verified passive image below the target at `CanvasLayer(-100)` only when the target render is mostly transparent. Context nodes never enter the snapshot or layout patch, and exported instructions mark the background as visual reference only.

On macOS, the native-rendering worker launches in the background with a non-focusable 1×1 window positioned outside the visible desktop. Scene changes reuse the existing worker. It is replaced only when the mirror is rebuilt — because a file the scene depends on changed content, gained or lost a dependency — or when the worker itself fails, or the plugin shuts down. Exactly one worker is owned per project at any moment, and a burst of previews shares a single rebuild.

This prevents ordinary project scripts, autoloads, editor plugins and extensions from running in the preview path. It is a defense for trusted developer-owned projects, not a claim that arbitrary malicious Godot resource syntax is a secure sandbox.

## Supported editing surface

- Project images and scene components, plus Godot-native Text (`Label`), Panel (`PanelContainer`), Button and Rectangle (`ColorRect`) elements
- Existing serialized 2D/UI scenes through a real rendered preview, node tree, move/resize/visibility edits, ordering, duplicate/delete, undo/redo and non-destructive layout patches
- Selection and multi-selection, grouping, align/distribute, move, resize, rotation, crop/fill, anchors, hierarchy, lock/hide, duplicate/delete, grid and smart snap, pan/zoom and undo/redo
- Deterministic layout lint, versioned screen-design contracts, agent handoff and static implementation verification

The MVP deliberately excludes `.scn`, 3D, TileMap editing, arbitrary resource/property editing, animation editing and realtime cursors/CRDT. Runtime capture preserves `_draw()` output as locked visual layers, not editable native components. Git or a shared filesystem transports project layout JSON between machines.

## Development and verification

```bash
pnpm install
pnpm check
pnpm test:integration
pnpm test:ui
pnpm test:browser
pnpm test:e2e
pnpm test:real-project     # GDU_REAL_PROJECT=/path/to/a/godot4/project
```

`pnpm check` runs TypeScript, unit/UI tests and the production build. `pnpm test:all` also runs the installed Godot worker integration. `pnpm test:browser` checks editor layouts and opaque-frame copying; it uses the workspace client’s Playwright installation with Chromium and WebKit. The real-project suite renders a full game's scenes, asserts the preview keeps autoloads, scripts and editor plugins out, and hashes the whole project tree before and after to prove nothing was written into it. `pnpm test:e2e` creates a temporary DSH home, installs the packed plugin into a clean Web profile, boots stock DSH on an ephemeral port, verifies the boot manifest and loads the classic browser bundle, then removes the temporary profile.

Independent QA evidence lives in `artifacts/qa/` in the repository; it is not part of the published package.

`pnpm test:browser` checks toolbar hit targets, selection actions, and inspector labels in Chromium at four editor widths. It uses the sibling Aseprite plugin's Playwright installation; standalone checkouts can set `UI_STUDIO_PLAYWRIGHT_MODULE` to an installed Playwright module path.
