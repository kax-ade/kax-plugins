# Phone Check

Phone Check measures a frozen public HTML export in a separate headless instance of installed
Google Chrome. It uses a fixed 844 × 390 viewport, 4× Chromium CPU slowdown, and the same bounded
input sequence each run. It never runs a build or edits the export. Choose an output directory such
as `dist`, never a source tree or private directory. Links, hidden paths, common secret names,
unsupported file types and oversized exports are refused.

Enable **Phone Check** in the Plugin Store and open it from a project or chat. Enter the public build
folder and HTML entry, choose 15 seconds, 60 seconds or 3 minutes, then **Run check**. The check runs
on the connected machine; that machine must have Google Chrome and a configured Node runtime.
The person’s Chrome profile is never opened. Every request is fulfilled from the frozen in-memory
export under a synthetic origin; no HTTP server, LAN address, QR code or external game request is
exposed. Builds requiring workers, child frames, external assets or network APIs are not supported.

The report includes the captured SHA-256 revision, Chrome version and configuration, callback
cadence and longest callback gap, main-thread busy share, JS heap peak, bounded console/page errors
and graphics-context losses. A missing reading is **unmeasured**. Good/fair/poor bands are provisional
desktop heuristics documented in the report, not a phone pass/fail criterion.

This is **desktop simulation**, never real-phone evidence. Callback cadence is not GPU presentation
rate. Main-thread work is not temperature or battery use. JS heap excludes GPU/browser/native/WASM
memory, so there is no phone memory or crash-safety verdict. The fixed inputs may miss demanding
scenes and do not seed the game itself. Engine-specific named starts, game-state determinism, physical
phone measurements, long-play memory-leak diagnosis and automatic post-build checks are not included.

Reports are kept at `.cadre/phone-check/last.json` in the authorized workspace, with a local
`.gitignore`. Cancellation/failure preserves the previous successful report. Closing the editor
can leave the bounded check running; reopen it to inspect or stop the run. Service interruption is
reported as interrupted, never as successful completion. One check per workspace and two per service
process may run at once; separate daemon processes do not share that in-memory admission counter.

**Ask agent to fix** is available in a chat. The host re-reads the saved report by ID and presents its
normal delegation confirmation before sending the generated request into that same chat. It does
not choose a provider, launch a worker or change the game automatically. At project scope, use
**Copy fix request** and paste it into a chat you choose. Review proposed changes and rerun the same
configuration, then test on real phones before making phone-performance claims.

Agent tools use the same service: start with `phone_check`, poll `phone_check_status`, stop with
`cancel_phone_check`. Chrome is not bundled or downloaded by this plugin.

## Verification

`pnpm --filter @cadre/phone-check-plugin test` runs portable service, persistence, snapshot,
report and DOM tests. `pnpm --filter @cadre/phone-check-plugin test:chrome` runs four real-browser
measurement tests and requires installed Google Chrome, failing loudly when absent. Plugin CI
explicitly installs Playwright Chromium and sets `CADRE_PHONE_CHECK_TEST_CHANNEL=chromium`
for those tests; only the test driver substitutes the browser channel, while asserting that
production requested Chrome. CI hosts still need Chromium's system libraries installed.
