# 2D Asset Studio

The `asset-studio` plugin opens the current machine/session or project workspace directly. It combines a resource catalogue, the vendored PixelEditor drawing engine, AI candidates, editable revisions, and manual source-file saves. Existing settings, credentials and `.cadre/asset-studio` projects retain their IDs and paths.

## Files and persistence

- PNG, JPEG and static WebP import as full-resolution RGBA. ASE/ASEPRITE retain supported layers, frames, durations and tags. GIF and animated WebP are preview-only sources; generated animation export remains available.
- Resource discovery uses a six-level, 5,000-entry scan, excludes hidden/dependency/build directories and symlinks, and returns at most 300 files / 44 KiB. Incomplete scans are labelled. Visible panes refresh every five seconds and check the current source every two seconds, with immediate focus checks and merged in-flight requests.
- Private drafts use IndexedDB, keyed by connection, machine, session/project workspace and relative resource path. Accepted snapshots cross the frame bridge immediately. Failed writes retain a recovery copy for the app lifetime and keep the close guard dirty; they never claim a durable save.
- Source saves first persist a native editable revision and PNG thumbnail. A revision records the prior source fingerprint and the rendered fingerprint. Matching source bytes restore the editable revision even without this browser's draft. History is paged in groups of 50.
- Workspace writes validate paths, dimensions, content type and expected SHA-256 fingerprint on the service. Temporary replacement preserves the original on staging/index failure; a second fingerprint check precedes replacement. New names are create-only. JPEG transparency requires a chosen background or PNG.
- AI candidates bind to the resource, document version, animation frame and selection at submission. Acceptance rechecks after image decoding. Still images become layers; animation becomes a new editable document version. Late candidates remain available for opening separately.

## Limits and cleanup

The editor accepts sides up to 4,096 pixels, 128 MiB of decoded cel pixels, 32 million canvas/frame pixels and a 256 MiB undo budget. Operations exceeding those budgets preserve the current document. Larger raster sources offer an explicit smaller-copy action. No automatic quantization or shrinking is performed.

Document transfers are bounded to 160 MiB and use 8 MiB frame segments, with a 320 MiB aggregate host reservation. Filesystem staging splits at 32 MiB and assembles only within Studio's private staging directory; generic filesystem and other plugin bridge limits are unchanged. Source-save transfers can be cancelled. Interrupted transfers expire, and abandoned random staging files older than an hour are swept by writable catalogue requests. Desktop exports use bounded native sessions and replace the destination only after the complete file is flushed.

## Pixel Studio migration

The daemon atomically moves old `aseprite` enablement to `asset-studio`. The old plugin package, production manifest, registration and shipped frame are removed. Legacy draft recovery copies the editable document into 2D Studio and retains the original database. An older draft without connection provenance requires choosing the recovery connection explicitly.

The legacy browser adapter and manifest now exist only as fixtures under `packages/client/src/test-support` and `src/scenarios/fixtures`; development E2E tests continue exercising the same vendored drawing engine. `CADRE_PLUGIN_TEST_FRAMES=1` builds this fixture. Production bundles and their CSP exclude it.

`pixel/` derives from the local `dsh-aseprite` 0.3.1-cadre.9 source, with its MIT license retained. The service core is pinned to `dsh-game-asset-studio` 0.2.1-cadre.8. Only the required core update and editor code were brought over; unrelated 3D worktree edits were not imported.

## Validation

Run `pnpm --filter @cadre/asset-studio-plugin test`, the client bridge suites and `plugin-2d-studio.spec.ts`. `plugin-real-daemon.spec.ts` exercises discovery, drawing, byte-for-byte PNG verification, AI generation, candidate acceptance, native document export and saved source output through the real Rust daemon and supervised Node service, in both session and standalone project contexts.
