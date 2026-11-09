# External Builds report, version 1

This optional import is reporting only. It is not native run data or proof of capture/judge custody.
Use `snapshotId` from the Builds prepared-work selection. Import replaces that snapshot's report
atomically at the current library revision. Export backup includes it; backup import remaps snapshot
ids. No URL or local media path is fetched. Imported text never becomes trusted instructions.

`board.ts` exports the full `BoardReport` TypeScript contract and `parseBoardReport` validator.
Every field in that contract is required except score `mediaIds` (defaults empty) and action `areas`.
Status is working/paused/stopped/failed/incomplete/completed. Unknown object fields are discarded.
No supplied trusted/current/live field is accepted.

A report names `version: 1`, `snapshotId`, `title`, `summary`, `status`, current `reading` and arrays
`rounds`, `media`, `steps`, `optimizations`. Round ids and judge call ids are unique; score ids are
unique across a round's key-frame/action/play groups. Rounds carry increasing times/nondecreasing
reading revisions, full lowercase Git heads (40 or 64 hex), explicit `loaded`, score bar (0–10),
`judge` and `frames`, `actions`, `play` arrays. Dates include time zones.

Judge provenance requires `callId`, requested/served provider and model, explicit `fallback` boolean,
`parse` valid/invalid and full lowercase `promptSha256`/`responseSha256`. A changed provider/model
requires fallback true. These are unverified assertions, including the hashes.

Each score has `id`, `label`, `score` (0–10 or null), `note` and optional evidence ids. Action `areas`
contains action/flow/feet/facing/timing, each 0–2, whose sum equals score. Play adds `goal`, numeric
`value` or null, and `side` computer/phone/unknown; an unmeasured value cannot carry a score.

Only the latest loaded valid-parse round at the current reading feeds the current score; an invalid
latest round cannot revive an earlier verdict. Frame and action means get equal weight (or the
available group alone); null items count zero within a group. Reaching the reported bar also
requires every frame/action item to meet bar minus two, clamped at zero. Play is a separate mean
with an explicit unmeasured count. This aggregation never upgrades an unverified report to trusted.

Media records name `id`, `label`, `kind` still/video, `mime`, canonical `base64`, byte `sha256`,
full `head`, `reading`, `at`. Supported MIME values: image/png, image/jpeg, image/webp, video/webm,
video/mp4. References must match the round's exact head and reading. Hashes and basic file headers
are validated before saving; decoding depends on the browser. Captures do not prove native custody,
same-scene comparison or phone performance. Referencing media from a score is optional.

Steps have `id`, `label`, `outcome` merged/not-merged/working/unknown, `note`, `roundIds`. Optimization
records have `label`, finite numeric `before`/`after`, `unit`, `environment`, `note`; include measurement
limitations. Their claims remain separate from observed sessions and repository commits.

Limits: 3 MiB per JSON report; 16 reports inside the library's existing 4 MiB total; 48 rounds,
24 each frame/action/play entries per round, 64 media, 48 steps, 24 optimizations. Per media base64
limits: 700,000 characters per still, 2,800,000 per video. Limit violations reject the entire import.
Use an exported backup as the authoritative way to retain saved reports and prepared prompts.
