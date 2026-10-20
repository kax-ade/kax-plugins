/**
 * The two binary facts crash triage needs, read with nothing but offsets from the format's own
 * documentation -- no parser library, and nothing like `.uasset` is touched.
 *
 * - **A minidump's module list** (`MINIDUMP_MODULE_LIST`, stream 4 of `UEMinidump.dmp`): every
 *   module the process had loaded, with its full path, base address and the PE `TimeDateStamp` it
 *   was linked with. That is what turns `UnrealEditor-Game + 0x4188` into a file on disk -- exactly,
 *   rather than by guessing which `Binaries/` the name means.
 * - **A PE file's `TimeDateStamp`** (COFF header): compared with the minidump's, it says whether the
 *   DLL on disk is the one that crashed. One rebuilt since would symbolize to the wrong lines, and a
 *   wrong line sends a person to the wrong code -- worse than no line.
 *
 * Every read is bounds-checked; a truncated or foreign file yields `undefined`, never a throw from
 * deep inside a Buffer.
 */
import { open } from "node:fs/promises";

const MODULE_LIST_STREAM = 4;
const MODULE_SIZE = 108;
const MAX_MODULES = 4096;

/** `[{ path, name, base, size, timestamp }]` from a minidump, or `undefined` when it is not one. */
export function readMinidumpModules(bytes) {
  if (bytes.length < 32 || bytes.toString("latin1", 0, 4) !== "MDMP") return undefined;
  const streams = bytes.readUInt32LE(8);
  const directory = bytes.readUInt32LE(12);
  if (streams > 1024 || directory + streams * 12 > bytes.length) return undefined;
  for (let i = 0; i < streams; i += 1) {
    const at = directory + i * 12;
    if (bytes.readUInt32LE(at) !== MODULE_LIST_STREAM) continue;
    const rva = bytes.readUInt32LE(at + 8);
    if (rva + 4 > bytes.length) return undefined;
    const count = Math.min(bytes.readUInt32LE(rva), MAX_MODULES);
    const modules = [];
    for (let m = 0; m < count; m += 1) {
      const o = rva + 4 + m * MODULE_SIZE;
      if (o + MODULE_SIZE > bytes.length) break;
      const nameRva = bytes.readUInt32LE(o + 20);
      if (nameRva + 4 > bytes.length) continue;
      const length = bytes.readUInt32LE(nameRva);
      if (length > 4096 || nameRva + 4 + length > bytes.length) continue;
      const path = bytes.toString("utf16le", nameRva + 4, nameRva + 4 + length);
      modules.push({
        path,
        name: path.split(/[\\/]/).pop().replace(/\.(dll|exe|so|dylib)$/i, ""),
        base: bytes.readBigUInt64LE(o),
        size: bytes.readUInt32LE(o + 8),
        timestamp: bytes.readUInt32LE(o + 16),
      });
    }
    return modules;
  }
  return [];
}

/** A minidump file's modules, reading only the header, directory and module stream. */
export async function readMinidumpFile(path) {
  let handle;
  try {
    handle = await open(path, "r");
    const size = (await handle.stat()).size;
    // The module stream sits near the start in every dump Unreal writes; 16 MiB is generous, and a
    // dump is otherwise mostly memory this never needs.
    const length = Math.min(size, 16 * 1024 * 1024);
    const bytes = Buffer.alloc(length);
    await handle.read(bytes, 0, length, 0);
    return readMinidumpModules(bytes);
  } catch {
    return undefined;
  } finally {
    await handle?.close();
  }
}

/** The COFF `TimeDateStamp` of a PE file, or `undefined` when it is not one. */
export async function readPeTimestamp(path) {
  let handle;
  try {
    handle = await open(path, "r");
    const dos = Buffer.alloc(0x40);
    if ((await handle.read(dos, 0, dos.length, 0)).bytesRead < 0x40 || dos.toString("latin1", 0, 2) !== "MZ") return undefined;
    // The PE header is wherever e_lfanew says, not necessarily in the first page.
    const pe = dos.readUInt32LE(0x3c);
    if (pe > 16 * 1024 * 1024) return undefined;
    const head = Buffer.alloc(12);
    if ((await handle.read(head, 0, head.length, pe)).bytesRead < 12 || head.toString("latin1", 0, 4) !== "PE\0\0") return undefined;
    return head.readUInt32LE(8);
  } catch {
    return undefined;
  } finally {
    await handle?.close();
  }
}

/** A minimal minidump with one module stream: what the tests feed {@link readMinidumpModules}. */
export function buildMinidump(modules) {
  const headerSize = 32;
  const directoryAt = headerSize;
  const streamAt = directoryAt + 12;
  const listSize = 4 + modules.length * MODULE_SIZE;
  let namesAt = streamAt + listSize;
  const names = modules.map((m) => {
    const text = Buffer.from(m.path, "utf16le");
    const at = namesAt;
    namesAt += 4 + text.length + 2;
    return { at, text };
  });
  const bytes = Buffer.alloc(namesAt);
  bytes.write("MDMP", 0, "latin1");
  bytes.writeUInt32LE(1, 8);
  bytes.writeUInt32LE(directoryAt, 12);
  bytes.writeUInt32LE(MODULE_LIST_STREAM, directoryAt);
  bytes.writeUInt32LE(listSize, directoryAt + 4);
  bytes.writeUInt32LE(streamAt, directoryAt + 8);
  bytes.writeUInt32LE(modules.length, streamAt);
  modules.forEach((m, i) => {
    const o = streamAt + 4 + i * MODULE_SIZE;
    bytes.writeBigUInt64LE(BigInt(m.base), o);
    bytes.writeUInt32LE(m.size ?? 0x10000, o + 8);
    bytes.writeUInt32LE(m.timestamp, o + 16);
    bytes.writeUInt32LE(names[i].at, o + 20);
    bytes.writeUInt32LE(names[i].text.length, names[i].at);
    names[i].text.copy(bytes, names[i].at + 4);
  });
  return bytes;
}
