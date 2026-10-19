# Unreal Build

Build, cook and package Unreal Engine projects headlessly -- UnrealBuildTool and
`RunUAT BuildCookRun` -- as background runs that are polled, with the log reduced to structured
`file:line:col` errors. That reduction is the deliverable (gear-cadre-plugins#15): 40,000 lines of
`LogCompile` is not something a person or a model reads usefully.

## Tools

The agent sees each as `unreal_build__<name>`. Write tools ask the person first.

| Tool | Method | Access | What it does |
| --- | --- | --- | --- |
| `build_info` | `status` | read | Engine, targets, default target, the run in progress |
| `build` | `build.start` | write | `UnrealBuildTool <target> <platform> <config> -Project=… -WaitMutex`; `mode` build / rebuild / clean |
| `cook` | `cook.start` | write | `BuildCookRun -cook -skipstage` for a platform, optionally only some maps |
| `package` | `package.start` | write | `BuildCookRun -build -cook -stage -pak -archive`, archived inside the workspace |
| `build_status` | `run.status` | read | State, elapsed time, UBT's `[done/total]` counter, counts, first error, last lines |
| `build_errors` | `run.errors` | read | The log as diagnostic records, errors first |
| `build_log` | `run.log` | read | The raw log from a byte cursor, on line boundaries |
| `list_builds` | `run.list` | read | Recent runs, newest first |
| `cancel_build` | `run.cancel` | write | Stop a run and everything it started |

A start returns at once with a run. **One heavy run per project at a time** -- a build, cook,
package or test pass all lock the same binaries -- so a second start is refused with the run that
holds the project, and the caller polls that one.

## Runs

A run is a directory, `<workspace>/.cadre/unreal/runs/<runId>/` (a `.gitignore` there keeps it
out of version control). The tool is started by a **detached runner** (`unreal-shared/runner.mjs`),
not by the service, because the daemon stops an idle plugin service after five minutes and a cook
takes forty: the run outlives the service, and any service process -- or a second person's client --
reads it back from its files.

| file | writer | |
| --- | --- | --- |
| `meta.json` | service | what to run, written once before the runner starts |
| `status.json`, `heartbeat` | runner | its pids; a heartbeat every 2 s while it lives |
| `result.json` | runner, only | the outcome |
| `cancel.json` / `cancel-ack.json` | service / runner | a cancel request with a token, and the runner's answer to it |
| `output.log` | runner | stdout and stderr, interleaved, up to 256 MiB |

The rules that make it safe for several callers and an unreliable machine:

- **The service never signals a process.** A persisted pid can belong to anything after a reboot,
  so cancel is a request: the runner stops its **own** child tree (`taskkill /T`, or the process
  group), whose pid cannot have been reused while the runner holds it, and a run is recorded as
  `cancelled` only when a stop was sent and the child then ended -- one that finished first is
  recorded as what it was.
- **Liveness is the heartbeat.** No heartbeat for 15 s with the runner's pid still taken reads
  `unresponsive` (the machine may have slept), and keeps the project's lock; ten minutes of that, or
  the pid free, reads `lost`.
- **One heavy run per project**, by a lock file whose every read-decide-write happens under a
  short mutex (`unreal-shared/lockfile.mjs`), so two starts at the same moment cannot both win. The
  runner releases it as it finishes; a lock whose run finished or was lost is taken over.
- **The newest 30 runs are kept**; a start deletes the oldest finished ones, walking every
  directory.

## Diagnostics

`build_errors` records carry `severity`, `kind`, `file` (and `relativeFile` / `origin`: project,
engine or other), `line`, `column`, `code`, `message`, the compiler's source excerpt and caret as
`snippet`, `note:` lines under the error they belong to, clang's include chain, and a `hint` for the
failures with one fix (LNK1104 locked DLL, LNK2019 missing dependency or export, Live Coding, a
missing toolchain). A header error reported by every file that includes it is **one** record with a
`count`. `kind` is one of:

| kind | from |
| --- | --- |
| `compile` | MSVC `file(line,col): error C####:`, clang/gcc `file:line:col: error:` |
| `link` | MSVC `LNK####`, `ld` / `lld` |
| `uht` | UnrealHeaderTool `file(line): Error:` on a header |
| `csharp` | a `Build.cs` / `Target.cs` that does not compile (`CS####`) |
| `rules` | UBT's own sentences: a module or plugin that does not exist, a missing target rules file |
| `toolchain` | no usable MSVC / SDK for the platform |
| `cook`, `log` | `Log<Category>: Error:` lines from the cook and the editor, with the asset path |
| `uat` | AutomationTool `ERROR:` lines |
| `result` | a tool that reported `Failed` and printed nothing the rules above read: its verdict and the lines before it |

Every shape was taken from real UE 5.7.4 / MSVC 14.44 output (`unreal-shared/fixtures/`), and a run
that failed never reports zero errors. The parser streams the log a line at a time with bounded
state, so a 256 MiB log is read whole -- its first error, its middle and its final verdict -- and
keeps at most 5,000 distinct records (`summary.notKept` counts the rest).

## The tool's environment

The daemon starts a plugin service with only a dozen environment variables, which is right for the
service and not enough for UnrealBuildTool: it finds Visual Studio through `ProgramFiles(x86)` and
`ProgramData`. Through the real daemon, a build failed with "No valid Visual C++ toolchain was found"
on a machine whose toolchain works from a terminal. So the tool's environment adds the standard
Windows variables, **derived** from the ones passed and from the machine (`unreal-shared/
environment.mjs`) -- never copied from anywhere a secret could be.

## Panel

A full-size Summary section: the newest run's state, progress bar and `[done/total]` action, error
and warning counts, and its first five errors, refreshed every 3 seconds while it runs and every 30
when it does not. **Build editor** starts the default target; **Cancel** stops the run in progress.

## Settings

| Key | Meaning |
| --- | --- |
| `enginePath` | An engine root to build with instead of the project's `EngineAssociation` |

## Tests

`pnpm test` runs the handler tests (a generated project and a fake engine whose tools are Node
itself, so a start really spawns and the command line is read back from `meta.json`) and the
panel's jsdom tests.
