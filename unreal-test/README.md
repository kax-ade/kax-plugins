# Unreal Test

Run an Unreal Engine project's automation tests headlessly and read the result per test: pass or
fail, with the failure's message, file and line. With Unreal Project and Unreal Build it closes the
loop that makes an agent useful on Unreal (gear-cadre-plugins#15): change, build, test, read the
real failure.

```
UnrealEditor-Cmd <project> -ExecCmds="Automation RunTests <filter>" -TestExit="Automation Test Queue Empty"
  -ReportExportPath=<run>/report -unattended -nopause -nullrhi -nosplash -NoSound -stdout -FullStdOutLogOutput
```

## Tools

The agent sees each as `unreal_test__<name>`.

| Tool | Method | Access | What it does |
| --- | --- | --- | --- |
| `test_info` | `status` | read | Engine, whether UnrealEditor-Cmd exists, whether the editor target is built |
| `run_tests` | `tests.run` | write | Run tests whose names start with `filter` (default: the project's name); `listOnly` lists them instead |
| `test_status` | `run.status` | read | The run's state, tests passed / failed so far, and once finished a `verdict` |
| `last_run` | `tests.results` | read | Each test with its state and, for a failure, message, file and line; failures first |
| `list_tests` | `tests.list` | read | Test names from the newest successful `listOnly` run |
| `test_log` | `run.log` | read | The editor's raw output from a byte cursor |
| `cancel_tests` | `run.cancel` | write | Stop the run and the editor |

Runs are the same logged runs as Unreal Build's (`unreal-shared/runs.mjs`), sharing its
one-heavy-run-per-project lock.

## Reading the result

**Not from the exit code.** With `-TestExit` the editor exits 0 whether or not a test failed
(`RequestExitWithStatus(1, 0, …)` in a UE 5.7 log), so every view of a test run -- `test_status`,
`last_run`, the run list -- carries the tests' `verdict` beside the process's `state`, and the
verdict is the one to read:

| verdict | when |
| --- | --- |
| `passed` | the editor finished, wrote its report, ran at least one test, and all passed |
| `failed` | a test failed, was interrupted, or did not run |
| `incomplete` | the editor did not finish normally (crashed, lost, no report): the tests that passed do not make the suite pass |
| `cancelled` | someone stopped it |
| `no tests ran` | the editor finished and nothing matched the filter |

`test_status` names the editor log's own counts `logErrors` / `logWarnings`, apart from the test
counts in `tests`: a failing test prints several error lines.

The authority is the report the editor writes to `-ReportExportPath`: `index.json` (UTF-8 with a
BOM), every test with its state and an `entries` list whose events carry the message, file and
line. When the editor stopped before writing it -- a crash, a cancel -- the log is read instead:
`Test Completed. Result={…} Name={…} Path={…}` per finished test, the `Error:` lines between its
`BeginEvents` and `EndEvents`, and a test that started and never completed is listed as
`Interrupted`, which is usually the one to look at. `last_run` then also carries the editor's own
errors.

A project with code needs its editor target built first: without the build receipt
(`Binaries/<Platform>/<Target>.target`) an unattended editor cannot load the project's modules, so
`run_tests` refuses and says which target to build.

## Settings

| Key | Meaning |
| --- | --- |
| `enginePath` | An engine root to run tests with instead of the project's `EngineAssociation` |

## Tests

`pnpm test` runs the result parser against real UE 5.7.4 output (`fixtures/`: a report, a run log
and a list log from a project with one passing and one deliberately failing test) and the handler
tests against a generated project and fake engine.
