# Game Design

An optional project/session editor for the files a game team and its agents already share.
Create or adopt the game in Game Library, enable **Game Design**, and open it from the project
or chat plugin picker. If the registered project contains several games, enter a safe relative
**Game subfolder**. Leave it blank when the workspace is the game.

- **Notes** edits existing level-two chapters in the manifest's `NOTES.md`. Suggested chapters
  are added only on Save. Unknown chapters, preamble, fenced examples and Rules stay intact.
  A save keeps the original game ID/notes path, rereads the document and refuses a changed chapter; edits elsewhere can merge.
  Chapters are identified by unique title and exact body. Moving an unchanged chapter is allowed;
  a delete/recreate with identical text is indistinguishable. Duplicate titles refuse edits.
- **Name & direction** edits the manifest title, localized names, genre, art direction, target
  languages and leaderboard plans. A leaderboard has a stable ID, localized names, score order,
  run/total aggregation and finite bounds. These describe authoring intent; publication, score
  submission, translation and runtime integration are separate work. Malformed or future-version
  design fields show a readable warning and raw metadata; the form preserves those files and other
  design pages stay available.
- **Values** edits actual `data/values.json`, with quick controls for top-level scalar values
  and the complete JSON. Missing values are created only on explicit Save. Nested/unknown values
  survive quick edits. Duplicate keys, unsafe integers, non-finite numbers and deeply nested JSON
  are refused rather than silently rounded or discarded. Invalid values remain visible for repair.
- **Runtime boards** edits `gear-zero-leaderboards.json` at the game root or under `public/`, separately from the leaderboard plans above. Validate 1–5 boards, localized names, safe whole-number bounds, point/time format and optional rate limits; preview how a score is checked without submitting it. Both files are shown and root takes precedence. Reads allow 64 KiB for repair; valid saves must fit 16 KiB. Save retains exact JSON and unknown fields and checks the original game identity and both file versions. Refresh retains drafts; compare both paths before explicitly adopting a new baseline. Godot uses the root file; built web games normally serve `public/`. Game code and build output still need to use the declaration. This page never publishes a game or ranks scores.
- **Reference board** stores static PNG/JPEG/WebP covers and references as actual project files
  under `references/cadre-design/`. Selecting an image stays local until **Save selected image**;
  Cancel writes nothing. Limits: 512 KiB per new image, 4096 pixels per side, 16 million pixels,
  24 references, 96 retained upload files and 32 MiB retained images. Legacy Ideas images can be
  read up to 4 MiB. Header dimensions are checked before browser decoding; no server decoder runs.
  Caption/order/removal changes only metadata; images remain on disk. Interrupted uploads and
  removed images are listed for explicit reuse. Manage retained files outside the editor if full. A damaged or over-quota retained image
  directory reports a warning and refuses new attachments; notes, values and metadata stay editable.

Refresh keeps drafts and their original save baseline. Compare the latest saved content, then
explicitly keep the draft against that baseline or discard it. Opening another folder asks
before discarding unsaved work. A selected image keeps its original manifest baseline through
refresh; after a conflict, cancel and reselect it for the current files. A caption draft for a
changed reference has a latest-saved comparison and explicit baseline recovery, preserving current
typing until Save. Chapter bodies must close code fences so unrelated chapters stay editable.
Numbers whose decimal tokens change when read and rewritten are refused before metadata edits.
If an edit commits but another source prevents refreshing, the service reports
`EDIT_SAVED_REFRESH_FAILED` and explicitly says the edit was saved. Refresh the files before
retrying; the original draft remains available.
Any caption draft for a
removed reference stays visible for copying or explicit discard. Removed custom chapter drafts stay
in the Notes sidebar. If refreshed metadata becomes unsupported, an existing metadata draft stays
visible for copying and explicit discard. Reopening reads disk. Browser-only drafts are not presented as saved.

The shared manifest keeps `id`, `origin`, `engine`, notes path and unknown keys. It adds optional
`names`, `cover: { id, path, mime }` and `design: { version: 1, genre, artStyle, languages,
leaderboards }`. Game Library follows the project title/cover for new entries. Explicit local
names remain overrides (**Use game name** resets them); legacy names remain overrides. A local
cover wins until the project's cover ID changes; Reset cover returns to the project cover.

