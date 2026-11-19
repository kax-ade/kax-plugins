import { strict as assert } from "node:assert";
import { test } from "node:test";
import { sessionPullRequests, sessionPrEvidence } from "./history.ts";

const event = (kind: string, data: unknown) => ({ event: { kind, data } });
const url = "https://github.com/o/r/pull/12";

test("Claude PR records and Codex native creation commands provide the same PR", () => {
  const claude = sessionPullRequests([event("pr", { number: 12, repository: "o/r", url })]);
  const codex = sessionPullRequests([event("status", { phase: "codex_command_completed", detail: { id: "command", command: ["/bin/zsh", "-lc", "gh pr create --title Fix --body Fix"], output: `${url}\n`, exitCode: 0, isError: false } })]);
  assert.deepEqual(codex, claude);
});

test("direct command results pair across history page boundaries", () => {
  const events = [event("tool_call", { toolCallId: "call", name: "exec_command", input: { cmd: "gh -R o/r pr create --fill" } }), event("tool_result", { toolCallId: "call", output: `Process exited with code 0\n${url}`, isError: false })];
  assert.equal(sessionPullRequests(events)[0].url, url);
  assert.deepEqual(sessionPullRequests(events.slice(1)), []);
});

test("a creation command after a shell chain or on a new line is recognized", () => {
  for (const command of ["git push && gh pr create --fill", "git push\ngh pr create --fill", "/usr/local/bin/gh --repo o/r pr create --fill"]) {
    assert.equal(sessionPullRequests([event("status", { phase: "codex_command_completed", detail: { command, output: url, exitCode: 0 } })])[0].url, url);
  }
});

test("mentions, failed commands and PR reads are not creation evidence", () => {
  for (const command of ["gh pr view 12", "echo 'gh pr create'", "printf gh; echo pr create", "gh pr create --fill || gh pr view --json url", "gh pr create --fill; gh pr view 12"]) {
    assert.deepEqual(sessionPullRequests([event("status", { phase: "codex_command_completed", detail: { command, output: url, exitCode: 0 } })]), []);
  }
  for (const failure of [{ isError: true }, { exitCode: 1 }, { output: `Process exited with code 1\n${url}` }]) {
    assert.deepEqual(sessionPullRequests([event("status", { phase: "codex_command_completed", detail: { command: "gh pr create", output: url, ...failure } })]), []);
  }
  assert.deepEqual(sessionPullRequests([event("assistant_text", { text: url })]), []);
});

test("mixed output, argv arguments and credentials cannot claim creation provenance", () => {
  for (const command of ["gh pr create --fill && gh api repos/o/r/pulls", "gh pr create; cat notes.md", "gh pr create && echo other", ["echo", "x;", "gh", "pr", "create"]]) {
    assert.deepEqual(sessionPullRequests([event("status", { phase: "codex_command_completed", detail: { command, output: url, exitCode: 0 } })]), []);
  }
  for (const output of [`${url}\nhttps://github.com/o/r/pull/13`, "https://github.com@evil.example/o/r/pull/12"]) {
    assert.deepEqual(sessionPullRequests([event("status", { phase: "codex_command_completed", detail: { command: "gh pr create", output, exitCode: 0 } })]), []);
  }
  assert.equal(sessionPullRequests([event("status", { phase: "codex_command_completed", detail: { command: " GH_REPO=o/r gh pr create --body 'a || b'", output: url, exitCode: 0 } })]).length, 1);
  assert.equal(sessionPrEvidence([event("status", { phase: "codex_command_completed", detail: { command: "gh pr create", output: url, exitCode: 1 } })]).complete, false);
});

test("a creation that cannot be attributed, or has no stated verdict, leaves the search incomplete", () => {
  const native = (detail: Record<string, unknown>) => event("status", { phase: "codex_command_completed", detail: { command: "gh pr create --fill && git status", output: url, ...detail } });
  assert.deepEqual(sessionPrEvidence([native({ exitCode: 0 })]), { prs: [], complete: false });
  assert.deepEqual(sessionPrEvidence([event("status", { phase: "codex_command_completed", detail: { command: "gh pr create", output: url } })]), { prs: [], complete: false });
  assert.deepEqual(sessionPrEvidence([event("status", { phase: "codex_command_completed", detail: { command: "git status", output: "", exitCode: 0 } })]), { prs: [], complete: true });
});

test("attributes PowerShell creation with a literal body file and a JSON-only followup", () => {
  const commands = [
    "gh pr create -R o/r --body-file $env:TEMP/review.md; gh pr view -R o/r fix/review --json number,url,mergeable; git status --short",
    "$bodyPath = Join-Path $env:TEMP 'review.md'; @'\r\nA PR body\r\n'@ | Set-Content -LiteralPath $bodyPath -Encoding utf8; gh pr create -R o/r --body-file $bodyPath",
  ];
  for (const command of commands) {
    assert.equal(sessionPullRequests([event("status", { phase: "codex_command_completed", detail: { command, output: `${url}\n{"url":"${url}"}`, exitCode: 0 } })])[0]?.url, url);
  }
  assert.deepEqual(sessionPullRequests([event("status", { phase: "codex_command_completed", detail: { command: `${commands[0]}; gh pr view --json url --jq .url`, output: url, exitCode: 0 } })]), []);
});

test("a substitution inside double quotes is not creation evidence", () => {
  const command = `gh pr create --dry-run --title t --body "$(printf '${url}' >&2; printf b)"`;
  assert.deepEqual(sessionPullRequests([event("status", { phase: "codex_command_completed", detail: { command, output: url, exitCode: 0 } })]), []);
});
