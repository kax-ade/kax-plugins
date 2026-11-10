import { constants } from "node:fs";
import { lstat, mkdir, open, realpath, rename, rm } from "node:fs/promises";
import { join } from "node:path";
import { randomUUID } from "node:crypto";
import { fail } from "./snapshot.mjs";
import { isReport } from "./report.mjs";
/** Project-local reports, matching the Unreal plugins. Never follow a linked storage component. */
export async function location(workspace, create = false) {
  let dir = await realpath(workspace);
  for (const part of [".cadre", "phone-check"]) {
    dir = join(dir, part);
    if (create)
      await mkdir(dir, { mode: 0o700 }).catch((e) => {
        if (e.code !== "EEXIST") throw e;
      });
    let s;
    try {
      s = await lstat(dir);
    } catch (e) {
      if (e.code === "ENOENT" && !create) return null;
      throw e;
    }
    if (!s.isDirectory() || s.isSymbolicLink())
      fail(
        "UNSAFE_STORAGE",
        "Phone Check storage must be a real directory inside this workspace.",
      );
  }
  if (create) {
    let ignore;
    try {
      ignore = await open(
        join(dir, ".gitignore"),
        constants.O_WRONLY |
          constants.O_CREAT |
          constants.O_EXCL |
          constants.O_NOFOLLOW,
        0o600,
      );
      await ignore.writeFile(
        "# Phone Check reports are local measurement data.\n*\n",
      );
    } catch (e) {
      if (e.code !== "EEXIST") throw e;
    } finally {
      await ignore?.close();
    }
  }
  return dir;
}
export async function writeState(workspace, value) {
  const dir = await location(workspace, true),
    temp = join(dir, `${randomUUID()}.tmp`);
  const handle = await open(
    temp,
    constants.O_WRONLY |
      constants.O_CREAT |
      constants.O_EXCL |
      constants.O_NOFOLLOW,
    0o600,
  );
  try {
    await handle.writeFile(JSON.stringify(value));
    await handle.sync();
  } finally {
    await handle.close();
  }
  try {
    await rename(temp, join(dir, "last.json"));
  } finally {
    await rm(temp, { force: true });
  }
}
export async function readState(workspace) {
  const dir = await location(workspace);
  if (!dir) return null;
  let handle;
  try {
    handle = await open(
      join(dir, "last.json"),
      constants.O_RDONLY | constants.O_NOFOLLOW,
    );
    const s = await handle.stat();
    if (!s.isFile() || s.size > 1024 * 1024)
      fail("INVALID_REPORT", "The saved report is not a bounded regular file.");
    const limit = 1024 * 1024;
    const data = Buffer.alloc(limit + 1);
    let length = 0;
    while (length < data.length) {
      const { bytesRead } = await handle.read(
        data,
        length,
        data.length - length,
        length,
      );
      if (!bytesRead) break;
      length += bytesRead;
    }
    if (length > limit)
      fail("INVALID_REPORT", "The saved report exceeds its byte limit.");
    const state = JSON.parse(data.subarray(0, length).toString("utf8"));
    if (
      !state ||
      !["running", "done", "failed", "cancelled"].includes(state.state) ||
      [state.report, state.previous].some(
        (r) => r !== undefined && r !== null && !isReport(r),
      )
    )
      fail("INVALID_REPORT", "The saved Phone Check report is malformed.");
    return state;
  } catch (e) {
    if (e.code === "ENOENT") return null;
    throw e;
  } finally {
    await handle?.close();
  }
}
