# Unreal Crash Triage

An Unreal Engine project's crash reports (`Saved/Crashes/`), reduced to what a fix needs: **the
frames in the project's own code**, symbolized to function, file and line, and crashes **grouped by
signature** so thirty reports of one bug read as one bug seen thirty times (gear-cadre-plugins#15,
Tier 3). Read only: nothing is deleted or launched except `llvm-symbolizer`.

## Tools

| Tool | Method | What it answers |
| --- | --- | --- |
| `list_crashes` | `crash.list` | Newest reports: time, type, message, signature, first project frame |
| `explain_crash` | `crash.explain` | One report: `projectFrames` symbolized, the other frames, the end of the log, logged errors, the Python traceback |
| `cluster_crashes` | `crash.cluster` | Reports grouped by signature, with counts and first/last time |
| `crash_log` | `crash.log` | The end of the crashed run's log |

## How a crash is read

- **`CrashContext.runtime-xml`** for the type, message, engine version and `PCallStack`
  (`Module 0x<base> + <offset>` per frame on Windows; `Module!Function() [file:line]`, already
  symbolized, on Linux and macOS). Only named fields are read: `MachineId`, `LoginId` and
  `EpicAccountId` never reach an answer, and a test holds that.
- **`UEMinidump.dmp`'s module list** ties each frame's module name to the exact binary that was
  loaded -- its full path and PE `TimeDateStamp` -- so a frame is `project` (under the workspace),
  `engine` or `system` by where its binary lives, not by its name.
- **Symbolized only when the binary on disk is the one that crashed**: its PE timestamp must equal
  the minidump's. A DLL rebuilt since would resolve to the wrong lines, so such a frame stays an
  offset and says why. Symbolization is `llvm-symbolizer --relative-address --output-style=JSON`,
  every address in one run, with the `.pdb` beside the binary; inlined functions come back as
  `inlinedInto`. Launcher engines ship without their `.pdb`s unless "Editor symbols for debugging"
  is installed, so engine frames usually stay offsets -- which is fine: triage is about project code.
- **The log of the crashed run** (read from its end, at most 1 MiB): its last lines, its logged
  errors, and the editor's Python traceback. Of a chained traceback the **first** is kept: a script
  that catches an error and calls `sys.exit(1)` prints the real cause first.

## Signatures

The first three project frames by function (by module and offset when unsymbolized). With none,
a failed Python script is told apart by its raise site and exception type -- every
"Python script executed with errors" is otherwise one engine call stack. Last, the engine's own
`PCallStackHash`. Measured on a real project's eleven reports: the engine hash put ten of them in one
group; by raise site they are ten different bugs in four scripts.

## Settings

| Key | Meaning |
| --- | --- |
| `enginePath` | An engine root, to tell engine frames from the project's |
| `symbolizerPath` | `llvm-symbolizer`; default: PATH, then LLVM's install location |

## Tests

`pnpm test`: the context, frame and traceback parsers against real UE 5.7.4 reports (a null write and
a failed `checkf` in project code, and a chained Python failure; `fixtures/`, identifiers replaced
by `PII-*` markers), a minidump built in the test, the stale-binary rule with an injected
symbolizer, and the four tools end to end.
