# 2D Asset Studio

The `asset-studio` plugin opens the current machine/session or project workspace directly. It combines a resource catalogue, the vendored PixelEditor drawing engine, AI candidates, editable revisions, and manual source-file saves. Existing settings, credentials and `.cadre/asset-studio` projects retain their IDs and paths.

## Files and persistence

- PNG, JPEG and static WebP support pixel editing and saving in the source format. ASE/ASEPRITE retain supported layers, frames, durations and tags. GIF and animated WebP decode all composited frames and preserve order, timing and loop count through editing and animation export. Multi-frame documents cannot silently save as a still image. GIF timing must be representable in 10 ms increments; timing outside the document range is preview-only with a reason.
- SVG previews are rasterized after XML/CSS validation rejects scripts, external resources and document types. SVG, BMP, TIFF and AVIF create editable PNG or Aseprite copies; conversions never overwrite the source. SVG copy dimensions are explicit. PSD layers, SVG vector editing and engine-specific resource containers are outside the supported formats. `resource.inspect` reports preview, editing and export capabilities and limitations.
- The Assets list stays on the left, including narrow panes. Discovery scans incrementally without a total depth, entry or resource cutoff; opaque continuations bind to the workspace, search and format. Pages process at most 1,000 entries or 100 matching resources and report unreadable directories. Hidden/dependency/build directories and symlinks remain excluded. The list renders only its visible rows. Small catalogues refresh every five seconds; all catalogues refresh on focus or request. Current sources are checked every two seconds. Loading, failed scans, empty workspaces and empty searches have separate states; failures offer retry.
- Private drafts use IndexedDB, keyed by connection, machine, session/project workspace and relative resource path. Accepted snapshots cross the frame bridge immediately. Failed writes retain a recovery copy for the app lifetime and keep the close guard dirty; they never claim a durable save.
- Source saves first persist a native editable revision and PNG thumbnail. A revision records the prior source fingerprint and the rendered fingerprint. Matching source bytes restore the editable revision even without this browser's draft. History is paged in groups of 50.
- Workspace writes validate paths, dimensions, content type and expected SHA-256 fingerprint on the service. Temporary replacement preserves the original on staging/index failure; a second fingerprint check precedes replacement. New names are create-only. JPEG transparency requires a chosen background or PNG.
- AI candidates bind to the resource, document version, animation frame and selection at submission. Acceptance rechecks after image decoding. Still images become layers; animation becomes a new editable document version. Late candidates remain available for opening separately.

## Limits and cleanup

The editor accepts sides up to 4,096 pixels, 128 MiB of decoded cel pixels, 32 million canvas/frame pixels and a 256 MiB undo budget. Operations exceeding those budgets preserve the current document. Larger raster sources offer an explicit smaller-copy action. No automatic resizing or frame truncation is performed. Animated copies also retain the 256-frame limit.

Document transfers are bounded to 160 MiB and use 8 MiB frame segments, with a 320 MiB aggregate host reservation. Filesystem staging splits at 32 MiB and assembles only within Studio's private staging directory; generic filesystem and other plugin bridge limits are unchanged. Source-save transfers can be cancelled. Interrupted transfers expire, and abandoned random staging files older than an hour are swept by writable catalogue requests. Desktop exports use bounded native sessions and replace the destination only after the complete file is flushed.

Packaged service discovery honors explicit `CADRE_PLUGIN_ROOT`, then resolves plugin bundles beside the running executable (including macOS app Resources), then tries checkout discovery. It does not require the daemon to start in a checkout or inherit the desktop environment. Service paths are resolved again on retry after a bundle repair.

## Pixel Studio migration

The daemon atomically moves old `aseprite` enablement to `asset-studio`. The old plugin package, production manifest, registration and shipped frame are removed. Legacy draft recovery copies the editable document into 2D Studio and retains the original database. An older draft without connection provenance requires choosing the recovery connection explicitly.

The legacy browser adapter and manifest now exist only as fixtures under `packages/client/src/test-support` and `src/scenarios/fixtures`; development E2E tests continue exercising the same vendored drawing engine. `CADRE_PLUGIN_TEST_FRAMES=1` builds this fixture. Production bundles and their CSP exclude it.

`pixel/` derives from the local `dsh-aseprite` 0.3.1-cadre.9 source, with its MIT license retained. The service core is pinned to `dsh-game-asset-studio` 0.2.1-cadre.8. Only the required core update and editor code were brought over; unrelated 3D worktree edits were not imported.

## Validation

Run `pnpm --filter @cadre/asset-studio-plugin test`, the client bridge suites, `plugin-2d-studio.spec.ts` and `plugin-2d-catalogue.spec.ts`. `plugin-real-daemon.spec.ts` exercises discovery, drawing, byte-for-byte PNG verification, AI generation, candidate acceptance, native document export and saved source output through the real Rust daemon and supervised Node service, in both session and standalone project contexts. It also covers SVG/BMP copies and animated GIF editing with a real daemon. To verify packaged service lookup, run it with `CADRE_PLUGIN_ROOT` unset and `CADRE_TEST_BINARY` pointing to the freshly built app’s `Contents/MacOS/cadre`.
