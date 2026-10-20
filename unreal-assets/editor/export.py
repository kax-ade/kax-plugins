# CADRE unreal-assets: run inside the editor -- the Python commandlet, or the editor off screen with a
# renderer when asked for one (see unreal-shared/editor-script.mjs).
#
# Exports each asset it is given with the editor's own exporters: the glTF exporter plugin for
# GLB/glTF, the FBX exporters through an AssetExportTask, the PNG exporter for textures. The handler
# has already chosen every output path (inside the project's Saved/CadreExports); this script writes
# only there, and saves no package.
#
# Parameters arrive in the file named by CADRE_UE_IN; the answer goes to CADRE_UE_OUT, rewritten after
# every asset so a run that dies halfway still says what it finished.
import json
import os
import shutil
import time
import traceback

import unreal

with open(os.environ["CADRE_UE_IN"], encoding="utf-8") as f:
    params = json.load(f)

EDITOR = params.get("mode") == "editor"
# Baking a material into textures renders it, so it happens exactly when there is a renderer.
BAKE = EDITOR
results = []


def write_output():
    with open(os.environ["CADRE_UE_OUT"], "w", encoding="utf-8") as f:
        json.dump({"mode": "editor" if EDITOR else "commandlet", "materialsBaked": BAKE, "assets": results}, f, indent=1)


def messages(m):
    if m is None:
        return {}
    out = {}
    for key in ("errors", "warnings", "suggestions"):
        values = [str(x) for x in (getattr(m, key, None) or [])]
        if values:
            out[key] = values[:20]
    return out


def gltf_options():
    options = unreal.GLTFExportOptions()
    if not BAKE:
        # Without a renderer nothing can be baked; say so in the options rather than let the exporter
        # try for every material and warn.
        options.bake_material_inputs = unreal.GLTFMaterialBakeMode.DISABLED
    return options


def export_gltf(obj, path):
    m = unreal.GLTFExporter.export_to_gltf(obj, path, gltf_options(), set())
    if m is None:
        raise RuntimeError("the glTF exporter does not export this kind of asset")
    return messages(m)


FBX_EXPORTERS = {
    "StaticMesh": "StaticMeshExporterFBX",
    "SkeletalMesh": "SkeletalMeshExporterFBX",
    "AnimSequence": "AnimSequenceExporterFBX",
}


def export_task(obj, path, exporter_name):
    task = unreal.AssetExportTask()
    task.object = obj
    task.filename = path
    task.automated = True
    task.prompt = False
    task.replace_identical = True
    task.exporter = getattr(unreal, exporter_name)()
    if not unreal.Exporter.run_asset_export_task(task):
        raise RuntimeError("%s refused the export" % exporter_name)
    errors = [str(e) for e in (task.errors or [])]
    return {"errors": errors[:20]} if errors else {}


def kind_of(obj):
    if isinstance(obj, unreal.World):
        return "World"
    if isinstance(obj, unreal.SkeletalMesh):
        return "SkeletalMesh"
    if isinstance(obj, unreal.StaticMesh):
        return "StaticMesh"
    if isinstance(obj, unreal.AnimSequence):
        return "AnimSequence"
    if isinstance(obj, unreal.MaterialInterface):
        return "Material"
    if isinstance(obj, unreal.Texture2D):
        return "Texture"
    return None


def open_level(path):
    """The editor's world for the map at `path`: the one already open, or the map opened."""
    current = unreal.get_editor_subsystem(unreal.UnrealEditorSubsystem).get_editor_world()
    if current is not None and current.get_path_name().split(".")[0] == path:
        return current
    return unreal.EditorLoadingAndSavingUtils.load_map(path)


def export_one(item):
    path, base, fmt = item["asset"], item["base"], item["format"]
    entry = {"asset": path, "format": fmt}
    started = time.time()
    try:
        data = unreal.EditorAssetLibrary.find_asset_data(path) if unreal.EditorAssetLibrary.does_asset_exist(path) else None
        if data is None or not data.is_valid():
            entry.update(ok=False, error="no such asset")
            return entry
        if str(data.asset_class_path.asset_name) == "World":
            # A level is opened, never loaded as an asset first: a World held by a Python reference
            # cannot be replaced, and the editor's map load then fails fatally ("not cleaned up by
            # garbage collection"). A World loaded as an asset also has no levels to export.
            obj = open_level(path)
        else:
            obj = data.get_asset()
        if obj is None:
            entry.update(ok=False, error="the editor could not load it")
            return entry
        kind = kind_of(obj)
        entry["class"] = str(obj.get_class().get_name())
        if kind == "Texture":
            fmt = entry["format"] = "png"
        stem = os.path.basename(base)
        out = os.path.join(base, stem + ".gltf") if fmt == "gltf" else base + "." + fmt
        entry["file"] = out
        # The previous export of this name goes first, so a file found afterwards is this export's:
        # an exporter that fails without writing must not leave an old file reading as success.
        if fmt == "gltf":
            if os.path.isdir(base) and not os.path.islink(base):
                shutil.rmtree(base)
        elif os.path.lexists(out):
            os.remove(out)
        os.makedirs(os.path.dirname(out), exist_ok=True)
        if kind == "Texture":
            entry["messages"] = export_task(obj, out, "TextureExporterPNG")
        elif fmt in ("glb", "gltf"):
            if kind is None:
                entry.update(ok=False, error="%s has no glTF export (meshes, skeletal meshes, animations, materials, levels and textures do)" % entry["class"])
                return entry
            entry["messages"] = export_gltf(obj, out)
        elif fmt == "fbx":
            exporter = FBX_EXPORTERS.get(kind)
            if exporter is None:
                entry.update(ok=False, error="%s has no FBX export here; use glb" % entry["class"])
                return entry
            if kind in ("SkeletalMesh", "AnimSequence") and not EDITOR:
                # The FBX exporter builds a skinned component, which asserts without a renderer and
                # takes the whole run down with it (UE 5.7: SkinnedMeshComponent.cpp, MeshObject).
                entry.update(ok=False, error="%s to FBX needs the renderer; export it again with renderer: true" % entry["class"])
                return entry
            entry["messages"] = export_task(obj, out, exporter)
        else:
            entry.update(ok=False, error="unknown format %s" % fmt)
            return entry
        entry["ok"] = os.path.isfile(out)
        if entry["ok"]:
            entry["bytes"] = os.path.getsize(out)
        else:
            entry["error"] = "the exporter wrote no file"
        if not entry.get("messages"):
            entry.pop("messages", None)
    except Exception as e:
        entry.update(ok=False, error="%s: %s" % (type(e).__name__, e), trace=traceback.format_exc()[-1500:])
    finally:
        entry["seconds"] = round(time.time() - started, 2)
        if not entry.get("ok"):
            entry.pop("file", None)
    return entry


try:
    items = params.get("items") or []
    for i, item in enumerate(items):
        print("CADRE_PROGRESS %d/%d %s" % (i, len(items), item["asset"]), flush=True)
        results.append(export_one(item))
        write_output()
    print("CADRE_PROGRESS %d/%d done" % (len(items), len(items)), flush=True)
    write_output()
    # Written last: the run's work is done, whatever the editor's exit code says after this -- the
    # editor off screen has been seen to crash in its own shutdown (0xC0000005) after quit_editor.
    open(os.environ["CADRE_UE_DONE"], "w").close()
finally:
    if EDITOR:
        unreal.SystemLibrary.quit_editor()
