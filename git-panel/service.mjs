// The Git plugin's service: per-file git status for the daemon's `cadre.vcsStatusProvider@1`
// (owner, 2026-10-21). One method, `fileStatus`, read-only. The panel section keeps reading
// `plugin.data.vcs.*` from the daemon; this service exists so the daemon's file badges and the
// edited-files card's "Other files" come from the git plugin rather than from code compiled in.

import { pathToFileURL } from "node:url";
import { serve } from "./cadre-ipc.mjs";
import { fileStatus } from "./status.mjs";

/**
 * The handlers `serve` drives. The root is the **workspace the daemon authorized** for this call,
 * never a path from `params` alone: a caller cannot widen what it may read by naming another folder.
 */
export function handlers(run) {
  return {
    async fileStatus(request, _blob, { signal } = {}) {
      const params = request.body?.params ?? {};
      const root = typeof request.workspace === "string" && request.workspace !== "" ? request.workspace : params.root;
      if (typeof root !== "string" || root === "") return { applies: false };
      return fileStatus({ root, ignored: params.ignored === true }, run, signal);
    },
  };
}

export function router({ shutdown } = {}) {
  return serve(handlers(), shutdown === undefined ? {} : { exit: shutdown });
}

// `node service/service.mjs` starts the loop; tests import `handlers` without it.
if (process.argv[1] !== undefined && import.meta.url === pathToFileURL(process.argv[1]).href) {
  router();
}
