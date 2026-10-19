# Unreal Content Audit

Ship-blocking content defects in an Unreal Engine project, found by **the editor's own reading**
of it (gear-cadre-plugins#15, Tier 2): oversized and unstreamable textures, meshes with one LOD for
many triangles, long uncompressed sounds, leftover redirectors, and assets nothing references.
`.uasset` is never parsed here -- the issue's rule -- the asset registry is asked instead.

## How

`run_audit` starts a logged run (`unreal-shared/runs.mjs`) of the editor's Python commandlet:

```
UnrealEditor-Cmd <project> -run=pythonscript -script=<package>/service/editor/audit.py
  -EnablePlugins=PythonScriptPlugin -unattended -nopause -nullrhi -nosplash -NoSound -stdout
```

`editor/audit.py` reads the registry under `root` and writes a JSON report into the run's
directory (`CADRE_UE_IN` / `CADRE_UE_OUT`, `unreal-shared/editor-script.mjs`). Registry tags give a
texture's `Dimensions`, `Format` and `MipGenSettings`, and a mesh's `LODs` and `Triangles`, without
loading anything; sounds are loaded, because how one is compressed is not a tag. The commandlet has
no Slate and starts in about five seconds on UE 5.7, and nothing in the project is saved.

The read tools answer from the **newest finished audit**, so one run answers several questions.

## Tools

| Tool | Access | What |
| --- | --- | --- |
| `run_audit` | write (asks) | Start an audit: `root`, `checks`, thresholds |
| `audit_status` | read | The run's state and log |
| `audit_summary` | read | Counts per category |
| `texture_budget` | read | Every texture biggest first: estimated GPU MiB, format, mips, problems; totals by LOD group |
| `find_unreferenced` | read | Assets nothing references (maps and `DirectoriesToAlwaysCook` excepted) |
| `redirectors` | read | Object redirectors, their target and their referencers |
| `mesh_lods` | read | Meshes with one LOD and ≥ `lodTriangleThreshold` triangles (Nanite excepted) |
| `sound_compression` | read | Sounds stored as PCM for ≥ `audioSecondsThreshold` seconds |
| `fix_redirectors` | write (asks) | The engine's `ResavePackages -fixupredirects -projectonly` |
| `cancel_audit` | write | Stop a run |

"Unreferenced" means nothing in the registry references it; code can still load an asset from a
path string, so the answer is candidates, and says so. Texture memory is estimated from dimensions
and pixel format (a mip chain adds a third), not read from a cooked build.

## Verified

On UE 5.7.4 with a scratch project holding an 8192² texture, a 1000×600 texture, a one-LOD mesh,
a sound set to PCM, an unreferenced texture and a level referencing the rest through a material
instance: the audit (9 s) flagged exactly those, and `find_unreferenced` named exactly the sound and
the orphan texture. `fix_redirectors` ran clean. **Not verified on real content: a redirector** --
UE 5.7's rename fixes up every referencer it can save and then deletes the redirector, and refuses
to rename when it cannot, so the fixture could not be made to keep one; the redirector path is tested
on a recorded report only.

## Tests

`pnpm test`: the start command line and its input file against a fake engine, parameter checks,
and every read tool against `fixtures/audit-report.json` -- the report `audit.py` wrote on the
project above.
