"""Real Blender contract check. Run explicitly: python3 test-blender-tools.py /path/to/Blender.

Generates its own original fixtures in a temporary directory. Makes no network/provider call.
This test is separate from Node panel tests and refuses to run without an executable argument.
"""
import hashlib
import json
from pathlib import Path
import shutil
import struct
import subprocess
import sys
import tempfile


def main():
    if len(sys.argv) != 2:
        raise SystemExit('Usage: python3 test-blender-tools.py /absolute/path/to/Blender')
    engine = str(Path(sys.argv[1]).resolve(strict=True))
    helper = Path(__file__).with_name('blender-tools.py')
    root = Path(tempfile.mkdtemp(prefix='cadre-blender-contract-'))

    def run(folder, args, succeeds=True):
        env = {'HOME': str(folder), 'TMPDIR': str(folder), 'PATH': '/usr/bin:/bin:/usr/sbin:/sbin',
               'BLENDER_USER_RESOURCES': str(folder / 'resources')}
        result = subprocess.run([engine, '-b', '--factory-startup', '--disable-autoexec', '-noaudio',
                                 '--python-exit-code', '1'] + args, cwd=folder, env=env,
                                stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=60)
        (folder / 'log.txt').write_bytes(result.stdout)
        if (result.returncode == 0) != succeeds:
            raise AssertionError(str(folder) + '\n' + result.stdout.decode(errors='replace')[-5000:])
        return result.stdout

    def document(path):
        data = path.read_bytes()
        length = struct.unpack_from('<I', data, 12)[0]
        return json.loads(data[20:20+length])

    reports = {}
    for kind in ('single', 'shared', 'morph'):
        fixture = root / kind
        fixture.mkdir()
        extra = ''
        if kind == 'shared':
            extra = 'obj=bpy.context.active_object\nother=obj.copy()\nbpy.context.collection.objects.link(other)\nother.location.x=3\n'
        if kind == 'morph':
            extra = "obj=bpy.context.active_object\nobj.shape_key_add(name='Basis')\nkey=obj.shape_key_add(name='Squash')\nkey.data[0].co.z+=0.5\n"
        (fixture / 'make.py').write_text(
            'import bpy,os\nbpy.ops.wm.read_factory_settings(use_empty=True)\n'
            'bpy.ops.mesh.primitive_uv_sphere_add(segments=32,ring_count=16,radius=1,location=(0,0,2))\n'
            + extra + "bpy.ops.export_scene.gltf(filepath=os.path.abspath('sphere.glb'),export_format='GLB',export_animations=False)\n")
        run(fixture, ['--python', 'make.py'])
        source = fixture / 'sphere.glb'
        doc = document(source)
        if kind == 'shared':
            assert len([node for node in doc['nodes'] if 'mesh' in node]) == 2
            assert len(doc['meshes']) == 1, 'fixture must really contain shared mesh data'
        if kind == 'morph':
            assert doc['meshes'][0]['primitives'][0]['targets'], 'fixture must have morph targets'
        before_hash = hashlib.sha256(source.read_bytes()).hexdigest()
        inspect_folder = fixture / 'inspect'
        inspect_folder.mkdir()
        shutil.copy(source, inspect_folder / 'input.glb')
        shutil.copy(helper, inspect_folder / 'blender-tools.py')
        (inspect_folder / 'request.json').write_text(json.dumps({'operation': 'inspect'}))
        run(inspect_folder, ['--python', 'blender-tools.py', '--', 'request.json'])
        inspection = json.loads((inspect_folder / 'report.json').read_text())
        assert inspection['before'] == inspection['after']
        assert not (inspect_folder / 'output.glb').exists()
        assert hashlib.sha256((inspect_folder / 'input.glb').read_bytes()).hexdigest() == before_hash
        reports[f'{kind}/inspect'] = inspection
        for operation, params in [('simplify', {'triangles': 500}), ('repair', {}), ('fit', {'height': 1.5, 'turn': 90})]:
            folder = fixture / operation
            folder.mkdir()
            shutil.copy(source, folder / 'input.glb')
            shutil.copy(helper, folder / 'blender-tools.py')
            (folder / 'request.json').write_text(json.dumps({'operation': operation, **params}))
            output = run(folder, ['--python', 'blender-tools.py', '--', 'request.json'], succeeds=kind != 'morph')
            if kind == 'morph':
                assert b'Morph targets are not supported' in output
                assert not (folder / 'output.glb').exists()
                continue
            report = json.loads((folder / 'report.json').read_text())
            result = document(folder / 'output.glb')
            assert not result.get('animations') and not result.get('skins') and not result.get('extensionsUsed')
            assert report['clipsBefore'] == [] and report['clipsAfter'] == []
            if operation == 'simplify':
                assert report['after']['triangles'] < report['before']['triangles']
            if operation == 'fit':
                assert abs(report['after']['height'] - 1.5) < 0.001
                assert abs(report['after']['min'][2]) < 0.001
            assert hashlib.sha256((folder / 'input.glb').read_bytes()).hexdigest() == before_hash
            assert hashlib.sha256(source.read_bytes()).hexdigest() == before_hash
            reports[f'{kind}/{operation}'] = report
    print(json.dumps({'directory': str(root), 'successfulOperations': len(reports), 'morphRefusals': 3, 'reports': reports}, indent=2))


if __name__ == '__main__':
    main()
