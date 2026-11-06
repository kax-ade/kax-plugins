# G16 review and validation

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

G16 is partial: no coordinated execution, trusted judge/capture reader, live preview identity,
native worker screen or phone verification is claimed. See README and report-format.md.
