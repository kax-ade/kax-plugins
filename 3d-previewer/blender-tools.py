"""Cadre fixed mesh tools. No user script, add-on or .blend is loaded."""
import json
import math
import os
import sys

import bpy
import bmesh
from mathutils import Vector


def measure(objects):
    points = [o.matrix_world @ Vector(corner) for o in objects for corner in o.bound_box]
    if not points:
        raise RuntimeError('The model has no mesh bounds.')
    low = [min(p[i] for p in points) for i in range(3)]
    high = [max(p[i] for p in points) for i in range(3)]
    values = low + high
    if not all(math.isfinite(v) for v in values):
        raise RuntimeError('Non-finite model bounds.')
    return {'triangles': sum(sum(len(p.vertices) - 2 for p in o.data.polygons) for o in objects),
            'vertices': sum(len(o.data.vertices) for o in objects), 'height': high[2] - low[2],
            'min': low, 'max': high}


def thumbnail(objects):
    """Render a bounded, deterministic thumbnail for the checked static mesh."""
    points = [o.matrix_world @ Vector(corner) for o in objects for corner in o.bound_box]
    low = Vector((min(p.x for p in points), min(p.y for p in points), min(p.z for p in points)))
    high = Vector((max(p.x for p in points), max(p.y for p in points), max(p.z for p in points)))
    center = (low + high) / 2
    extent = max((high - low).length, 0.1)
    scene = bpy.context.scene
    for candidate in ('BLENDER_EEVEE_NEXT', 'BLENDER_EEVEE', 'BLENDER_WORKBENCH'):
        try:
            scene.render.engine = candidate
            break
        except TypeError:
            continue
    else:
        raise RuntimeError('No supported Blender thumbnail renderer is available.')
    scene.render.resolution_x = 256
    scene.render.resolution_y = 256
    scene.render.resolution_percentage = 100
    scene.render.image_settings.file_format = 'PNG'
    scene.render.film_transparent = False
    scene.render.filepath = os.path.abspath('thumbnail.png')
    world = bpy.data.worlds.new('Cadre thumbnail world')
    world.color = (0.04, 0.05, 0.07)
    if getattr(world, 'node_tree', None) is not None:
        nodes = world.node_tree.nodes
        nodes.clear()
        bg = nodes.new('ShaderNodeBackground')
        bg.inputs[0].default_value = (0.04, 0.05, 0.07, 1.0)
        bg.inputs[1].default_value = 1.0
        out = nodes.new('ShaderNodeOutputWorld')
        world.node_tree.links.new(bg.outputs[0], out.inputs[0])
    scene.world = world
    camera_data = bpy.data.cameras.new('Cadre thumbnail camera')
    camera = bpy.data.objects.new('Cadre thumbnail camera', camera_data)
    scene.collection.objects.link(camera)
    camera.location = center + Vector((1.55, -1.8, 1.2)).normalized() * (extent * 2.4)
    camera.rotation_euler = (center - camera.location).to_track_quat('-Z', 'Y').to_euler()
    camera_data.lens = 52
    scene.camera = camera
    light_data = bpy.data.lights.new('Cadre thumbnail key', 'AREA')
    light_data.energy = 900
    light_data.shape = 'DISK'
    light_data.size = extent * 2
    light = bpy.data.objects.new('Cadre thumbnail key', light_data)
    scene.collection.objects.link(light)
    light.location = center + Vector((1.2, -1.4, 2.0)).normalized() * (extent * 2)
    light.rotation_euler = (center - light.location).to_track_quat('-Z', 'Y').to_euler()
    bpy.ops.render.render(write_still=True)


