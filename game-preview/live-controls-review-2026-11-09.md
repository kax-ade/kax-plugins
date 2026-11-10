# Cooperative Live Controls Integration Review

Plugin PR #40 author 5bd5eafc was integrated onto plugin main e3f25eb6
in an isolated worktree. The author supplied version 0.1.1 metadata, retained
here. The implementer reviewed production sources before fresh inline Codex
runtime/view and correction reviews. Claude was unavailable; the repository's
fresh-session fallback was used. Reviewers read pasted artifacts and ran no
tools or tests.

All four plugin findings were confirmed and corrected:

- Hiding the document could accept late Live descriptors while its Stop was
  pending or failed. Visibility now participates in operation eligibility and
  invalidates Live scope immediately, including visibility-only transitions.
- Reload accepted a Stop reply that still reported running. Only confirmed
  stopped status permits another capture; a still-running result retains the
  old run and reports failure.
- A throwing synchronous simulation step published a moment from an
  uncompleted tick. Moments are staged and committed only after the callback
  completes and the simulation clock advances.
- Non-enumerable array indices bypassed the plain-data restriction. Indexed
  descriptors must now be enumerable data properties.

Five added behavioral regressions failed against the reviewed implementation
before fixes. The restored plugin runtime/view suite passed all 50 tests,
with no skips; strict view TypeScript and four-file ESLint passed. The fresh
correction review found no further concrete defect. No plugin finding was
rejected or silently dropped.

The paired parent correction also retains request custody after IPC waiter
cancellation, cleans up abandoned native attachments, isolates command identity
from game mutation, and measures descriptor/response bounds in UTF-8 bytes.
Post-apply response growth reports unknown completion; it cannot roll back an
effect and does not trigger an automatic retry.
Three native fixed-script regressions failed before correction; all eight
controls-script tests passed restored. One real async permit-cancellation
regression and two attachment regressions failed before their corrections;
the restored Windows binary suite passed 159 cases. These directly check the
scripts/helpers, not the macOS Tauri callsites. The report review's request
for clearer coverage was accepted; its implication that these corrections
had no regression evidence was rejected against those red/green logs.

This is an opt-in cooperative runtime and explicit UI, not a trusted engine
controller. Game-reported state and receipts remain untrusted. Pause does not
stop arbitrary game work; seeded starts also depend on inputs, values, saves,
callbacks and steps. Values are temporary; scoped clear affects only the
runtime's in-memory map. No paid provider request, publication, credential
change or actual gameplay was used for this review.

Historical author macOS WebKit measurements remain in the parent artifacts.
No new macOS runtime was executed on this Windows host. The current macOS
cross-check stopped before product compilation because cc-rs could not find
the required `cc` toolchain. Windows unit tests and browser doubles do not
establish that the changed macOS Tauri callsites compile or execute.

Packaged parent-frame verification and release-version checks remain pending
at this revision. Their results will be recorded in the paired parent report.
