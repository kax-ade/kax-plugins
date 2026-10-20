# Unreal Live

Drive a **running** Unreal editor the way `cadre.godot-play` drives Godot -- list, spawn and change
actors, take viewport screenshots, play in editor and read what it logged, run console commands and
Python (gear-cadre-plugins#15, Tier 4). This is what turns the kit from tooling *around* Unreal into
an agent working *inside* the editor a person has open.

## Tools

| Tool | Access | What |
| --- | --- | --- |
| `list_editors` | read | This workspace's editors with remote execution on; other projects' are only counted |
| `launch_editor` | write | Start the editor with remote execution on for that session; reuses a running one |
| `editor_info` | read | Open level, actor count, selection, play state, log file |
| `list_actors` / `get_actor` | read | Actors with transforms; one actor's components and named properties |
| `spawn_actor` | write | A class, a Blueprint, or an asset the editor places (a static mesh) |
| `set_actor` | write | Transform, label, and properties -- on the actor or `Component.Property` |
| `delete_actors` | write | By label or name |
| `save_level` / `open_level` | write | The project's own levels (`/Game`, its plugins) |
| `screenshot` | write | The level viewport to `Saved/CadreLive/<name>.png`, optionally framing an actor |
| `start_play` / `stop_play` | write | Play in editor; stop returns the errors and warnings it logged |
| `editor_log` | read | The editor's log from a cursor, a page at a time |
| `console_command` | write | One console command, in the game during play |
| `run_python` | write | Anything else, with `unreal` -- with the user's full rights, not the workspace's |

## How

- **No editor plugin is built.** The issue asks for a thin editor-side plugin that executes Python
  and returns structured results; the engine already ships one -- PythonScriptPlugin's **Python
  Remote Execution** -- so the service speaks its protocol (`remote.mjs`, a port of the engine's own
  `remote_execution.py`) and nothing is compiled per engine version or installed into the project.
  Discovery is a UDP multicast ping on 239.0.0.1:6766 with TTL 0 (never off the host); for a
  command the editor connects back to a TCP socket this service opens, runs one command, answers one
  result.
- **Each call** writes a request file under the workspace's `.cadre/unreal/live/`, has the editor run
  `editor/cadre_live.py` on it (by `runpy`, a one-line command -- the protocol has no framing and the
  editor parses one message per tick, so nothing large crosses the socket), and reads the response
  file the script writes; both are deleted after. About 110 ms a call on UE 5.7.
- **Only this workspace's editors.** Discovery hears every editor on the host; a call goes only to
  one whose project root is a project in this workspace, and refuses otherwise with how to start one.
- **Turning it on.** Remote execution is off by default. `launch_editor` starts the editor with
  `-ini:Engine:[/Script/PythonScriptPlugin.PythonScriptPluginSettings]:bRemoteExecution=True` -- on
  for that session, the project's config untouched. For an editor already open, a person turns on
  *Project Settings > Plugins > Python > Enable Remote Execution* and restarts it.
- **During play** the level-editing tools refuse (the editor's level is not the one running, and the
  editor's actor calls log an error per call while one is), `editor_info` names the play world, and
  `console_command` goes to the game. The plugin's own calls add nothing to the log a play is judged
  by -- `get_editor_world()` itself logs an error during play, so it is not called then.
- **What stays inside.** Levels are opened and saved only under the project's own mounts; a save the
  editor refuses is a failure, not `saved: false`. `set_actor` converts every value before applying
  any, so a refused call changes nothing. The editor's log is read only where it really is inside the
  workspace, a page at a time on byte boundaries, with machine and account identifiers redacted.
  `run_python` is the exception, deliberately: Python in the editor runs with the user's rights, and
  the tool says so.
- **Screenshots** are the editor's high-resolution screenshot of the level viewport, written on a
  later frame; the call waits for the file (20 s at most). `focus` moves the viewport camera to frame
  an actor, as pressing F would, and leaves it there.

## Verified

On UE 5.7.4 (an editor started off screen with the `-ini:` override, then driven through these
handlers): discovery found it with its project; `list_actors`, `spawn_actor` (a static mesh asset, a
`PointLight` class), `set_actor` (a transform; `LightComponent0.Intensity`, `LightColor`; a refused
`"x"` for a float and an unknown component), `get_actor`, `run_python` (a returned vector; a
`ZeroDivisionError` traceback), `open_level`, `screenshot` with `focus`, `start_play` / `console_command`
in the play world / `stop_play` with zero errors of its own in the log, and quitting the editor.
A screenshot of a level with no lights is black, correctly.

Not verified: `save_level`, and how a visible editor (not unattended) behaves when `open_level` meets
unsaved changes.

## Tests

`pnpm test`: the protocol against an in-process fake editor speaking `ue_py` (discovery, the
connect-back, a 50 KB result split across reads, a timeout, a half-answer that must drop the
connection), and the handlers with the editor faked at the transport -- that only this workspace's
editor is spoken to, the command and files, refusals and tracebacks, parameter checks, the screenshot
wait, the play log cursor, the log fence, and the launch command line.
