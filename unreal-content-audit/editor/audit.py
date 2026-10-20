# CADRE unreal-content-audit: run inside the editor's Python commandlet.
#
# Reads the asset registry -- the editor's own index of every package, kept from the editor's own
# reading of .uasset files -- and answers with JSON. Tags (a texture's dimensions, a mesh's LOD count)
# come from the registry without loading anything; only sounds are loaded, because how a sound is
# compressed is not a registry tag. Nothing is saved, moved or deleted.
#
# Parameters arrive in the file named by CADRE_UE_IN; the answer goes to CADRE_UE_OUT.
import json
import os
import re

import unreal

with open(os.environ["CADRE_UE_IN"], encoding="utf-8") as f:
    params = json.load(f)

ROOT = params.get("root") or "/Game"
CHECKS = set(params.get("checks") or ["textures", "meshes", "sounds", "redirectors", "unreferenced"])
MAX_TEXTURE = int(params.get("maxTextureSize") or 4096)
LOD_TRIANGLES = int(params.get("lodTriangleThreshold") or 5000)
# Not `or`: 0 is a threshold someone can mean ("every PCM sound").
AUDIO_SECONDS = float(params["audioSecondsThreshold"]) if params.get("audioSecondsThreshold") is not None else 10.0
ALWAYS_COOK = [p.rstrip("/") for p in (params.get("alwaysCook") or [])]
LIMIT = int(params.get("limit") or 2000)

# Bits per pixel of the common GPU formats, for an estimate of a texture's memory. An unknown
# format is counted as 32 bpp and marked estimated.
BPP = {"DXT1": 4, "BC1": 4, "DXT5": 8, "BC3": 8, "BC4": 4, "BC5": 8, "BC6H": 8, "BC7": 8, "ASTC_4x4": 8,
       "B8G8R8A8": 32, "R8G8B8A8": 32, "G8": 8, "G16": 16, "FloatRGBA": 64, "R16F": 16, "R32F": 32,
       "ETC2_RGB": 4, "ETC2_RGBA": 8, "V8U8": 16}

registry = unreal.AssetRegistryHelpers.get_asset_registry()
registry.search_all_assets(True)
assets = registry.get_assets_by_path(ROOT, recursive=True)


def progress(done, total, what):
    print("CADRE_PROGRESS %d/%d %s" % (done, total, what), flush=True)


def tag(asset, key):
    value = asset.get_tag_value(key)
    return None if value is None or value == "" else str(value)


def is_pow2(n):
    return n > 0 and (n & (n - 1)) == 0


def package(asset):
    return str(asset.package_name)


def class_name(asset):
    return str(asset.asset_class_path.asset_name)


options = unreal.AssetRegistryDependencyOptions(include_soft_package_references=True, include_hard_package_references=True,
                                                include_searchable_names=False, include_soft_management_references=True,
                                                include_hard_management_references=True)

report = {"root": ROOT, "assetCount": len(assets), "engine": unreal.SystemLibrary.get_engine_version(), "checks": sorted(CHECKS), "counts": {}}


def keep(name, items):
    """At most LIMIT of a category's items, with the whole category's counts beside them."""
    report["counts"][name] = {"total": len(items), "withProblems": sum(1 for x in items if x.get("problems")), "kept": min(len(items), LIMIT)}
    return items[:LIMIT]
total = len(assets)

if "textures" in CHECKS:
    textures = []
    for i, a in enumerate(assets):
        if class_name(a) not in ("Texture2D", "TextureCube", "Texture2DArray", "VolumeTexture"):
            continue
        dims = tag(a, "Dimensions") or ""
        m = re.match(r"^(\d+)x(\d+)(?:x(\d+))?", dims)
        if not m:
            continue
        w, h = int(m.group(1)), int(m.group(2))
        fmt = tag(a, "Format") or "unknown"
        mips = tag(a, "MipGenSettings") != "TMGS_NoMipmaps"
        bpp = BPP.get(fmt.replace("PF_", ""))
        # A cube is six faces; an array or a volume is as many surfaces as its third dimension. When
        # the registry does not give that third number, the estimate says so rather than undercount.
        cls = class_name(a)
        layers, layers_known = 1, True
        if cls == "TextureCube":
            layers = 6
        elif cls in ("Texture2DArray", "VolumeTexture"):
            layers_known = m.group(3) is not None
            layers = int(m.group(3)) if layers_known else 1
        # A full mip chain adds a third for a 2D surface (each mip a quarter of the last), but a seventh
        # for a volume, whose mips halve in depth too (each an eighth).
        chain = (8 / 7 if cls == "VolumeTexture" else 4 / 3) if mips else 1
        bytes_ = int(w * h * layers * (bpp or 32) / 8 * chain)
        problems = []
        if max(w, h) > MAX_TEXTURE:
            problems.append("larger than %d" % MAX_TEXTURE)
        if not (is_pow2(w) and is_pow2(h)):
            problems.append("not a power of two (no mips, cannot stream)")
        if not mips and max(w, h) > 512:
            problems.append("no mipmaps")
        if tag(a, "NeverStream") == "True" and max(w, h) >= 2048:
            problems.append("never streams")
        textures.append({"path": package(a), "class": class_name(a), "width": w, "height": h, "format": fmt,
                         "mips": mips, "bytes": bytes_, "estimated": bpp is None or not layers_known, "lodGroup": tag(a, "LODGroup"),
                         "problems": problems})
        if i % 200 == 0:
            progress(i, total, "textures")
    textures.sort(key=lambda t: -t["bytes"])
    report["textures"] = keep("textures", textures)
    by_group = {}
    for t in textures:
        by_group[t["lodGroup"] or "none"] = by_group.get(t["lodGroup"] or "none", 0) + t["bytes"]
    report["textureTotals"] = {"count": len(textures), "bytes": sum(t["bytes"] for t in textures),
                               "withProblems": sum(1 for t in textures if t["problems"]), "bytesByLodGroup": by_group}

