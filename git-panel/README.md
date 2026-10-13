# Git (`cadre.git-panel`)

A session's git context, as a section of its **Summary** panel: the branch it is on, how far it is
ahead of or behind its upstream, how much is uncommitted, and the pull requests it has.

It is the first consumer of the plugin panel and data API (`panelSection` and `plugin.data.*`), and
is built as a plugin rather than as a host feature on purpose: an extension API with no real
consumer is how you get extension points nobody can use.

## What it reads, and nothing else

Three calls over the bridge, each with the session the host bound the frame to:

| method | what it answers | where it comes from |
|---|---|---|
| `plugin.data.vcs.summary` | branch, ahead/behind, changes | the machine's checkout |
| `plugin.data.vcs.remote` | `gh`'s open pull requests for the branch | the `gh` CLI, on the machine |
| `plugin.data.sessions.events` | the session's own `pr` records | the session's transcript |

Each call resolves to the **reader's value, bare** — there is no `{ok, value}` envelope, and a
refusal arrives as a rejected promise rather than as a status field. That is the contract
gear-cadre's `workbench/pluginDataSeam.test.ts` pins across a real `MessageChannel`; a frame that
unwraps an envelope reads nothing at all, which is what `#1116` was.

`vcs.summary` answers with the daemon's `VcsSummaryResult`, so the repository is **nested under
`repo`** (`answer.repo.branch`, `answer.repo.changes`, `answer.repo.commits`). `notRepo` and `error`
sit beside `repo` on the answer itself, and they are different facts: the first is the session not
being in a repository, the second is `git` running and failing.

The manifest declares `panel`, `data:git` and `data:sessions`. The frame never sees a path, never
runs a command and never writes; a method outside the declaration is refused by the host.

## Two sources of pull requests, marked rather than merged

The same pull request can be reported twice, and the two reports are **different facts**:

- **`gh`** says what is *open now* on the session's branch. It needs `gh` installed *and*
  authenticated, and says `unavailable` when it cannot answer.
- **the transcript** says what *this session opened*, with no network and no credential — and it
  stays true after the PR is closed, which is exactly when `gh`'s list stops mentioning it.

So each PR is one row, and the row says which source asserted it:

| row | what it means |
|---|---|
| Opened by this session, open now | both sources agree |
| Open on this branch | `gh` reports it; this session did not open it |
| Opened by this session | the transcript recorded it; `gh` did not list it |

A session-only row is **not** called "closed". When `gh` could not be asked, the panel says so,
because "closed" and "nobody checked" look identical from here and guessing would be wrong half the
time.

### How a PR is recognised as the same one

The two sources describe a PR differently — `gh` sends `{number, title, url}` with no repository, a
transcript record sends `{number, repository, url}` with no title — so neither field alone is an
identity. Two reports are one PR when they share a number, **unless both can be shown to name a
repository and those differ**: `o/a#7` and `o/b#7` are two PRs. The repository is recovered from a
GitHub URL when a report does not carry it, so a `gh` row reads `o/r#7` rather than `#7` — the same
string the built-in panel draws.

## Native panels and links

The plugin publishes a typed document with `CadreBridge.renderPanel`. CADRE renders its
groups, sections, rows, icons, disclosures, and overflow using the task panel's own components.
The sandboxed frame supplies data and handles refresh/review action IDs; it is hidden once the
host accepts a native document. The legacy DOM view remains a fallback for older hosts.

PR and issue rows declare an `action: { url }`. The host opens a validated HTTP(S) URL only
on the reader's click. Commits and changed files declare action IDs, which the controller
forwards to `cadre-plugin-bridge.open` to open the session's existing Review tab. No sandbox
permission is widened. See the host's `docs/plugin-panel-api.md` for the public API.

The URL is checked before it is made clickable: a session's own record is validated by the protocol,
but `gh`'s `url` is a plain string from a remote configured by whoever cloned the repository, so the
scheme is checked here, and a `javascript:` or `file:` URL is not shown at all.