def main():
    request_path = sys.argv[sys.argv.index('--') + 1]
    with open(request_path, encoding='utf8') as file:
        request = json.load(file)
    bpy.ops.wm.read_factory_settings(use_empty=True)
    bpy.ops.import_scene.gltf(filepath=os.path.abspath('input.glb'))
    objects = [o for o in bpy.context.scene.objects if o.type == 'MESH']
    if not objects or len(objects) > 128 or any(o.type == 'ARMATURE' for o in bpy.context.scene.objects):
        raise RuntimeError('Choose a static mesh model with at most 128 mesh objects.')
    if any(o.animation_data for o in bpy.context.scene.objects):
        raise RuntimeError('Animated models are not supported by fixed mesh tools.')
    if any(obj.data.shape_keys for obj in objects):
        raise RuntimeError('Morph targets are not supported by fixed mesh tools.')
    for obj in objects:
        if obj.data.users > 1:
            obj.data = obj.data.copy()
    before = measure(objects)
    operation = request['operation']
    if operation == 'inspect':
        # Report-only inspection mirrors Gear Zero's Blender report mode: no output is
        # exported or retained, and the source scene remains untouched.
        with open('report.json', 'w', encoding='utf8') as file:
            json.dump({'before': before, 'after': before, 'clipsBefore': [], 'clipsAfter': [],
                       'warning': 'Read-only inspection; no Blender result was exported.'}, file,
                      allow_nan=False)
        return
    if operation == 'simplify':
        ratio = min(1.0, request['triangles'] / max(1, before['triangles']))
        if ratio >= 1.0:
            raise RuntimeError('The target must be below the original triangle count.')
        for obj in objects:
            modifier = obj.modifiers.new('Cadre simplify', 'DECIMATE')
            modifier.ratio = ratio
            with bpy.context.temp_override(object=obj, active_object=obj):
                bpy.ops.object.modifier_apply(modifier=modifier.name)
    elif operation == 'repair':
        for obj in objects:
            mesh = bmesh.new()
            try:
                mesh.from_mesh(obj.data)
                bmesh.ops.remove_doubles(mesh, verts=list(mesh.verts), dist=0.00001)
                edges = [e for e in mesh.edges if e.is_boundary]
                if edges:
                    bmesh.ops.holes_fill(mesh, edges=edges, sides=32)
                bmesh.ops.recalc_face_normals(mesh, faces=list(mesh.faces))
                mesh.to_mesh(obj.data)
                obj.data.update()
            finally:
                mesh.free()
    elif operation == 'fit':
        height = before['height']
        if height <= 1e-8:
            raise RuntimeError('A flat model cannot be fitted by height.')
        scale = request['height'] / height
        if not math.isfinite(scale) or not 0.00001 <= scale <= 100000:
            raise RuntimeError('The requested scale is outside the fixed tool limit.')
        # One parent preserves mesh transforms and relative placement. Blender is Z-up;
        # its glTF exporter converts the result back to glTF Y-up.
        pivot = bpy.data.objects.new('Cadre fit', None)
        bpy.context.scene.collection.objects.link(pivot)
        for obj in list(bpy.context.scene.objects):
            if obj != pivot and obj.parent is None:
                obj.parent = pivot
        pivot.scale = (scale, scale, scale)
        pivot.rotation_euler.z = math.radians(request['turn'])
        bpy.context.view_layer.update()
        bounds = measure(objects)
        pivot.location.z -= bounds['min'][2]
    else:
        raise RuntimeError('Unknown fixed operation.')
    bpy.context.view_layer.update()
    after = measure(objects)
    if operation == 'fit' and abs(after['height'] - request['height']) > max(0.0001, request['height'] * 0.001):
        raise RuntimeError('The fitted height check failed.')
    if operation == 'simplify' and after['triangles'] >= before['triangles']:
        raise RuntimeError('Simplification did not reduce the triangle count.')
    bpy.ops.export_scene.gltf(filepath=os.path.abspath('output.glb'), export_format='GLB',
                              export_animations=False, export_cameras=False, export_lights=False)
    thumbnail(objects)
    with open('report.json', 'w', encoding='utf8') as file:
        json.dump({'before': before, 'after': after, 'clipsBefore': [], 'clipsAfter': [],
                   'warning': 'Inspect the result visually. Repair and simplification can alter topology, UV seams and materials.'}, file, allow_nan=False)


if __name__ == '__main__':
    main()