if "meshes" in CHECKS:
    meshes = []
    for a in assets:
        if class_name(a) not in ("StaticMesh", "SkeletalMesh"):
            continue
        lods = int(tag(a, "LODs") or 0)
        tris = int(tag(a, "Triangles") or 0)
        nanite = tag(a, "NaniteEnabled") == "True"
        problems = []
        if lods <= 1 and tris >= LOD_TRIANGLES and not nanite:
            problems.append("one LOD for %d triangles" % tris)
        meshes.append({"path": package(a), "class": class_name(a), "lods": lods, "triangles": tris,
                       "nanite": nanite, "problems": problems})
    meshes.sort(key=lambda m: (-len(m["problems"]), -m["triangles"]))
    report["meshes"] = keep("meshes", meshes)

if "sounds" in CHECKS:
    sounds = []
    for a in assets:
        if class_name(a) != "SoundWave":
            continue
        duration = float(tag(a, "Duration") or 0)
        entry = {"path": package(a), "duration": duration, "sampleRate": int(tag(a, "SampleRate") or 0),
                 "channels": int(tag(a, "NumChannels") or 0), "problems": []}
        # Compression is a property, not a tag: load the sound (the editor reads its own format).
        sound = unreal.EditorAssetLibrary.load_asset(package(a))
        if sound is not None:
            try:
                # str() of an engine enum is "<SoundAssetCompressionType.PCM: 3>": the name is the member.
                raw = str(sound.get_editor_property("sound_asset_compression_type"))
                found = re.search(r"\.([A-Za-z_0-9]+)", raw)
                kind = found.group(1) if found else raw
                entry["compression"] = kind
                if kind == "PCM" and duration >= AUDIO_SECONDS:
                    entry["problems"].append("uncompressed PCM for %.0f s" % duration)
            except Exception as error:  # an engine without the property
                entry["compression"] = "unknown (%s)" % error
        sounds.append(entry)
    report["sounds"] = keep("sounds", sounds)

if "redirectors" in CHECKS:
    redirectors = []
    for a in assets:
        if class_name(a) != "ObjectRedirector":
            continue
        refs = [str(r) for r in registry.get_referencers(a.package_name, options)]
        target = None
        obj = unreal.EditorAssetLibrary.load_asset(package(a))
        if obj is not None:
            try:
                target = obj.get_path_name()
            except Exception:
                target = None
        redirectors.append({"path": package(a), "referencers": refs, "target": target})
    report["redirectors"] = keep("redirectors", redirectors)

if "unreferenced" in CHECKS:
    unreferenced = []
    for i, a in enumerate(assets):
        cls = class_name(a)
        path = package(a)
        # Maps are where references start, and redirectors are reported on their own.
        if cls in ("World", "ObjectRedirector"):
            continue
        if any(path == p or path.startswith(p + "/") for p in ALWAYS_COOK):
            continue
        refs = [str(r) for r in registry.get_referencers(a.package_name, options) if str(r) != path]
        if not refs:
            unreferenced.append({"path": path, "class": cls})
        if i % 500 == 0:
            progress(i, total, "references")
    report["unreferenced"] = keep("unreferenced", unreferenced)
    report["unreferencedNote"] = ("Nothing in the asset registry references these. A game can still load one by path "
                                  "at run time (a soft path built in code, a data table string), so check before deleting.")

with open(os.environ["CADRE_UE_OUT"], "w", encoding="utf-8") as f:
    json.dump(report, f)
progress(total, total, "done")
# Written last: the run's work is done, whatever the editor's exit code says after this.
if os.environ.get("CADRE_UE_DONE"):
    open(os.environ["CADRE_UE_DONE"], "w").close()
