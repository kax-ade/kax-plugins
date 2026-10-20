# Unreal Farm

Cook, package and build an Unreal Engine project **on another machine** of the same CADRE account,
and read that machine's run back from the session that asked for it.

## What it is for

`Unreal Build` runs a cook on the machine the session runs on. A cook is exactly the work that does
not want to run on a laptop: it takes an hour, saturates every core, and writes tens of gigabytes
into `Saved/`. The farm is how a session on one machine drives the build box on another without
spawning an agent there — the tools name a `machineId`, and the call is forwarded over the same
relay the desktop already uses.

The answering side is the **Unreal Build** service on that machine. Nothing here parses a log or
keeps a run: the farm forwards to `cadre.unreal-build`'s `build.start`, `cook.start`,
`package.start`, `run.list`, `run.status`, `run.errors`, `run.log` and `run.cancel`, and returns its
answer. So the build box must have *Unreal Build* installed and enabled — a farm tool answers
`PEER_REFUSED` with that machine's own sentence when it does not.

## Tools

Every tool except `list_machines` takes a `machineId` from `list_machines`.

| tool | what it does on the named machine |
| --- | --- |
| `list_machines` | the machines this account's relay knows, with `online` |
| `build` | `UnrealBuildTool` — a target, a configuration |
| `cook` | `RunUAT BuildCookRun -cook` |
| `package` | build, cook, stage, pak, archive |
| `list_runs` | the runs it remembers for a project |
| `build_status` | one run's state, exit code, phase, error counts |
| `build_errors` | the diagnostics, with file/line/column where they have them |
| `build_log` | a page of the log, with a cursor for the next one |
| `cancel_build` | stop a running build, cook or package |

A started run is polled, never waited on: `build`/`cook`/`package` return the run at once, and
`build_status` + `build_errors` are the same poll loop the local Unreal Build tools use.

## Owner only, and why

The call is made as **this machine's account**, not as the person in the session. The relay stamps
the calling principal; the build box resolves *that user's* role on itself. Since the account is
normally the machine owner, every farm tool — reads included — requires the caller to be owner on
this machine's workspace. Otherwise a collaborator here could stop, repackage or read the owner's
build box through a plugin that looked harmless.

Reads are gated for the same reason: the run ledger on the build box is the owner's.

## Which directory the project is found in

`projectId` is resolved by the **build box**, inside a directory that exists there. By default the
farm sends this session's own workspace path, which is right when both machines hold the same
checkout at the same path (a shared drive, or the same drive letter). Otherwise pass
`remoteWorkspace`:

```jsonc
{ "machineId": "m-2", "projectId": "Game", "cook.start": true, "remoteWorkspace": "D:/build/Game" }
```

A path the build box cannot authorize for this account is refused there with `no-workspace` rather
than guessed at.

## Not a session on the other machine

`cadre spawn --machine <box>` starts an agent there, and that agent's own Unreal Build tools work.
The farm exists for the other case: a session that stays where it is, with tools that reach a
machine for one operation and bring the result back. No agent, no session, no shell on the build
box.

## Requirements

- Both machines on the same relay, signed in as the same account.
- The build box's daemon running, with *Unreal Build* installed and enabled there.
- This account able to read the build box (owning it, or holding a share on it).
- This plugin turned on in the Store. It is off by default like every bundled plugin.