The read-only `cadre_game_design__read_design` agent tool reads the same files and paths. The
bundled skill explains them. Saves do not run models or change project instructions, README,
engine/build configuration or Git settings.

## Storage and concurrency limits

The existing generic Node router authorizes the workspace and method access; the service checks
its trusted write bit again. Every path is relative to the selected game. Symlink components,
symlink files, special files and hardlinked write targets are refused. Reads are bounded before
allocation; new files are published exclusively and existing files replaced atomically after a
fingerprint/inode recheck. This is protection against ordinary stale edits, not a transactional
sandbox against a malicious concurrent process swapping directory components or writing after
the final check. That residual race applies to reads, opens and replacements; Node's portable
path API provides no directory-handle custody. `O_NOFOLLOW` is used where the platform exposes it.
Each file is read separately; `read_design` is not a multi-file transactional snapshot.

An exclusive per-game `.cadre-design.lock` serializes cooperating writers. A crashed writer's
lock is retained. **Recover stopped owner lock** removes one only after verifying its stored local
host/PID is no longer running and rechecking the lock's identity/content. Live, unknown or remote
owners remain locked for manual inspection. A PID reused by another live process safely refuses
automatic recovery. A bounded write already dispatched may finish after a frame disconnects.


## Game Assets contribution

The same package includes **Game Assets**, a project/chat catalogue backed by `catalogue.mjs` and
the generic authorized Node service. It reads supported things/needs rows and assets.json descriptions,
preserves unknown content/array shapes, and saves known fields with original game ID and whole-file
SHA-256 CAS. It shelves assets/public/assets with literal source references, explicit Final declarations
and opt-in durable baseline comparisons. No static label claims runtime integration.

Review quoted selections and make requests before explicitly adding an unsent draft to the bound chat.
Make accepts requirements, excludes Final and performs no generation/upload/payment/send action.
Project-only views offer copyable request text. Studio links verify the selected game identity
and open its selected subfolder; a nested game opens at project scope rather than reusing the
original chat's directory. Closing the requesting frame cancels pending navigation.

Explicit imports stage full ordered 24 KiB chunks (except the final part), at most 4 MiB/file and
two retained imports. Bounded receipts persist each accepted part’s size and SHA-256 before publishing
hash-prefixed files exclusively under assets/imported. Only that prefix can be fingerprint-checked
into retained trash (32 files/64 MiB), and restore refuses occupied paths/changed payloads.
Completed retained imports offer **Finish import** to retry publication/cleanup after interruption.
Discard removes bounded, regular import parts, including an unrecorded part left by interruption;
unknown files preserve the receipt for outside inspection. Publication and restore retain intent
before changing the destination so matching completed work can resume cleanup. Restore also
reconciles a pending trash move that left the original unchanged. Empty files are not trashed.
No automatic binding or recursive cleanup occurs.
Requirement bindings and references share a cache capped at 128 fingerprints and 64 MiB per
snapshot. Source-text reads stop at 4 MiB. File request preparation revalidates current usage
and baseline comparison; stale evidence requires refreshing before preparing context.
The cooperative lock/no-follow/CAS boundary and portable Node race limits described above also apply.

## Offline and imported model actions

3D Asset Studio uses the Game Design file service to search 252 bundled Quaternius CC0 motions,
review conservative humanoid mappings and preview real GLB bytes without project writes. Explicit
application retains a hash-named model and either keeps it separate or CAS-updates one exact
non-Final thing. Existing clips, geometry, materials, inverse binds and originals stay intact.
Library retargeting uses anatomical limb/palm geometry, including complete finger chains. Partial
hands remain unanimated. A local GLB can use exact-rest copy or bounded sampled world-rest transfer,
with explicit mapping and root-motion scale. Rollback restores only a verified thing binding;
separate assets have none. Prepared receipts never replay automatically.

