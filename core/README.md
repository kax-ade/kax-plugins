# Core (`cadre.core`)

The harness's own surfaces — a session's **subagents** and its **plan** — in one section of the
Summary card.

It is a **display plugin**. It renders what the harness is doing; it does not run the harness. No
agent is spawned, no loop is started and no goal is bound, because the whole `plugin.data.*` family
is read-only and a control that changed something would need a host method that does not exist. The
only interactive element the frame draws is a fold, and that fold lives inside the frame's own
document.

## Drawn by the host

The section publishes a **native panel document** (`native.ts`, `bridge.renderPanel`), the way
`cadre.git-panel` does, and the host draws it with the built-in Subagents and Goals sections' own
components: the same type, marks, spacing and folds. Titles and counts are the host's own
`summary.subagents.*` and `summary.plan.*` strings, so the plugin and the built-ins say the same
words in every language; the sentences only this plugin needs are `summary.core.*`.

The frame's own drawing (`view.ts`) is kept **only as the fallback** for an app that refuses the
document, one older than the fields it uses (row `emphasis`, section `badge`, the status icons). A
refusal withdraws what was published and draws in the frame from then on.

## What it reads

Up to three calls over the bridge, each with the session the host bound the frame to:

| method | what it answers |
|---|---|
| `plugin.data.sessions.subagents` | the session's subagents, with the live fold joined in by the host |
| `plugin.data.sessions.plan` | the newest plan the host holds, and how much of the history that is (`complete`, `reading`, `partial`, `unread`) |
| `plugin.data.sessions.events` | the session's transcript, paged, for its newest `plan` — only when the host's answer does not settle it |

The host reads every open chat's history in the background (within a memory budget), so
`sessions.plan` is normally the whole answer: the same plan the built-in Goals list draws. While the
host is still reading, the section says *"Reading this session's history for its plan…"* and asks
again every 1.5 s. It walks the transcript itself only when the host is not reading that session
(`unread`) or predates the member.

The manifest declares `panel` and `data:sessions`. Nothing declares `data:git`, `data:files` or
`network`: this section reads no repository, opens no file and makes no request.

## The three surfaces, and what each one actually gives you

