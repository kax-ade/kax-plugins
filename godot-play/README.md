# Godot Play

Run a Godot game inside the Cadre desktop workbench. Choose a project and its main
scene or another `.tscn`, then use **运行**, **停止**, and **重启** while checking the
collapsible output log. Keyboard and mouse input are forwarded natively; Godot
owns audio playback. This plugin does not render or simulate the game in JavaScript.

This first version requires the **official Godot 4.7 editor for macOS**, a local Cadre desktop
connection on the same machine, and owner access to the authorized workspace.
Enable Godot Play in the local plugin store, select a project in the sidebar, and
choose **Open Godot Play** under **Plugins**. No chat is required; the existing
session plugin menu remains supported.
Set **Godot executable** in the plugin settings if discovery does not find it.
Browser and remote sessions display an explanation in the panel. There is no Web
export, streaming, or pause function in this version.

Project discovery reads `project.godot` within the daemon-authorized workspace and
does not create plugin metadata in a game project. Starting a game runs the real
project, including its scripts and normal Godot resource import. Godot's generated
cache and the game's normal save behavior still apply.

## Agent skill

The package ships one skill, `gameplay-brief` (listed to agents as
`cadre:godot-play-gameplay-brief`). Before building a new game, mechanic or other change to how a
game plays, it has the agent show a short design brief -- core loop, controls, win and lose, the
scope of the first build and an ASCII or mermaid sketch, or a tiny playable prototype -- and wait for
the person to confirm it. Saying "just build it" skips the brief.

## Runtime contract

`manifest.json` declares an editor and a service contribution. The daemon implements
the service in Rust; **Node.js is not required to run the plugin**. There is no Node
service, HTTP listener, or DSH adapter in this package. The browser uses the shared
`CadreBridge` and passes method parameters
directly to `bridge.call(method, params)`.

Service methods return `{ok:true,value}` or `{ok:false,error:{code,message}}`:

| Method | Parameters | Value |
| --- | --- | --- |
| `status` | `{}` | `{available,version?,executable?,error?}` |
| `project.list` | `{}` | `{projects:[{id,name,relativePath,mainScene?}]}` |
| `scene.list` | `{projectId}` | `{scenes:[{path,name,isMain}]}` |
| `values.read` | `{projectId}` | bounded read-only `data/values.json`/`public/data/values.json` groups, or an explicit problem |
| `run.start` | `{projectId,scenePath?}` | `{run}`; startup proceeds asynchronously |
| `run.stop` | `{runId}` | `{run}` |
| `run.poll` | `{runId,cursor}` | `{run,logs,cursor,truncated?}`; renews the run lease |

Project IDs are workspace-relative directories; `.` means the workspace root. An
omitted scene runs the project's configured main scene. A run has `id`, `projectId`,
`state` (`starting`, `running`, `stopped`, `exited`, or `failed`), and optional
`scenePath`, `error`, and `exitCode`. Each log has a monotonic per-run `cursor`,
`stream` (`stdout` or `stderr`), and `text`. Polls use a two-second interval to renew
a ten-second lease. The service retains at most 5,000 log records and returns at most
200 records or 32 KiB per poll. A truncated result tells the panel that earlier
output was discarded. The returned cursor is the end of that response, allowing
the next poll to fetch the remaining records.

`values.read` never executes a project script. It accepts only a regular file
under the selected project, caps the file at 256 KiB, returns at most 128 groups
and 512 entries per group, and emits primitive values plus bounded labels,
units, notes, ranges, and choices. The response includes a SHA-256 version for
compare-before-use UI and reports malformed or oversized files explicitly.

The trusted host supplies the workspace, live role, and unique bridge `instanceId`.
These fields are never accepted from browser method parameters. Running, stopping,
and polling a run require the write gate. A panel can control only its own run.

Two host-only methods return plain values:

- `host.capabilities` → `{native,canWrite,reason?}`.
- `host.viewport` accepts `{runId?,viewport:{x,y,width,height,visible}}` and returns
  `{accepted:true}`. Omitting `runId` clears the native surface. Coordinates are
  relative to the iframe in CSS pixels; the trusted host computes, clips, and
  translates the actual native bounds and checks which tab is visible. The frame
  never supplies a native window handle, PID, or absolute screen coordinates.

The frame updates its viewport hint after resizing, scrolling, log expansion, and
visibility changes. Switching to another plugin or file tab hides the game and
releases keyboard/mouse focus while the same game keeps running and renewing its
lease. Returning to its tab restores the same game. Closing the frame sends a best-effort stop and clears the
surface. Host teardown and the daemon lease handle an interrupted disconnect.

## Development

The source package is mirrored in the Cadre workspace at `plugins/godot-play`.
Cadre builds `browser.ts` into the sandboxed `godot-play.html` frame and registers
the Rust service and native host integration separately.

```sh
pnpm --filter @cadre/godot-play-plugin test
```

The DOM tests check actual controls and RPC calls, scene-selection races, a late
poll after stop, restart ordering, read-only/unsupported hosts, log cursors and
untrusted text, failed startup, native bounds hints, and disposal. Native keyboard,
mouse, audio, embedding, and process cleanup must additionally be verified with a
real game through the Cadre desktop integration.
