import type { SessionPrEvent } from "./contract.js";

/** PR records and successful command evidence, shared by Claude and Codex histories. */
export function sessionPullRequests(events: readonly unknown[]): SessionPrEvent[] {
  return sessionPrEvidence(events).prs;
}

export function sessionPrEvidence(events: readonly unknown[]): { prs: SessionPrEvent[]; complete: boolean } {
  const prs: SessionPrEvent[] = [];
  const pending = new Map<string, string>();
  let complete = true;
  const collect = (command: string, data: Record<string, unknown>, needsVerdict = false) => {
    const attempted = createsPr(command);
    // A native item with no stated verdict is unknown, not a success.
    if (needsVerdict && typeof data.isError !== "boolean" && typeof data.exitCode !== "number") { if (attempted) complete = false; return; }
    const found = createdPrs(command, data.output);
    if (successful(data)) {
      prs.push(...found);
      // A creation we could not attribute (a trailing command, an unreadable output) leaves the
      // session's own PRs possibly incomplete; say so rather than claim none were opened.
      if (attempted && found.length === 0) complete = false;
    } else if (attempted) complete = false;
  };
  for (const raw of events) {
    const event = object(object(raw)?.event);
    const data = object(event?.data);
    if (data === undefined) continue;
    if (event?.kind === "pr") { prs.push(data as SessionPrEvent); continue; }
    if (event?.kind === "status" && data.phase === "codex_command_completed") {
      const detail = object(data.detail);
      const command = commandOf(detail);
      if (command !== undefined && detail !== undefined) collect(command, detail, true);
      continue;
    }
    const id = data.toolCallId;
    if (typeof id !== "string") continue;
    if (event?.kind === "tool_call") {
      const command = commandOf(object(data.input));
      if (command !== undefined) pending.set(id, command);
    } else if (event?.kind === "tool_result") {
      const command = pending.get(id);
      pending.delete(id);
      if (command !== undefined) collect(command, data);
    }
  }
  return { prs, complete };
}

function object(value: unknown): Record<string, unknown> | undefined {
  return typeof value === "object" && value !== null ? value as Record<string, unknown> : undefined;
}

function commandOf(input: Record<string, unknown> | undefined): string | undefined {
  const command = input?.command ?? input?.cmd;
  if (typeof command === "string") return command;
  if (!Array.isArray(command) || !command.every((part) => typeof part === "string")) return undefined;
  if (command.length === 3 && /(?:^|[/\\])(bash|sh|zsh)$/u.test(command[0]) && /^-l?c$/u.test(command[1])) return command[2];
  // Preserve argv boundaries: an argument containing `; gh pr create` is not a shell command.
  return command.map((part) => `'${part.replaceAll("'", "'\\''")}'`).join(" ");
}

function successful(data: Record<string, unknown>): boolean {
  if (data.isError === true || (typeof data.exitCode === "number" && data.exitCode !== 0)) return false;
  // Older Codex direct tool results carry the process verdict in their textual envelope.
  return typeof data.output !== "string" || !/^Process exited with code (?!0\b)-?\d+/mu.test(data.output);
}

/** Whether any `gh pr create` appears in the command at all, whatever surrounds it. */
function createsPr(command: string): boolean {
  return /(?:^|[\s;&|(/\\])gh(?:\s+(?:-R|--repo|--hostname)\s+\S+)*\s+pr\s+create\b/u.test(command);
}

function createdPrs(command: string, output: unknown): SessionPrEvent[] {
  // A PR mentioned by the agent, `gh pr view`, or another program's output is not creation evidence.
  // A fallback such as `create || view` can succeed without creating anything. Its combined
  // output does not identify which branch ran, so keep its provenance unknown.
  const segments = shellSegments(command);
  if (segments === undefined || typeof output !== "string") return [];
  const words = segments.pop();
  if (words === undefined) return [];
  // Only quiet setup commands may precede creation; no later command may print another PR URL.
  if (segments.some((part) => part[0] !== "cd" && !(part[0] === "git" && ["push", "add"].includes(part[1])))) return [];
  while (words.length > 0 && /^[A-Za-z_]\w*=/u.test(words[0])) words.shift();
  if (!/(?:^|[/\\])gh$/u.test(words.shift() ?? "")) return [];
  while (["-R", "--repo", "--hostname"].includes(words[0])) words.splice(0, 2);
  if (words[0] !== "pr" || words[1] !== "create") return [];
  const prs: SessionPrEvent[] = [];
  for (const line of output.split(/\r?\n/u).slice(0, 500)) {
    try {
      const url = new URL(line.trim());
      if (url.protocol !== "https:" || url.username !== "" || url.password !== "") continue;
      const match = /^\/([^/]+)\/([^/]+)\/pull\/([1-9]\d*)\/?$/u.exec(url.pathname);
      if (match === null || !Number.isSafeInteger(Number(match[3]))) continue;
      prs.push({ number: Number(match[3]), repository: `${match[1]}/${match[2]}`, url: url.href });
    } catch { /* Only a bare URL printed by a successful creation command is evidence. */ }
  }
  return prs.length === 1 ? prs : [];
}

/** Enough shell syntax to distinguish arguments from command separators; uncertain syntax is skipped. */
function shellSegments(command: string): string[][] | undefined {
  const segments: string[][] = [];
  let words: string[] = [], word = "", quote = "";
  const flushWord = () => { if (word !== "") words.push(word); word = ""; };
  const flushSegment = () => { flushWord(); if (words.length > 0) segments.push(words); words = []; };
  for (let i = 0; i < command.length; i++) {
    const c = command[i];
    if (c === "\\" && quote !== "'") { if (++i >= command.length) return undefined; word += command[i]; continue; }
    if (quote !== "") {
      // Double quotes still expand `$(…)`, `$VAR` and backticks; a substitution can print anything.
      if (quote === '"' && (c === "$" || c === "`")) return undefined;
      if (c === quote) quote = ""; else word += c;
      continue;
    }
    if (c === "'" || c === '"') { quote = c; continue; }
    if (c === "&" && command[i + 1] === "&") { flushSegment(); i++; continue; }
    if (c === ";" || c === "\n") { flushSegment(); continue; }
    if ("|&()<>`$".includes(c)) return undefined;
    if (/\s/u.test(c)) flushWord(); else word += c;
  }
  if (quote !== "") return undefined;
  flushSegment();
  return segments;
}
