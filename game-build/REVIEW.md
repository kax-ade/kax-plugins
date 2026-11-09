# G16 review and validation

## External-report board pass (imported prerequisite)

The implementer reviewed parser/projections, scoped observation and draft/import boundaries, then
sent the completed plugin and host artifacts inline to an independent fresh Codex CLI session.
Claude CLI was attempted first and returned HTTP503, no available accounts. The fallback session
ran no tools or tests, so its review is limited to supplied text.

All three findings were triaged against source:

- Plugin gitlink still named the G15 base: expected before committing this paired change; resolved
  by committing the plugin and pinning that exact commit in the host PR. A clean checkout must
  resolve `@cadre/game-build-plugin/board`.
- Report could be replaced during async project registration: confirmed. Host draft setup now
  invokes a freshness callback immediately before its draft write, and rechecks authority/occupied
  draft after it. Regression changes/deletes the report during setup and proves no draft commits.
- Weakest-first could pick action8 over frame6 when both meet floor6: confirmed. Separate minimum
  score now drives follow-up; below-floor misses still determine reported target attainment.

Self-review also fixed cross-category duplicate score ids, backward reading order and an older
selected project chat disappearing from the bounded picker. Invalid/historical scores have an
explicit exclusion warning, and media decode failures report unavailable evidence.

Plugin tests:20 passing. Host focused tests:18 passing. Four Chromium cases pass, including actual
selector events, explicit report import, PNG decode, real generated WebM playback, rubric/provenance,
read-only commits, and confirmed unsent draft. Screenshots inspected. The media is synthetic test
content and proves rendering only. Parser/selection/follow-up/freshness guard mutations each made
their regression fail; originals restored and tests rerun green.

That prerequisite did not implement coordinated execution or a native execution reader. Its
external scores and media remain unverified. The follow-up below adds observed native facts.


## Native execution reader follow-up

This stacked follow-up joins the separately implemented G14 execution runtime to Builds. The
implementer reviewed the combined source and supplied the finished changes inline to independent
fresh Codex sessions after Claude was unavailable. Confirmed findings were fixed: preserve the last
completed integration checkpoint during a newer unfinished turn; reject stale/contradictory check
references; require the exact retained version set; and recompute frozen check definition digests
from the accepted request before the host publishes a report.

Two findings were rejected with evidence. The existing library transaction already checks the
whole serialized 4 MiB limit before persistence. The frozen fixture SHA256 was verified against
actual Rust serialization and browser WebCrypto; the review had confused it with SHA256("data").
The download-capability follow-up received another independent pass with no visible defect.

Seven frontend authority, refresh and evidence guards and three Rust custody/check/checkpoint
guards were disabled individually. Each regression failed; restored tests passed. Plugin tests are
29/29 and focused host tests 28/28. Full native workspace passes 5,350 tests with zero failures and
51 ignored, using a real freshly built Go relay. Workspace and Tauri formatting and all-feature
Clippy with warnings denied pass. Browser/full-client results are recorded with the core PR.

G16 remains partial: no trusted judge/capture reader, current preview identity, native worker
screen or phone verification is claimed. Observation grants no execution or spending authority.
See README and report-format.md.
