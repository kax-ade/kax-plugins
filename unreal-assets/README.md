# Unreal Assets

An Unreal Engine project's assets exported to GLB, glTF or FBX by **the editor's own exporters**, so
they can be looked at in the existing 3D Asset Studio (`cadre.3d-previewer`) rather than a second
renderer (gear-cadre-plugins#15, Tier 2). The editor reads the assets; nothing here parses or writes a `.uasset` itself.

## Tools

| Tool | Access | What |
| --- | --- | --- |
| `find_assets` | read | Asset paths from the files under `Content/` (and the project's plugins'), by name or folder |
| `export_assets` | write | Export up to 50 assets into `Saved/CadreExports/`; a run to poll |
| `export_status` | read | The run's state, last lines, errors |
| `export_result` | read | Per asset: class, file and size, or why it was refused |
| `list_exports` | read | The exported files, newest first, with the asset that wrote each |
| `cancel_export` | write | Stop an export |

## What exports to what

| Class | glb / gltf | fbx |
| --- | --- | --- |
| StaticMesh | yes | yes |
| SkeletalMesh | yes, skinned | with `renderer: true` |
| AnimSequence | yes, on its preview mesh | with `renderer: true`; skeleton and curves, no mesh |
| Material | yes, on a preview mesh | no |
| World (a level) | yes, the level opened | no |
| Texture2D | always `.png` | always `.png` |

Anything else is refused per asset, with its class, and the rest of the call goes on.

## How

- **Where files go.** `<Project>/Saved/CadreExports/<AssetName>.<ext>`, flat: inside the workspace,
  so the 3D Asset Studio's own workspace scan lists them (no change to that plugin), and under
  `Saved/`, which source control ignores. glTF gets `<AssetName>/<AssetName>.gltf`, because its
  buffers and images sit beside it. Two assets of one name in one call become `Name`, `Name-2`. The
  directory is created a component at a time on its real path, so a link planted there cannot send
  files outside the workspace.
- **Two ways to run the editor.** By default `editor/export.py` runs in the Python commandlet:
  headless, about 5 s to start. It has no renderer, so materials are not baked into glTF (only
  textures a material uses directly come through, and the export options say so rather than letting
  the exporter warn per material), and FBX of a skeletal mesh or animation is refused up front --
  the FBX exporter builds a skinned component, which asserts without a renderer and takes the whole
  run with it. `renderer: true` starts the editor itself off screen (`-ExecutePythonScript
  -RenderOffScreen -noxgeshadercompile`, about 25 s) and bakes.
- **`-noxgeshadercompile`** is there because a machine with IncrediBuild installed but not working
  hands the editor's shaders to XGE and waits forever.
- **A level** is opened with the editor's map loader, never loaded as an asset first: a World held by
  a Python reference cannot be replaced, and the map load then fails fatally.
- **A finished run is finished.** The editor off screen has been seen to crash in its own shutdown
  (`0xC0000005`) after `quit_editor()`. The script writes a `done` marker as its last act, and a run
  with the marker reads as succeeded (its exit code kept, with a note).
- **View GLB.** UE's FBX exporter references its textures without writing them, so an FBX shows
  untextured in any viewer; FBX is for taking a mesh into another tool.

## Verified

On UE 5.7.4, with the scratch project plus the engine's template mannequin:

- in the commandlet (≈5 s): a static mesh, `SKM_Manny_Simple`, a death animation, two levels, a
  material and a texture; a DataTable and a missing path refused with reasons;
- with the renderer (≈25-40 s): the mannequin baked (10 MB, 9 images), and as FBX (4 MB); the
  animation as FBX; glTF with baked PNGs beside it;
- every GLB and FBX loaded by the 3D Asset Studio's own three.js build (`pbr-render`'s `GLTFLoader`
  and `FBXLoader`): the baked mannequin renders textured, the animation poses its mesh.

## Tests

`pnpm test`: path parsing, file naming, `find_assets` over `Content/` and a plugin's content, both
command lines (the commandlet's, and the off-screen editor's with `-noxgeshadercompile`), refused
input, a link where the export directory goes, and `export_result`/`list_exports` read from two real
recorded runs.
