import bpy,json,os
from mathutils import Vector
bpy.ops.wm.read_factory_settings(use_empty=True)
source=json.load(open('bones.json'))[:22]
parents=[None,0,1,2,3,4,3,6,7,8,3,10,11,12,0,14,15,16,0,18,19,20]
def point(row):
 x,y,z=row['at'];return Vector((x,-z,y))
arm=bpy.data.armatures.new('CadreFixtureRig')
rig=bpy.data.objects.new('CadreFixtureRig',arm);bpy.context.collection.objects.link(rig)
bpy.context.view_layer.objects.active=rig;rig.select_set(True)
bpy.ops.object.mode_set(mode='EDIT')
for i,row in enumerate(source):
 bone=arm.edit_bones.new(row['name']);bone.head=point(row)
 child=next((j for j,p in enumerate(parents) if p==i),None)
 bone.tail=point(source[child]) if child is not None else bone.head+Vector((0,0,.07))
 if (bone.tail-bone.head).length<.01:bone.tail=bone.head+Vector((0,0,.07))
 if parents[i] is not None:bone.parent=arm.edit_bones[source[parents[i]]['name']]
bpy.ops.object.mode_set(mode='OBJECT')
vertices=[];faces=[];groups=[]
for i,row in enumerate(source):
 bone=arm.bones[row['name']];a=bone.head_local;b=bone.tail_local
 center=(a+b)*.5;radius=.105 if i in [0,1,2,3,5] else .045
 rotation=Vector((0,0,1)).rotation_difference((b-a).normalized())
 base=len(vertices)
 for x,y,z in [(-1,-1,-1),(1,-1,-1),(1,1,-1),(-1,1,-1),(-1,-1,1),(1,-1,1),(1,1,1),(-1,1,1)]:
  vertices.append(center+rotation@Vector((x*radius,y*radius,z*max(.03,(b-a).length*.43))))
 for face in [(0,3,2,1),(4,5,6,7),(0,1,5,4),(2,3,7,6),(0,4,7,3),(1,2,6,5)]:faces.append(tuple(base+j for j in face))
 groups.append(list(range(base,base+8)))
mesh=bpy.data.meshes.new('CadreOriginalBlockMannequin');mesh.from_pydata(vertices,[],faces);mesh.update()
obj=bpy.data.objects.new('CadreOriginalBlockMannequin',mesh);bpy.context.collection.objects.link(obj)
uv=mesh.uv_layers.new(name='UVMap')
for poly in mesh.polygons:
 for loop,xy in zip(poly.loop_indices,[(0,0),(1,0),(1,1),(0,1)]):uv.data[loop].uv=xy
for row,indices in zip(source,groups):obj.vertex_groups.new(name=row['name']).add(indices,1,'REPLACE')
modifier=obj.modifiers.new('HumanoidSkin','ARMATURE');modifier.object=rig;obj.parent=rig
image=bpy.data.images.new('CadreAuthoredChecker',width=4,height=4,alpha=True)
colors=[(1,.05,.05,1),(.05,1,.05,1),(.05,.05,1,1),(1,1,.05,1)]
image.pixels=[v for y in range(4) for x in range(4) for v in colors[(x+y)%4]]
image.filepath_raw=os.path.abspath('checker.png');image.file_format='PNG';image.save()
mat=bpy.data.materials.new('CadreAuthoredChecker');mat.use_nodes=True
bsdf=mat.node_tree.nodes.get('Principled BSDF');bsdf.inputs['Roughness'].default_value=.65
texture=mat.node_tree.nodes.new('ShaderNodeTexImage');texture.image=image
mat.node_tree.links.new(texture.outputs['Color'],bsdf.inputs['Base Color']);obj.data.materials.append(mat)
bpy.ops.object.select_all(action='DESELECT');obj.select_set(True);rig.select_set(True)
bpy.context.view_layer.objects.active=obj
bpy.ops.export_scene.fbx(filepath=os.path.abspath('humanoid-embedded.fbx'),use_selection=True,object_types={'ARMATURE','MESH'},add_leaf_bones=False,use_armature_deform_only=True,bake_anim=False,path_mode='COPY',embed_textures=True,axis_forward='-Z',axis_up='Y')
bpy.ops.export_scene.fbx(filepath=os.path.abspath('humanoid-sidecar.fbx'),use_selection=True,object_types={'ARMATURE','MESH'},add_leaf_bones=False,use_armature_deform_only=True,bake_anim=False,path_mode='RELATIVE',embed_textures=False,axis_forward='-Z',axis_up='Y')
print('CADRE_FIXTURE',len(vertices),len(faces),len(arm.bones))