The agent tools `inspect_game_model`, `search_model_actions` and `apply_model_actions` use the same
exact game/model/catalogue fingerprints and trusted daemon write authority. Review mappings and
fresh versions before a write. These operations make no network or inference call. Numeric motion
thumbnail cards show an expressive frame of the bundled library person; individual previews reuse
the explicit joint map on the inspected target without changing action selection or project files.
Rig creation and pose editing are separate. Runtime integration needs
verification in the game's own engine. See `motions/README.md` for license/data provenance and
reproduction. Core integration owns host confirmation, preview rendering and packaged service files.

The optional per-action `pose` reply is `{version:1, frame, points}`. `frame` is a30Hz
sample0–3999, selected by greatest summed shortest body-world rotation from rest (fingers omitted;
earliest tie wins). `points` has69 finite numbers: normalized x/y in[0,1], depth in[-1,1].
Point order is hips/spine/spine-mid/chest/neck/head, shoulder/upper-arm/forearm/hand for left then
right, thigh/calf/foot/toe for left then right, and head-top. Root motion participates in FK;
centred fitting intentionally removes whole-body travel. It is a standard skeleton illustration,
not a thumbnail of the target mesh. Unknown versions/malformed supplied poses are refused by the
updated viewer; absent poses retain text compatibility with older services.

## Explicit FBX intake

With Game Design0.6.0, 3D Asset Studio0.4.0 and an updated client, select an FBX in
assets/ or public/assets/ and choose Convert and preview FBX. Raw selection never
parses it on the main thread. The isolated classic worker uses public Three.js
FBXLoader/GLTFExporter, bounded preflight and checked PNG/JPEG ImageBitmap loading;
no network or main-thread fallback. Requires worker OffscreenCanvas/FileReader APIs.
Only ordinary binary7.4/7.5 skinned humanoids with supported geometry, materials and
transform clips fit this path. Source plus siblings/output each fit4MiB; images fit
2048²/eight images/8Mpixels. Constraints, layered textures, blend shapes and unsupported
maps/structures refuse. Inspect skin, textures and scale before explicit confirmed
Import separate GLB. Phong/Lambert becomes an approximate GLB PBR material.

model.fbx.source reads exact checked source/sibling snapshots; model.fbx.import
rechecks game/source/resource versions and trusted write role, then independently
validates browser-supplied GLB bytes. It writes an immutable hash-named separate model
and content-hashed receipt in .cadre/fbx-imports/, preserving source/catalogue. Receipt
association is unverified derivation, not conversion attestation. Read-only
model.fbx.history verifies receipts/outputs, at most128directory entries/eight matching
imports. New receipts refuse at capacity; identical existing imports remain reusable.
A failed receipt write may leave a separate output for manual inspection. A dispatched
write can finish after navigation; returning to the source discovers its receipt.
Public dependencies and MIT notices are retained under third-party/.

## Assembled 2D characters

Game Assets → 2D rigs reads thing-linked `data/rigs/<id>.json` (also the
`public/data` layout), displays articulated image parts and data moves, and
previews declared values-group dials. Explicit confirmed saves change only
selected numeric literals after checking game/things/rig/pictures/values versions;
Final and read-only things refuse. Original rig/images and all unrelated values
bytes remain intact. Correction context is prepared as unsent text in the bound
chat. No provider call, arbitrary game-code evaluation, code-only move recording
or live engine broadcast occurs in this data workflow.

Rendering uses conservative full-move fit bounds, finite combined dial products
(±16) and coordinate budgets. Per-move unsent notes survive navigation; playing
or tuning clears stale marks. Up to 24 unsaved dial changes can accumulate.

## Named Web move films

Game Assets → Move films uses the daemon's native film manager for code-only or
rig things with named moves. Game Design 0.9.0 requires an updated client/daemon,
a Mac daemon with configured Node.js and installed Chrome, and an existing Web build with the public
`__studio.demo(name)` runtime contract. Only the machine owner can explicitly
approve starting/cancelling game scripts. No package build command is guessed
or executed. Other daemon hosts explicitly refuse capture until their process-tree
teardown is supported; rebuild/export the game after source changes.

