import { randomUUID } from "node:crypto";
import { realpath } from "node:fs/promises";
import { snapshot, fail } from "./snapshot.mjs";
import { readState, writeState } from "./storage.mjs";
export function createHandlers({ chromium, measure }) {
  const active = new Map();
  const workspace = async (request) => {
    if (typeof request.workspace !== "string" || !request.workspace)
      fail("NO_WORKSPACE", "Open Phone Check from a workspace or chat.");
    return realpath(request.workspace);
  };
  const body = (request, keys) => {
    const b = request.body ?? {};
    if (
      typeof b !== "object" ||
      Array.isArray(b) ||
      Object.keys(b).some((k) => !keys.includes(k))
    )
      fail("INVALID_PARAMS", "Invalid Phone Check parameters.");
    return b;
  };
  const write = (request) => {
    if (request.can_write !== true)
      fail("READ_ONLY", "Only a workspace writer can run or cancel a check.");
  };
  return {
    async status(request) {
      body(request, []);
      const root = await workspace(request),
        running = active.get(root);
      if (running)
        return {
          state: "running",
          id: running.id,
          startedAt: running.startedAt,
          durationMs: running.durationMs,
        };
      const saved = await readState(root);
      return saved?.state === "running"
        ? { state: "interrupted", id: saved.id, report: saved.previous ?? null }
        : (saved ?? { state: "idle", report: null });
    },
    async start(request) {
      write(request);
      const b = body(request, ["directory", "entry", "durationMs"]);
      if (![15000, 60000, 180000].includes(b.durationMs ?? 60000))
        fail("INVALID_DURATION", "Choose a 15, 60 or 180 second check.");
      const root = await workspace(request);
      if (active.has(root) || active.size >= 2)
        fail(
          "BUSY",
          "A check is already running here, or two checks are running in this service process.",
        );
      const run = {
        id: randomUUID(),
        startedAt: Date.now(),
        durationMs: b.durationMs ?? 60000,
        controller: new AbortController(),
        state: "capturing",
      };
      active.set(root, run);
      try {
        const frozen = await snapshot(root, {
            directory: b.directory ?? "dist",
            entry: b.entry ?? "index.html",
          }),
          previous = await readState(root);
        run.controller.signal.throwIfAborted();
        await writeState(root, {
          state: "running",
          id: run.id,
          previous: previous?.report ?? previous?.previous ?? null,
        });
        run.task = (async () => {
          try {
            const report = await measure(
              chromium,
              frozen,
              run,
              run.controller.signal,
            );
            await writeState(root, { state: "done", report });
          } catch {
            await writeState(root, {
              state: run.controller.signal.aborted ? "cancelled" : "failed",
              error: run.controller.signal.aborted
                ? "The check was cancelled."
                : "The check could not finish. Confirm Google Chrome is installed and the build loads.",
              report: previous?.report ?? previous?.previous ?? null,
            }).catch(() => {});
          } finally {
            if (active.get(root) === run) active.delete(root);
          }
        })();
        return {
          state: "running",
          id: run.id,
          startedAt: run.startedAt,
          durationMs: run.durationMs,
        };
      } catch (error) {
        active.delete(root);
        throw error;
      }
    },
    async cancel(request) {
      write(request);
      body(request, []);
      const root = await workspace(request),
        run = active.get(root);
      if (run) run.controller.abort();
      return { cancelRequested: !!run };
    },
    async report(request) {
      const b = body(request, ["id"]);
      const saved = await readState(await workspace(request)),
        report = saved?.report ?? saved?.previous;
      if (!report || report.id !== b.id)
        fail(
          "REPORT_MISSING",
          "This is no longer the saved report. Refresh Phone Check.",
        );
      return report;
    },
  };
}
