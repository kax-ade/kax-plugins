"""Curate the saved Verdant garden without changing game nodes or running game scripts.
Reads scene.preview metadata; outputs group definitions for scene.group.save. No writes to
scenes. Tree membership must match all six positions in tools/bake_garden.gd::tree_at.
"""
import argparse
import json
import math
from pathlib import Path


def organize(nodes):
    roots = [n for n in nodes if n['path'] != '.' and '/' not in n['path']]
    groups = []
    used = set()

    def add(name, category, members):
        paths = [n['path'] for n in members]
        assert paths and not used.intersection(paths), f'Overlapping group: {name}'
        used.update(paths)
        groups.append(dict(name=name, category=category, nodes=paths))

    def close(actual, expected):
        return all(abs(a-b) < .002 for a, b in zip(actual, expected))

    trees = 0
    for i, trunk in enumerate(roots):
        parts = roots[i:i+6]
        if len(parts) != 6 or [p.get('meshKind') for p in parts] != ['CylinderMesh', 'SphereMesh', 'SphereMesh', 'BoxMesh', 'BoxMesh', 'BoxMesh']:
            continue
        if not all(p['name'].startswith('树冠') for p in parts[1:3]):
            continue
        tx, ty, tz = trunk['position']
        size = (parts[1]['position'][1] - ty) / 1.7
        assert .8 < size < 1.6, 'Tree size no longer matches the generator'
        point = [tx, ty-1.4*size, tz]
        expected = [[tx, point[1]+3.1*size, tz], [tx+.5*size, point[1]+3.9*size, tz+.1*size]]
        expected += [[tx+math.sin(j*math.tau/3)*size*.48, point[1]+.055*size*.48, tz+math.cos(j*math.tau/3)*size*.48] for j in range(3)]
        assert all(close(p['position'], e) for p,e in zip(parts[1:], expected)), f'Tree parts changed near {trunk["path"]}'
        trees += 1
        add(f'庭院树 {trees:02}', 'vegetation', parts)
    assert trees == 40 and sum(n['name'].startswith('树冠') for n in nodes) == trees*2, 'Expected the 40 verified trees / 80 canopies'

    aliases = {
        'SanctuaryWater': ('环岛水面', 'terrain'), 'TempleGate': ('神殿大门', 'architecture'),
        'PuzzleBlock': ('推石机关', 'props'), 'PressurePlate': ('压力踏板', 'props'),
        'KeyChest': ('钥匙宝箱', 'props'), 'WindMeadow': ('风动草地（批量）', 'vegetation'),
        'HandLaidLimestone': ('铺装石板路（批量）', 'terrain'), 'MossyPathEdging': ('苔藓路缘（批量）', 'vegetation'),
        'FernClumps': ('蕨类草丛（批量）', 'vegetation'), 'IvoryMeadowFlowers': ('象牙白野花（批量）', 'vegetation'),
        'FallenCopperLeaves': ('落叶（批量）', 'vegetation'), 'SharedTreeBranches': ('共享树枝（批量）', 'vegetation'),
        'WeatheredShoreRocks': ('岸边风化岩（批量）', 'terrain'), 'ShoreReeds': ('岸边芦苇（批量）', 'vegetation'),
        'WaterLilyPads': ('睡莲叶片（批量）', 'vegetation'), 'GateCarvings': ('门扉雕饰（批量）', 'architecture'),
        'TempleRubble': ('神殿碎石（批量）', 'architecture'), 'WaystoneLantern': ('路标灯笼', 'props'),
        'HealingShrine': ('治愈祭坛', 'props'),
    }
    for n in roots:
        name = n['path']
        if name in aliases:
            label, category = aliases[name]
            members = [n]
            if name == 'PressurePlate':
                # The gold ring is a sibling in the generator, but belongs to this mechanism.
                ring = [r for r in roots if r.get('meshKind') == 'TorusMesh' and close(r['position'], [-7.5, .065, .1])]
                assert len(ring) == 1
                members += ring
            add(label, category, members)
        elif name.startswith('TemplePot') or name.startswith('Pot'):
            add(('神殿陶罐 ' if name.startswith('TemplePot') else '庭院陶罐 ') + str(int(name.removeprefix('TemplePot').removeprefix('Pot'))+1), 'props', [n])
    assert all(any(n['path'] == key for n in roots) for key in aliases), 'A named asset changed'

    # These are exact generator coordinates, not a proximity clustering rule.
    fixed = [
        ('岛屿地基', 'terrain', 'CylinderMesh', [[0,-1,0],[0,-.038,0],[0,-.48,0]]),
        ('步道底面', 'terrain', 'BoxMesh', [[0,.025,4.5],[-4.7,.025,4],[-7.5,.027,.5]]),
        ('神殿地面', 'architecture', 'BoxMesh', [[0,.04,-12.5]]),
        ('神殿围墙', 'architecture', 'BoxMesh', [[x*5.2,1.55,-7] for x in [-1,1]] + [[x*9.05,1.55,-12.4] for x in [-1,1]] + [[0,1.55,-18.25]]),
        ('神殿门框', 'architecture', 'BoxMesh', [[0,3.25,-7],[-1.85,1.8,-7],[1.85,1.8,-7]]),
    ]
    for label, category, kind, positions in fixed:
        members = []
        for position in positions:
            matches = [n for n in roots if n['path'] not in used and n.get('meshKind') == kind and close(n['position'], position)]
            assert len(matches) == 1, f'Cannot verify {label}: {position}'
            members += matches
        add(label, category, members)
    assert len(groups) <= 100
    return groups


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('manifest', type=Path)
    args = parser.parse_args()
    print(json.dumps(organize(json.loads(args.manifest.read_text())['nodes']), ensure_ascii=False, indent=2))