Rust owns the frozen build, private browser profile, worker process groups,
timeout/cancellation, eight-film cache, PNG integrity and attachment creation.
The worker serves only frozen files over loopback and invokes the declared start.
It captures 30 PNG frames after a 1.2-second settle, nominally 100 ms apart,
retaining actual timestamps, with validated crops, 480-pixel image edges and a
12 MiB film ceiling. External HTTP requests and WebSockets are blocked; owner
consent still uses Cadre's current execution model, not a protected sandbox.

The frame UI supports pause/seek/step/speed, per-move notes, frame marks and
local numeric preview values. Preview overlays only the frozen data file.
`film.values` confirms a CAS save of at most 24 existing numeric literals in
declared move value groups. Final/read-only/stale saves refuse; unrelated bytes
are preserved. No Live broadcast occurs.

The confirmed host `host.film.prepare` bridge calls native `film.request` with
structured identifiers and a note; the frame supplies neither attachment bytes
nor destination paths. Native code rehashes the source and verifies cached frame
pixels before creating a marked PNG/contact sheet plus JSON receipt under
`.cadre/attachments/`. The host rechecks its bound chat before inserting checked
paths and context into an unsent composer. Changes/refusals preserve correction
notes. Navigation cancels capture, with a five-second owner-status lease as a
disconnected-frame fallback. Refilming replaces old IDs; FIFO eviction agrees
with the view. Restart loses cached films and sweeps abandoned capture runs;
staged files persist. Direct native engine
filming, source build automation, protected workspaces and OAuth are separate.

## Toolbox (supported G23 slice)

Open **Toolbox** from the project/chat picker or Game Assets. It discovers the bound machine's installed studio surfaces, saves validated reference/thing request drafts and linked retries, and hands reviewed text to the original chat without sending. Execution reuses the installed native/API/Gear Zero services and their current readiness, models, quotes and retained jobs; mandatory host confirmation and finite native coin allowances apply; Final things cannot be targeted by generation drafts. Read-only tools `read_toolbox` and `read_toolbox_request` expose saved metadata/full drafts to agents.

Explicitly record selected local files into immutable SHA-256 snapshots under `.cadre/toolbox/`. Reference copies stay outside shipping assets. Result lineage and optional request IDs survive restart. Explicit imports create unique `assets/imported/` copies and optionally associate compatible things with whole-file CAS and Final acknowledgement; originals and old versions remain. Snapshot and source availability are reported separately. Bounds: 64 requests, 64 results, 4 MiB per result, 64 MiB aggregate; eight records per page. Supported formats: PNG/JPEG/WebP, self-contained GLB, MP4/WebM, MP3/WAV/OGG/M4A. GLTF/FBX/external-sidecar GLB are refused. Bytes/extension metadata do not prove media or engine validity. Failed late index/thing updates return retained recovery file paths.

Choose a saved request and an explicit provider route to dispatch once. Native Codex images consume ChatGPT included limits; configured image API supports create/edit/action grids; Gear Zero supports its available image/model/video/audio operations. Read live parameter descriptors and supply bounded options/server IDs or fingerprinted local inputs, including multiview sides. Retained job status is polled from the actual provider. Copy completed verified bytes into references and an immutable shelf snapshot, then import separately. Ambiguous dispatch is retained and never replayed. Host receipts are limited to 64 per game/chat and 256 per profile. No shared/remote execution shelf or deletion UI; files over 4 MiB remain in provider history. Origin checks support macOS/Linux and are not an OS sandbox. Production inference was not invoked during validation.

**Results across games** reads bounded metadata from listed games in the local owner’s Game Library (up to 200 games, 64 results each). Search names/game titles and filter by media or game; the default is the loaded game. Missing or inaccessible shelves remain partial-search warnings. This view does not revalidate snapshots/source bytes. Open the original game Toolbox for inspection and explicit imports; foreign imports and agent sends are not offered. Opening requires an existing registered project/subfolder. Searches expire after five minutes or a library/connection change. This is local-owner browsing, with no shared/remote shelf.
