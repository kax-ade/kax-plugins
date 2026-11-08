#!/usr/bin/env node
// A scripted `p4` for the service tests. It answers from `<cwd>/.fake-p4.json`, keyed by the
// command after the global flags (`-p/-u/-c <value>`, then `-Mj -ztag`) joined with a space, and
// appends every invocation -- its command, those global flags and the P4* environment it was given --
// to `<cwd>/.fake-p4.log` as one JSON line, so a test can assert what the service ran and as whom.
// `$CWD` in a scripted answer is replaced by this process's cwd, which is the workspace the service
// ran it in. An unscripted command answers nothing.
import { appendFileSync, readFileSync } from "node:fs";

const argv = process.argv.slice(2);
const flags = {};
while (argv.length >= 2 && ["-p", "-u", "-c", "-P"].includes(argv[0])) flags[argv.shift()] = argv.shift();
if (argv[0] === "-Mj" && argv[1] === "-ztag") argv.splice(0, 2);
const key = argv.join(" ");
const env = Object.fromEntries(Object.entries(process.env).filter(([name]) => name.startsWith("P4") || name === "ANTHROPIC_API_KEY"));
let stdin = "";
try { stdin = readFileSync(0, "utf8"); } catch { /* no stdin */ }
appendFileSync(".fake-p4.log", `${JSON.stringify({ key, flags, env, stdin, pid: process.pid })}\n`);
let table = {};
try { table = JSON.parse(readFileSync(".fake-p4.json", "utf8")); } catch { /* no script: answer nothing */ }
const answer = table[key];
// `{ "$hang": true }`: a `p4` that never answers, for the cancellation tests. Only a kill ends it.
if (answer !== null && typeof answer === "object" && !Array.isArray(answer) && answer.$hang === true) {
  setInterval(() => undefined, 60_000);
} else if (answer !== undefined) {
  const text = Array.isArray(answer) ? answer.map((row) => `${JSON.stringify(row)}\n`).join("") : answer;
  process.stdout.write(text.replaceAll("$CWD", process.cwd().replace(/\\/g, "/")));
}
