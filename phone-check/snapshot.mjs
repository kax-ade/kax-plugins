import { createHash } from "node:crypto";
import { lstat, open, readdir, realpath } from "node:fs/promises";
import { constants } from "node:fs";
import { join, sep, extname } from "node:path";
export function fail(code, message) {
  throw Object.assign(new Error(message), { code });
}
export function relativePath(value) {
  return (
    typeof value === "string" &&
    value.length > 0 &&
    value.length < 1024 &&
    !value.includes("\\") &&
    !value.includes("\0") &&
    value
      .split("/")
      .every((p) => p !== "" && p !== "." && p !== ".." && !p.startsWith("."))
  );
}
const TYPES = new Set([
  ".html",
  ".htm",
  ".js",
  ".mjs",
  ".css",
  ".json",
  ".wasm",
  ".png",
  ".jpg",
  ".jpeg",
  ".webp",
  ".gif",
  ".svg",
  ".ico",
  ".mp3",
  ".ogg",
  ".wav",
  ".mp4",
  ".webm",
  ".woff",
  ".woff2",
  ".ttf",
  ".bin",
  ".pck",
  ".data",
  ".txt",
]);
const SECRET =
  /(?:^|[._-])(?:env|secret|credentials?|tokens?|private|id_rsa|id_ed25519|passwords?)(?:[._-]|$)/i;
/** Read only a named public export into memory, no filesystem access from Chromium. */
export async function snapshot(workspace, { directory, entry }) {
  if (
    !relativePath(directory) ||
    !relativePath(entry) ||
    ![".html", ".htm"].includes(extname(entry))
  )
    fail(
      "INVALID_BUILD",
      "Choose a relative public export directory and HTML entry.",
    );
  const root = await realpath(workspace);
  let dir = root;
  for (const part of directory.split("/")) {
    dir = join(dir, part);
    const s = await lstat(dir);
    if (!s.isDirectory() || s.isSymbolicLink())
      fail("UNSAFE_BUILD", "The public export must not contain links.");
  }
  if (!dir.startsWith(root + sep))
    fail("UNSAFE_BUILD", "The export must be inside the workspace.");
  const files = new Map();
  let bytes = 0,
    entries = 0;
  const hash = createHash("sha256");
  async function visit(base, prefix = "", depth = 0) {
    if (depth > 20)
      fail("BUILD_TOO_LARGE", "The public export is nested too deeply.");
    for (const name of (await readdir(base)).sort()) {
      if (++entries > 5000)
        fail("BUILD_TOO_LARGE", "The public export contains too many paths.");
      const rel = prefix + name,
        path = join(base, name),
        s = await lstat(path);
      if ((await realpath(path)) !== path)
        fail("UNSAFE_BUILD", "The build path changed or contains a link.");
      if (name.startsWith(".") || SECRET.test(name) || s.isSymbolicLink())
        fail(
          "UNSAFE_BUILD",
          "The public export contains a hidden, private or linked path.",
        );
      if (s.isDirectory()) {
        await visit(path, rel + "/", depth + 1);
        continue;
      }
      if (!s.isFile() || !TYPES.has(extname(name).toLowerCase()))
        fail("UNSAFE_BUILD", "The public export contains an unsupported file.");
      if (
        files.size >= 2000 ||
        s.size > 32 * 1024 * 1024 ||
        bytes + s.size > 128 * 1024 * 1024
      )
        fail(
          "BUILD_TOO_LARGE",
          "The public export exceeds 2000 files, 32 MiB per file or 128 MiB total.",
        );
      const handle = await open(
        path,
        constants.O_RDONLY | constants.O_NOFOLLOW,
      );
      let data;
      try {
        const before = await handle.stat();
        if (
          !before.isFile() ||
          before.dev !== s.dev ||
          before.ino !== s.ino ||
          before.size !== s.size
        )
          fail("SOURCE_CHANGED", "The build changed during capture.");
        data = Buffer.alloc(s.size + 1);
        const read = await handle.read(data, 0, data.length, 0);
        data = data.subarray(0, read.bytesRead);
        const after = await handle.stat();
        if (
          after.mtimeMs !== before.mtimeMs ||
          after.size !== before.size ||
          data.length !== s.size
        )
          fail("SOURCE_CHANGED", "The build changed during capture.");
      } finally {
        await handle.close();
      }
      bytes += data.length;
      files.set(rel, data);
      hash
        .update(rel)
        .update("\0")
        .update(String(data.length))
        .update("\0")
        .update(data);
    }
  }
  await visit(dir);
  if (!files.has(entry))
    fail("ENTRY_MISSING", "The HTML entry is absent from the public export.");
  return { files, bytes, revision: hash.digest("hex"), directory, entry };
}
