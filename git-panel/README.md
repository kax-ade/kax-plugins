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

## Links, and an API gap

A PR's URL is **shown as text, not as a link.** The frame's sandbox is `allow-scripts` with no
`allow-popups`, so an `<a target="_blank">` cannot open anything, and the bridge offers no host
method to open an external URL on a frame's behalf. A link that does nothing when clicked is worse
than one that is not offered, so the URL is drawn in full and can be copied.

This is the clearest thing this plugin found missing from the API: any section that shows a pull
request, an issue or a build wants "open this in the browser", and today none can. The fix belongs in
the host — a gestured `open external URL` method, shown in host UI with the destination — not in a
wider sandbox.

The URL is still checked before it is drawn: a session's own record is validated by the protocol,
but `gh`'s `url` is a plain string from a remote configured by whoever cloned the repository, so the
scheme is checked here, and a `javascript:` or `file:` URL is not shown at all.

## History is walked, not sampled

The session's `pr` records come from its transcript, read page by page through the daemon's opaque
cursor — up to five pages, each byte-bounded for the bridge. A PR older than that is not shown, and
the panel says the history was not read to the start rather than claiming there are no more.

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
