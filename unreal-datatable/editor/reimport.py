# CADRE unreal-datatable: refill the DataTable assets imported from one CSV or JSON file.
#
# Run inside the editor's Python commandlet. The tables are found by the asset registry's
# AssetImportData tag (the source file each was imported from), refilled with the engine's own CSV or
# JSON reader -- the same code the editor's Reimport runs -- and saved. Parameters in CADRE_UE_IN,
# the answer in CADRE_UE_OUT.
import json
import os

import unreal

with open(os.environ["CADRE_UE_IN"], encoding="utf-8") as f:
    params = json.load(f)

source = os.path.normcase(os.path.abspath(params["file"]))
registry = unreal.AssetRegistryHelpers.get_asset_registry()
registry.search_all_assets(True)
content_dir = unreal.Paths.convert_relative_path_to_full(unreal.Paths.project_content_dir())
# The project's own content roots: /Game, and each of the project's own plugins (the service names
# them); an engine or installed plugin's DataTable is not this project's to resave.
ROOTS = {"Game": content_dir}
ROOTS.update(params.get("mounts") or {})


def root_of(package):
    """(mount content folder, path under it) for a package in the project's own content, else None."""
    parts = package.strip("/").split("/", 1)
    if len(parts) == 2 and parts[0] in ROOTS:
        return ROOTS[parts[0]], parts[1]
    return None


def sources_of(asset):
    """The absolute source files an asset's AssetImportData tag names."""
    raw = asset.get_tag_value("AssetImportData")
    if not raw:
        return []
    try:
        entries = json.loads(str(raw))
    except ValueError:
        return []
    found = []
    package = str(asset.package_name)
    # The editor stores the source relative to the asset's own folder: /Game/Data/DT_X imported
    # from Content/Data/DT_X.csv records "DT_X.csv".
    root, rest = root_of(package)
    package_dir = os.path.join(root, os.path.dirname(rest))
    for entry in entries:
        rel = entry.get("RelativeFilename") or ""
        if os.path.isabs(rel):
            candidates = [rel]
        else:
            candidates = [os.path.join(package_dir, rel), os.path.join(root, rel)]
        for c in candidates:
            if c and os.path.exists(c):
                found.append(os.path.normcase(os.path.abspath(c)))
                break
    return found


tables = []
for asset in registry.get_assets_by_class(unreal.TopLevelAssetPath("/Script/Engine", "DataTable"), True):
    # Only the project's own content: an engine or installed plugin's DataTable is not this project's
    # to resave, and its import path is not this script's to look up.
    if root_of(str(asset.package_name)) is None:
        continue
    if source not in sources_of(asset):
        continue
    table = unreal.EditorAssetLibrary.load_asset(str(asset.package_name))
    if source.endswith(".json"):
        ok = unreal.DataTableFunctionLibrary.fill_data_table_from_json_file(table, params["file"])
    else:
        ok = unreal.DataTableFunctionLibrary.fill_data_table_from_csv_file(table, params["file"])
    saved = bool(ok) and unreal.EditorAssetLibrary.save_asset(str(asset.package_name), only_if_is_dirty=False)
    row_struct = table.get_editor_property("row_struct")
    tables.append({
        "path": str(asset.package_name),
        "rowStruct": row_struct.get_name() if row_struct else None,
        "rows": len(unreal.DataTableFunctionLibrary.get_data_table_row_names(table)),
        "filled": bool(ok),
        "saved": bool(saved),
    })

with open(os.environ["CADRE_UE_OUT"], "w", encoding="utf-8") as f:
    json.dump({"file": params["file"], "tables": tables}, f)
failed = [t["path"] for t in tables if not (t["filled"] and t["saved"])]
if failed:
    # The run must not read as succeeded when an asset kept its old rows.
    raise RuntimeError("not refilled and saved: " + ", ".join(failed))
# Written last: the run's work is done, whatever the editor's exit code says after this.
if os.environ.get("CADRE_UE_DONE"):
    open(os.environ["CADRE_UE_DONE"], "w").close()
