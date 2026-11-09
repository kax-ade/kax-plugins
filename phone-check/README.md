# Phone Check

Phone Check supplies the desktop panel and Playwright dependency anchor for Cadre's native hidden playtest service. The daemon owns admission, frozen sources, helper program, validated PNGs and receipts. Old `service.mjs`/runner/persistence utilities remain legacy test fixtures and are not packaged or used as an authoritative report writer.

Enable the plugin in a local Mac owner project/chat. Configure Node and install Google Chrome. The full program leaves opening untouched for 15 seconds, plays for 30 seconds, exercises up to four supported named starts for 15 seconds each, then long-plays for 90 seconds. It uses real keyboard holds and touchscreen taps, seed 7, authored touch keys, game-reported cooperative seed/start readback, fresh context, 844×390 and 4× CPU slowdown. Partial profiles remain labeled.

The panel shows native game-only PNGs, source revision, actions and metric limits. JS heap/workload come from CDP; rAF/WASM/audio/canvas estimates are partial. GPU/process memory and physical-phone heat/battery/safety are unavailable. Growth requires at least 60 seconds of measured long play and never diagnoses leaks.

Native private retention is 64 receipts, eight PNGs per receipt (2 MiB each), and four playable frozen sources within 512 MiB. Expiry fails without reading mutable source. Kernel locks enforce one check per canonical workspace and two per same-user machine across daemons; the helper inherits custody until Chrome shutdown. Failed/stopped checks preserve previous completed reports.

The per-project post-build checkbox is explicit opt-in. No inference or paid fixes run automatically. Ask agent to fix uses the normal confirmed chat delegation. Exact-source build provenance is available only for the optional private checkout path; ordinary folder captures do not claim a commit.

Portable panel/legacy utility tests: `pnpm --filter @cadre/phone-check-plugin test`. Native program tests: `node --test crates/cadred/src/web_preview/hidden_playtest/program.test.mjs` from the core repository. Native Store and quota tests run in `cadred`'s `web_preview` tests. Legacy `test:chrome` is not evidence of the new native custody path.