The plugin was built to display what the harness runs: **subagents**, **goals/plan** and **loop
status**. What a reader should expect to see, surface by surface, after the data-API audit that
answered these questions against the source (#1160):

| surface | what you see | why |
|---|---|---|
| **Subagents** | complete, **as of when the section opened** | `plugin.data.sessions.subagents` joins the child's roster row to the live `subagent` fold, so status, activity, tool count, tokens and duration are current at the moment of the read rather than a stale snapshot. |
| **Plan** | drawn when there is one, **and it may be stale** | reachable as a `plan` event through `sessions.events` — but see below. |
| **Loop** | **nothing. Ever.** | there is no read for it in any build. |

### The plan can be a superseded one, and the section says so

A plan is a **replacement** event: every earlier `plan` is superseded by the next one, so "the newest
plan I can see" is the state — but *seeing* the newest is exactly what the API cannot promise.

`plugin.data.sessions.events` answers with a page of the transcript, and the host fits that page
inside the frame's envelope by walking it from the **oldest** end and keeping what fits. An
over-budget page therefore keeps *older* events and drops *newer* ones, and reports only a **count**
of what it dropped — never which ones. A superseded plan in that page reads exactly like the current
one. Paging does not recover it: the cursor names the window's oldest line, so the next page is older
still. Filed as **#1162**, with the case driven at the boundary in the host's own seam test.

The section's answer is to **draw the plan and label the doubt**, because an older plan is closer to
the truth than no plan:

- page read whole → the checklist, no caveat;
- page clamped (the host reports `skipped`) → the checklist **plus** *"This plan may have been
  superseded: the host dropped events from the page it was read from."*;
- the host still reading → *"Reading this session's history for its plan…"*, then the answer;
- the host's memory budget stopped short of the start (`partial`), or this panel's own five-page walk
  ran out, with no plan found → *"…so an older plan may exist"*, and it does **not** also claim there
  is no plan. Those are two different statements and the earlier version made both at once.

### Loop: absent, and the reason is worth stating precisely

A loop is **not** shown, in this build or any other, and "dynamic loops are refused in the alpha" is
a *smaller* limitation than the one that actually holds:

- A `loop` event is **CADRE-authored**. The daemon mints it (`state.publish_loop`) and puts it on the
  session's in-memory numbered stream. Nothing writes it to the vendor's transcript file.
- `plugin.data.sessions.events` forwards to `session.history`, which reads **the vendor's transcript
  file**. It never reads the daemon's ring.
- There is **no `plugin.data.*` member** that reads automation, and no method in the family writes
  anything at all. Filed as **#1161**.

A **goal** is the same shape of gap one step further out: the `goal` event kind exists with a full
`GoalData` shape, and **nothing emits it** — the engine models loops only.

So the section draws no loop heading, because a heading over nothing would imply a capability this
build does not have. The reason is recorded in the code (`LOOP_IS_UNREACHABLE` in `model.ts`),
asserted by a test, and stated here rather than left as a silently missing feature.

### It is a snapshot, not a live view

**The section reads once, when the host mounts it, and does not update itself.** That is a limit of
the API rather than a choice: `plugin.data.*` is request/response — the design says so in as many
words ("P2 is request/response only, which is also why live updates are the client's own
`window`-style notification rather than a push") — and there is no subscription, no change event and
no host affordance for a frame to ask to be refreshed. So a running agent's elapsed time freezes at
the moment the read landed, and an agent that finishes after the frame opened still reads as running
until the host rebuilds the frame (a collapse and re-expand, or reopening the card).

The data *is* current per read: the host joins the live fold, so a read taken now is right now. The
gap is between reads. Drawn natively, the section's title row carries the host's **Refresh**
control, which re-reads both surfaces; in the frame fallback there is none.

### The plan is Claude-only today

A `plan` reaches the frame as a transcript event, because there is no plan member on
`plugin.data.*`. That has a consequence the section does not hide: the plan is a projection of a
vendored record, and only Claude writes one (`TodoWrite`, promoted by the normalizer). A Codex
rollout produces no `plan` events at all, and a live SDK-path plan that the vendor never wrote to
disk is invisible here.

What the section says in those cases is deliberately narrow: **"This session has no plan."** only
when the walk reached the start of the conversation and found none — which is true of what this
panel can see, and not a claim about what the agent holds. A Codex session, which has no transcript
plan at all, is the ordinary case that sentence is for.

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
one), what it is doing now, and its elapsed time and token count when the host knows them.

**A row is not clickable, and there are no stop or background controls** — deliberately. The host
forwards `canStop` and `canBackground` (#1160), so a display *could* decide what to offer; what it
cannot do is honour the click, because every member of `plugin.data.*` is a **read**. A row that
looks clickable and does nothing is worse than a plain one, so this section draws none. The built-in
row opens the child's pane through a host action with no bridge method behind it yet, which is the
same gap from the other side.

**Plan** — the card's checklist shape: the first `in_progress` entry is highlighted and marked
`aria-current`, completed entries are struck through, and the title row carries the `done/total`
count. A plan with no entries draws **nothing at all** — no heading, no line — because `entries: []`
is the protocol's "the plan is now empty", a state the agent reported rather than an absence to
explain, and the built-in section draws nothing for it either.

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

Drawn natively, the section names host translation keys and the host translates them, so a language
change needs nothing from the frame. What follows is the **fallback's** localisation.

A frame is an opaque origin that can fetch nothing, so the host pushes a **locale tag** — on `init`
and again on `cadre-plugin-bridge.locale.changed` — and never strings. This frame therefore bundles
its own catalogs (en, zh-CN) and re-renders when the tag moves, which is what lets a language change
take effect without reopening the pane. Its colours come the same way: `followHostTheme` writes the
host's own token values onto the frame's document, so the section follows a theme instead of
carrying a palette that was current when it opened.

**In the fallback, the section's own title is the one string this plugin cannot translate.** The
host draws that title row from the manifest's `title`, a plain literal, so it reads "Core" in every
locale. Drawn natively, the group's title is the host key `summary.core.groupTitle` instead.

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
