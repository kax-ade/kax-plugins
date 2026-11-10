# UI Studio in Gear Cadre

UI Studio reads Godot project assets, opens existing layouts, and saves editable designs in the selected game workspace. Original game source files remain unchanged until the user sends an exported implementation task to an agent.

- **Create layout** opens a blank canvas. Add images from the searchable asset library or native text, panels, buttons and rectangles. Move, resize, align, group, undo and autosave.
- **Open existing layout** imports serialized `.tscn` nodes with a Godot preview, scene tree and property inspector.
- **Capture layout** opens UI created by scripts, including autoload HUDs. The workspace owner explicitly trusts the game, chooses the scene and capture delay, then captures from a temporary copy with a separate `user://` directory. Capture reports its current phase, leaves other editor requests available, and supports cancellation with cleanup. Native nodes independent of locked drawing remain editable. Containers that include locked drawing are locked with all their children. Custom drawing stays in locked layers; it cannot be decomposed into native text or buttons automatically.
- **Export** writes the design, before/after images and implementation instructions. Captured layouts carry original source fingerprints and instructions for modifying the actual game's UI creation sites. **Send to Agent** sends that exported task only when the user presses it.

Runtime capture executes trusted game code and is not a sandbox. It captures one state; games that need interaction before reaching a screen should expose a scene that opens that state. Native Godot 4 and a graphical display (or Xvfb on Linux) are required for capture. Static asset editing still works without Godot. Capture requests a minimized window without focus; window-manager behavior can vary. Each capture creates a separately named layout. If game sources change, saved changes can be exported for review and reconciliation; changed snapshot files or preview settings still require a new capture. Original source hashes stay in `source-fingerprints.json`.

## Source and release

`editor/` contains the maintained upstream editor source and regression tests, imported from the local UI Studio 0.6.0-cadre.8 source. `vendor/` contains the built package used by both the browser frame and the shipped service. Keep those artifacts in sync:

```sh
pnpm --filter ui-studio build
pnpm --dir plugins/ui-studio/editor pack --out ../vendor/ui-studio-0.6.0-cadre.10.tgz
pnpm --filter @cadre/ui-studio-plugin update ui-studio
pnpm --filter ui-studio verify:vendor
```

Bump the editor package version and `PLUGIN_VERSION`, the tarball dependency, and the service version assertion together when publishing another revision.

## Verification

`pnpm test` includes the editor's unit and UI suites and the actual stdio service tests. The native Godot suite is explicit because it requires Godot and a graphical display:

```sh
pnpm --filter ui-studio test:all
pnpm --filter @cadre/client test:e2e
UI_STUDIO_GAME_WORKSPACE=/absolute/path/to/godot-games UI_STUDIO_EVIDENCE=/tmp/ui-studio-evidence pnpm --filter ui-studio test:games
```

The real-game browser workflow copies `tiny-legion` and `pond-kitchen`, places real assets, adds a native button, checks autosave, captures each main scene, and records desktop/compact screenshots. It never sends an agent message or edits the original game source.
