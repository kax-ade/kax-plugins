"""Cadre retained editing: fixed create/export operations, never a user supplied script."""
import json
import os
import sys
import bpy


def main():
    operation = sys.argv[sys.argv.index('--') + 1]
    bpy.context.preferences.filepaths.save_version = 0
    if operation == 'create':
        bpy.ops.wm.read_factory_settings(use_empty=True)
        bpy.ops.import_scene.gltf(filepath=os.path.abspath('input.glb'))
        bpy.ops.file.pack_all()
    elif operation == 'export':
        # Disabled both on the command line and on the explicit document load.
        bpy.ops.wm.open_mainfile(filepath=os.path.abspath('input.blend'), load_ui=False, use_scripts=False)
    else:
        raise RuntimeError('Unknown retained editing operation.')
    # Snapshots are relocated. Never silently resolve a relative dependency against scratch.
    if bpy.data.libraries or any(image.source not in {'GENERATED', 'VIEWER'} and not image.packed_file and not image.packed_files for image in bpy.data.images):
        raise RuntimeError('External resources are not retained. In Blender choose File > External Data > Pack Resources, make linked objects local, then save and review the new saved card.')
    objects = list(bpy.context.scene.objects)
    meshes = [o for o in objects if o.type == 'MESH']
    if not meshes or len(meshes) > 128 or len(objects) > 1024:
        raise RuntimeError('Use at most 128 static meshes and 1024 objects.')
    if any(o.type not in {'MESH', 'EMPTY', 'CAMERA', 'LIGHT'} or o.instance_type != 'NONE' for o in objects):
        raise RuntimeError('Convert text, curves and other geometry to meshes and make instances real before saving for export.')
    if any(modifier.type == 'NODES' for o in meshes for modifier in o.modifiers):
        raise RuntimeError('Apply geometry nodes and make their instances real before saving for export.')
    if any(o.type == 'ARMATURE' or o.animation_data for o in objects):
        raise RuntimeError('Rigged and animated editing exports are not supported yet.')
    if any(o.data.shape_keys for o in meshes):
        raise RuntimeError('Morph editing exports are not supported yet.')
    # Count the same evaluated geometry that export_apply writes. Source mesh counts
    # miss saved subdivision, array and other modifiers. Refuse obvious subdivision
    # explosions before asking Blender to allocate the evaluated mesh.
    for obj in meshes:
        corners = sum(len(p.vertices) for p in obj.data.polygons)
        for modifier in obj.modifiers:
            if modifier.show_viewport and modifier.type == 'SUBSURF':
                corners *= 4 ** modifier.levels
                if corners > 1_000_000:
                    raise RuntimeError('The edited subdivision exceeds the static mesh limit. Reduce its levels and save again.')
    vertices = triangles = 0
    graph = bpy.context.evaluated_depsgraph_get()
    for obj in meshes:
        evaluated = obj.evaluated_get(graph)
        try:
            mesh = evaluated.to_mesh()
            vertices += len(mesh.vertices)
            triangles += sum(len(p.vertices)-2 for p in mesh.polygons)
            if vertices > 1_000_000 or triangles > 1_000_000:
                raise RuntimeError('The edited model exceeds the static mesh limit.')
        finally:
            evaluated.to_mesh_clear()
    bpy.context.preferences.filepaths.save_version = 0
    if operation == 'create':
        bpy.ops.wm.save_as_mainfile(filepath=os.path.abspath('output.blend'), compress=False)
    else:
        bpy.ops.export_scene.gltf(filepath=os.path.abspath('output.glb'), export_format='GLB',
                                  export_animations=False, export_cameras=False, export_lights=False,
                                  export_apply=True, use_active_scene=True)
    with open('report.json', 'w', encoding='utf8') as file:
        json.dump({'operation': operation, 'vertices': vertices, 'triangles': triangles,
                   'warning': 'Inspect the saved static model before explicitly putting it back.'}, file)


if __name__ == '__main__':
    main()
