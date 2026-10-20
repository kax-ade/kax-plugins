/**
 * Running a Python script inside a headless Unreal editor, as a logged run.
 *
 * The plugins that need asset content -- what a texture's dimensions are, who references a mesh --
 * ask **the editor**, which already reads `.uasset`: the issue's rule is that nothing here
 * reimplements that format. The editor is started as
 *
 *   UnrealEditor-Cmd <project> -run=pythonscript -script=<script> -EnablePlugins=PythonScriptPlugin
 *     -unattended -nopause -nullrhi -nosplash -NoSound -stdout
 *
 * (the Python commandlet: no window, no Slate, about five seconds to start on UE 5.7), with
 * `CADRE_UE_IN` naming a JSON file of the script's parameters and `CADRE_UE_OUT` the file it writes
 * its answer to -- both inside the run's own directory. Slate-needing work (importing, editing
 * levels) does not run in the commandlet; nothing here does that.
 *
 * `mode: "editor"` is for work the commandlet cannot do because it has no renderer -- baking a
 * material into textures, for one. That starts the editor itself, off screen:
 *
 *   UnrealEditor-Cmd <project> -ExecutePythonScript=<script> -RenderOffScreen -noxgeshadercompile ...
 *
 * about four times slower to start, and the script must end it with `quit_editor()` (in a
 * `finally`), or the run waits for its timeout. `-noxgeshadercompile` is not optional: on a machine
 * with IncrediBuild installed but not working, the editor hands its shaders to XGE and waits for
 * them forever (seen on UE 5.7).
 *
 * A script prints `CADRE_PROGRESS <done>/<total> <what>` lines for a status line, which the diagnostics
 * parser ignores; `readScriptOutput` reads the answer once the run has finished.
 */
import { readFile, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { requireTool, spawnSpec } from "./engine.mjs";
import { toolEnvironment } from "./environment.mjs";
import { runsDir, startRun } from "./runs.mjs";
import { fail } from "./workspace.mjs";

/** Start `script` (an absolute path) on `project` with `input`; returns the run at once. */
export async function startEditorScript(workspace, { project, engine, kind, label, script, input, details, exclusive = true, mode = "commandlet" }) {
  const editorCmd = requireTool(engine, "editorCmd");
  return startRun(workspace, {
    kind,
    label,
    projectId: project.id,
    cwd: project.dir,
    exclusive: exclusive ? `project:${project.id}` : undefined,
    // A script that finished writes this last; the editor's exit code after it does not decide the run.
    doneMarker: "done",
    command: async (runPath) => {
      await writeFile(join(runPath, "input.json"), `${JSON.stringify(input ?? {}, null, 2)}\n`);
      return {
        ...spawnSpec(editorCmd, mode === "editor"
          ? [project.file, `-ExecutePythonScript=${script}`, "-EnablePlugins=PythonScriptPlugin",
            "-unattended", "-nopause", "-RenderOffScreen", "-noxgeshadercompile", "-nosplash", "-NoSound", "-stdout", "-FullStdOutLogOutput"]
          : [project.file, "-run=pythonscript", `-script=${script}`, "-EnablePlugins=PythonScriptPlugin",
            "-unattended", "-nopause", "-nullrhi", "-nosplash", "-NoSound", "-stdout", "-FullStdOutLogOutput"]),
        env: { CADRE_UE_IN: join(runPath, "input.json"), CADRE_UE_OUT: join(runPath, "output.json"), CADRE_UE_DONE: join(runPath, "done") },
      };
    },
    env: toolEnvironment({ CADRE_UE_RUN: "1" }),
    details: { engineRoot: engine.root, engineVersion: engine.version, script: script.split(/[\\/]/).pop(), mode, ...(details ?? {}) },
  });
}

/** The answer a finished script wrote, or a refusal that says why there is none. */
export async function readScriptOutput(workspace, run) {
  const path = join(await runsDir(workspace), run.id, "output.json");
  try {
    return JSON.parse(await readFile(path, "utf8"));
  } catch {
    fail("NO_OUTPUT", run.state === "succeeded"
      ? `Run ${run.id} finished but its script wrote no answer; read its log.`
      : `Run ${run.id} is ${run.state}; it has no answer${run.state === "running" || run.state === "starting" ? " yet" : ""}.`);
  }
}
