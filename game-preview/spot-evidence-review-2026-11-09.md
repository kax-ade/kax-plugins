# Spot Evidence Integration Review

Plugin #41 author e1e21847 is integrated onto merged Live-controls main
e84bf758. Game Preview 0.1.2 and 3D Previewer 0.1.4 are retained.
Implementation and diff self-review preceded fresh inline Codex fallback
reviews because Claude was unavailable. Reviewers read pasted artifacts only.

Confirmed and corrected findings, including follow-up review:

- Access loss/disposal fences capture, history, shelf and outbox responses
  before pixels/object URLs or private DOM publication. Revocation clears
  retained rows/text and releases a hung old action's UI lock; an old completion
  cannot unlock the new context's operation.
- Evidence history refresh has its own in-flight guard and cannot block the
  next game-status poll. Recording reads are versioned against newer choices
  and a stopped run.
- Stop uncertainty remains bound to the captured still. Saved selection refuses
  while Stop is unresolved; discarding pixels retains Retry stop and disables
  still-only commands until the retry returns its retained host still.
- Successful discard clears local text/images even if host release fails.
  Replacing a saved capture clears its released editor before cancellation or
  failure. Closing does not invalidate visible shelf/outbox controls. History
  scrubbing renders the new frame before a previous release can fail.
- Close-save preserves frame-only kind, close intent belongs to one save call,
  and reopening saved evidence hides the previous history slider.

One finding was rejected against actual host source: omitted `mark` is not a
patch omission. evidenceMethods always calls controller.edit(text, mark), and
the controller replaces the mark, including undefined. A regression covers
clearing a saved mark. All other findings were confirmed and corrected. The
regression suites were observed red before corrections: six evidence cases,
then five, four and one in successive focused follow-ups (overlapping runs,
not additive). The report reviewer requested this explicit evidence rather
than a blanket per-finding claim. The final focused release review found
no further concrete defect in that supplied patch.

The final independent review found five concrete follow-up defects in the
published integration: sticky disabled flags, retained host handles lost during
revocation/reset, stale model evidence surviving a 3D selection change, an
unnecessarily global ten-minute bridge timeout, and an uncertain-stop flag that
was not cleared by a context reset. The implementation now recomputes every
action button from current state, releases retained IDs during reset and
disposal, resets model evidence before each new model stage, restores the
existing 25/90-second ordinary bridge timeouts, and clears uncertainty on an
explicit reset. The uncertain-stop-close concern was rejected because
unresolved Stop must remain blocking and its visible Retry stop panel remains
available. New regressions cover button recomputation and reset release.

Game Preview: 78 Node/JSDOM/runtime tests passed, with zero skipped. Strict
TypeScript of evidence/view passed. Parent packaged browser, wider suites,
plugin lint/version validation and delivery are pending at this checkpoint.
JSDOM and browser fixtures do not establish native gameplay or macOS pixels.
