# Procedural FBX intake fixtures

Original block mannequin geometry (176 vertices/132 faces), rigid weights,
UVs and4×4 checker pixels authored for this test. The22 bone positions/names
come from the existing Quaternius CC0 motion reference in
../../motions/index.json; no proprietary FBX or Gear Zero code is included.
The original fixture additions are dedicated to CC0-1.0, matching that input.

Generated with Blender4.5.3 LTS, used only as a development fixture authoring
tool, from this directory:

```sh
blender --background --python make-fixture.py
```

The two FBX files differ only in embedded versus exact sibling checker.png
resource handling. Public Three.js0.185.1 FBXLoader and GLTFExporter produced
the converted GLB in a dedicated opaque-origin browser worker. Both Chromium
and WebKit produced self-contained textured skinned GLBs accepted by Cadre's
model parser and offline Sword Attack retargeting. Their PNG encoders produce
slightly different GLB bytes; neither result is a cross-browser byte oracle.
These procedural models prove this narrow path, not general FBX fidelity.