## The commits by this chat, and the branch's history behind them

The section leads with **the commits this chat made** — the daemon reads them off the session's own
transcript, so a commit made by hand or by an IDE is not claimed — under the heading "Commits by this
chat". The branch's own history follows, folded behind a disclosure.

Three states, and each says what it is:

| `sessionCommits` | heading | what an empty list says |
|---|---|---|
| present, `sessionCommitsComplete: true` | Commits by this chat | "This chat has not committed on this branch" |
| present, flag false or absent | Commits by this chat | "No commits by this chat were found" |
| absent (an older daemon, no transcript) | Commits | the branch's history, and nothing about this chat |

### What "no pull requests" is allowed to claim

`gh` is best-effort and may reply `unavailable` (absent, or unauthenticated) or `error`, with no `prs`
field at all. A **resolved** `plugin.data.vcs.remote` call only means the daemon replied — it replies
just as readily when it is telling you `gh` could not be reached — so an empty list is a fact only
when `prs` was actually an array. Otherwise the panel hedges rather than drawing a confirmed absence.

The same applies to the session's own history. A `session.history` page carrying `error` is a failed
read, not an empty one, and a page carrying `skipped` has had events dropped by the bridge's byte
clamp that nothing will ever deliver — so neither is treated as the end of the history, and the panel
says the history was not read to the start instead of implying there is nothing more.

A **partial search says so even when it found commits** — a short list is as much a hedge as an empty
one — and the sentence names no cause, because the transcript window, the branch walk and the reply
cap are three different bounds and the panel cannot tell which one it hit. "Has not committed" is a
claim the search has to have **earned**; without `sessionCommitsComplete` the panel will not make it.

## History is walked, not sampled

The session's `pr` records come from its transcript, read page by page through the daemon's opaque
cursor — up to five pages, each byte-bounded for the bridge. A PR older than that is not shown, and
the panel says the history was not read to the start rather than claiming there are no more.

Claude PR-link records and successful `gh pr create` command results provide the session's
PRs. Codex's native command-completion items contain each actual command and its own output,
including executions inside `functions.exec`. Ordinary command calls and results are paired
across page boundaries. Failed commands, `gh pr view`, and URLs mentioned in chat do not
attribute a PR to the session. Commands that mix creation with later output-producing commands
are left unattributed because their combined output cannot identify which command printed a URL.

The native Git group uses one collapsible header and flat labels for commits, changes, and pull requests,
with the branch summary directly below the header. There are no inset or tabbed subsections.

## The host's theme

The frame is an opaque origin: it cannot read the host document's CSS, so the palette arrives over
the bridge, as the tokens the `init` carries and as a `cadre-plugin-bridge.tokens` push on every
change. `browser.ts` calls the runtime's `followHostTheme(bridge)` once `connect` resolves, which
applies them to the frame's root and keeps them current — and every colour rule in `browser.css` is
a token reference with a light fallback, so a frame that never called it would draw the *fallbacks*
while the app was in dark mode. That is what this section does now, and it is why the dark scenario
is a case rather than a duplicate of the light one.

The **locale** is the same contract and is *not* adopted: every string in this panel is still
hardcoded English, where the built-in is translated in en and zh-CN. That is a known gap, recorded
on `#1103`'s migration checklist rather than implied away.

## Building

The frame's source document lives in gear-cadre, not here — `packages/client/git-panel.html`, which
loads `src/plugins/gitPanelFrame.ts`, registered in `packages/client/plugin-frames.json`. That is
gear-cadre's build owning the package format, as it does for every plugin in this repository. So a
change to *which document is built* is a gear-cadre change; a change to *what the panel does* is a
change here.

```sh
pnpm --filter @cadre/git-panel-plugin test     # model + jsdom view tests
node packages/client/scripts/build-plugin-packages.mjs
cadre plugin pack ./plugins/git-panel/dist     # the daemon's own manifest validation
```
