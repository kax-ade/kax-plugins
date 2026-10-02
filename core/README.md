# Core (`cadre.core`)

The harness's own surfaces — a session's **subagents** and its **plan** — in one section of the
Summary card.

It is a **display plugin**. It renders what the harness is doing; it does not run the harness. No
agent is spawned, no loop is started and no goal is bound, because the whole `plugin.data.*` family
is read-only and a control that changed something would need a host method that does not exist. The
only interactive element the frame draws is a fold, and that fold lives inside the frame's own
document.

## What it reads

Two calls over the bridge, each with the session the host bound the frame to:

| method | what it answers |
|---|---|
| `plugin.data.sessions.subagents` | the session's subagents, with the live fold joined in by the host |
| `plugin.data.sessions.events` | the session's transcript, paged, for its newest `plan` |

The manifest declares `panel` and `data:sessions`. Nothing declares `data:git`, `data:files` or
`network`: this section reads no repository, opens no file and makes no request.

## The three surfaces, and the one this build cannot show

The plugin was built to display what the harness runs: **subagents**, **goals/plan** and **loop
status**. Two of the three are reachable. The third is not, and the difference is worth stating
precisely, because "dynamic loops are refused in the alpha" is a *smaller* limitation than the one
that actually holds:

- A `loop` event is **CADRE-authored**. The daemon mints it (`state.publish_loop`) and puts it on
  the session's in-memory numbered stream. Nothing writes it to the vendor's transcript file.
- `plugin.data.sessions.events` forwards to `session.history`, which reads **the vendor's
  transcript file**. It never reads the daemon's ring.
- There is **no `plugin.data.*` member** that reads automation, and no method in the family writes
  anything at all.

So a loop is unreachable for *every* session, not only for the self-paced mode `#752` hides. A
section drawn for it would be empty on every session, which is a capability this build does not
have being implied by chrome that says it does. **The section is therefore absent, and the reason is
recorded in the code** (`LOOP_IS_UNREACHABLE` in `model.ts`), asserted by a test, and stated here
rather than left as a silently missing feature.

### The plan is Claude-only today

A `plan` reaches the frame as a transcript event, because there is no plan member on
`plugin.data.*`. That has a consequence the section does not hide: the plan is a projection of a
vendored record, and only Claude writes one (`TodoWrite`, promoted by the normalizer). A Codex
rollout produces no `plan` events at all, and a live SDK-path plan that the vendor never wrote to
disk is invisible here. The section draws "This session has no plan." in those cases, which is true
of what this panel can see and not a claim about what the agent holds.

## What each surface draws, and where the shape comes from

Both surfaces match the **built-in** Summary card's sections, deliberately: the two are read side by
side by anyone comparing the plugin against what they are used to, and a different fold point or a
different grouping would read as one of them being wrong.

**Subagents** — the three states the card has, step for step:

| state | running drawn | completed drawn | control |
|---|---|---|---|
| `default`, ≤5 running | all | first 5 | *N more completed agents* if any are hidden |
| `default`, >5 running | first 5 | **none** | *N more running agents* |
| `allRunning` | all | first 5 | *N more completed agents* |
| `all` | all | all | none |

Each row carries a status dot, the agent's name (its one-line description where the vendor gave
one), what it is doing now, and its elapsed time and token count when the host knows them. A row is
**not** clickable: the built-in row opens the child's pane through a host action that has no bridge
method behind it yet, and a row that looks clickable and does nothing is worse than a plain one.

**Plan** — the card's checklist shape: the first `in_progress` entry is highlighted and marked
`aria-current`, completed entries are struck through, and the title row carries the `done/total`
count. A plan with no entries draws nothing, because `entries: []` is the protocol's "the plan is
now empty" rather than an absence to explain.

## Two reads, and the one thing the panel refuses

`plugin.data.*` members **reject** on failure and resolve the value **bare** — there is no
`{ ok, value }` envelope. The first consumer of this API tests `envelope?.ok === true` and therefore
reads every *successful* call as a failure, drawing its error copy over a read that worked. This
panel takes the rejection as the failure signal and a resolved value as the answer, and it keeps the
distinction all the way to the DOM:

| what happened | what the section says |
|---|---|
| the session has no subagents | *This session has no subagents.* |
| the read was refused | *The subagents of this session could not be read.* |
| the host sent a shape this frame cannot read | *The host answered with a shape this section cannot read.* |
| the history was not read to the start | *…so an older plan may exist.* |

Collapsing the first two into one empty list would state a fact nobody asserted, which is the whole
reason the panel reads its own failures rather than inferring them.

## Localisation, and why the frame carries its own strings

A frame is an opaque origin that can fetch nothing, so the host pushes a **locale tag** — on `init`
and again on `cadre-plugin-bridge.locale.changed` — and never strings. This frame therefore bundles
its own catalogs (en, zh-CN) and re-renders when the tag moves, which is what lets a language change
take effect without reopening the pane. Its colours come the same way: `followHostTheme` writes the
host's own token values onto the frame's document, so the section follows a theme instead of
carrying a palette that was current when it opened.

**The section's own title is the one string this plugin cannot translate.** The host draws the
title row from the manifest's `title`, which is a plain literal, so it reads "Core" in every locale.
That is why this is **one section** rather than three: three English headings — "Subagents", "Goals",
"Loop" — inside a Chinese card would be three foreign strings in host chrome, where the frame's own
headings can at least follow the reader's language.

## Building

The frame's source document lives in gear-cadre, not here — `packages/client/core.html`, which loads
`src/plugins/coreFrame.ts`, registered in `packages/client/plugin-frames.json`. That is gear-cadre's
build owning the package format, as it does for every plugin in this repository. So a change to
*which document is built* is a gear-cadre change; a change to *what the panel does* is a change here.

```sh
pnpm --filter @cadre/core-plugin test             # model + jsdom view tests
node packages/client/scripts/build-plugin-packages.mjs
cadre plugin pack ./plugins/core/dist             # the daemon's own manifest validation
```
