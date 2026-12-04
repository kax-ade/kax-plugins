import { test } from "node:test";
import assert from "node:assert/strict";
import { JSDOM } from "jsdom";
import { parseChecks, checkStatus, type Run } from "./execution-model.js";
import { ExecutionView } from "./execution-view.js";

test("check programs need explicit argv, distinct identities and bounded timeouts", () => {
  const valid = { id: "smoke", title: "Smoke", program: "godot", args: ["--headless", "--quit"], timeoutMs: 1000 };
  assert.deepEqual(parseChecks(JSON.stringify([valid])), [valid]);
  for (const checks of [[], [valid, valid], [{ ...valid, args: "--headless" }], [{ ...valid, program: "godot\nother" }], [{ ...valid, timeoutMs: 0 }], [{ ...valid, shell: true }]]) assert.throws(() => parseChecks(JSON.stringify(checks)));
});
test("acceptance freezes executable settings and an uncertain start is never automatically retried", async t => {
  const dom = new JSDOM("<!doctype html><body></body>"); Object.assign(globalThis, { document: dom.window.document });
  const calls: { method: string; params: unknown }[] = [];
  const view = new ExecutionView(dom.window.document.body, { connect: async () => {}, call: async (method, params) => { calls.push({ method, params }); if (method === "run.start") throw new Error("Disconnected after acceptance"); return { ok: true, value: [] }; } });
  t.after(() => { view.dispose(); dom.window.close(); });
  await view.start();
  const button = (name: string) => [...dom.window.document.querySelectorAll("button")].find(node => node.textContent === name)!;
  const fill = (label: string, value: string) => { const input = [...dom.window.document.querySelectorAll("label")].find(node => node.textContent === label)!.querySelector("input,textarea")! as HTMLInputElement; input.value = value; input.dispatchEvent(new dom.window.Event("input")); };
  assert.equal(button("Accept and start lead planning").disabled, true);
  fill("Build title", "Improve movement"); fill("Owner request", "Implement both movement outcomes"); fill("Checks: executable and explicit arguments (JSON)", '[{"id":"smoke","title":"Project smoke","program":"godot","args":["--headless","--quit"],"timeoutMs":1000}]');
  const accept = [...dom.window.document.querySelectorAll("label")].find(node => node.textContent?.startsWith("I accept this frozen"))!.querySelector("input")!;
  accept.checked = true; accept.dispatchEvent(new dom.window.Event("change"));
  assert.equal(button("Accept and start lead planning").disabled, false);
  fill("Build title", "Improve movement again");
  assert.equal(button("Accept and start lead planning").disabled, true);
  const currentAccept = dom.window.document.querySelector<HTMLInputElement>("input[data-build-accept]")!;
  assert.equal(currentAccept.checked, false);
  currentAccept.checked = true; currentAccept.dispatchEvent(new dom.window.Event("change"));
  button("Accept and start lead planning").click(); await new Promise(resolve => setTimeout(resolve, 0));
  const starts = calls.filter(call => call.method === "run.start"); assert.equal(starts.length, 1);
  assert.deepEqual((starts[0].params as { checks: unknown }).checks, [{ id: "smoke", title: "Project smoke", program: "godot", args: ["--headless", "--quit"], timeoutMs: 1000 }]);
  assert.equal((starts[0].params as { automaticLanding: boolean }).automaticLanding, false);
  assert.match(dom.window.document.body.textContent!, /Refresh before another action/); assert.equal(button("Accept and start lead planning").disabled, true);
  await new Promise(resolve => setTimeout(resolve, 10)); assert.equal(calls.filter(call => call.method === "run.start").length, 1); view.dispose(); dom.window.close();
});
test("worker completion and failed or changed-tree checks never render as a passing game", async t => {
  const dom = new JSDOM("<!doctype html><body></body>"); Object.assign(globalThis, { document: dom.window.document });
  const evidence: Run["evidence"][number] = { commit: "a".repeat(40), checkId: "smoke", exitCode: 0, timedOut: false, unchanged: false, output: "Command edited game.txt", outputSha256: "b".repeat(64), commandSha256: "c".repeat(64), omittedBytes: 42, elapsedMs: 2 };
  assert.equal(checkStatus(evidence), "Changed tracked files");
  const run: Run = { id: "run", revision: 3, phase: "waiting", message: "Waiting for repair", workedMs: 2500, request: { title: "Movement", prompt: "Required movement", vendor: "codex", totalMs: 60000, wrapMs: 10000, parallelWorkers: 2, mode: "goal", automaticLanding: false, checks: [] }, root: { canonical: "/game" }, originHead: "a".repeat(40), originBranch: "refs/heads/main", tasks: [{ id: "worker", role: "worker", phase: "completed", sessionId: "session", thread: { worktree: "/retained/worker", base: "a".repeat(40) } }], evidence: [evidence], events: ["Worker settled; check failed"], omittedEvents: 0 };
  const view = new ExecutionView(dom.window.document.body, { connect: async () => {}, call: async method => ({ ok: true, value: method === "run.list" ? [{ id: "run", title: "Movement", phase: "waiting" }] : run }) });
  t.after(() => { view.dispose(); dom.window.close(); });
  await view.start(); [...dom.window.document.querySelectorAll("button")].find(node => node.textContent === "Movement · waiting")!.click(); await new Promise(resolve => setTimeout(resolve, 0));
  assert.match(dom.window.document.body.textContent!, /worker · Unattributed worker · completed/); assert.match(dom.window.document.body.textContent!, /Changed tracked files/); assert.match(dom.window.document.body.textContent!, /Command checks do not measure gameplay or visual quality/); assert.match(dom.window.document.body.textContent!, /Landed: None/); assert.ok(![...dom.window.document.querySelectorAll("button")].some(node => node.textContent === "Land exact checked integration")); view.dispose(); dom.window.close();
});

test("New build requires fresh acceptance and a new operation identity for unchanged settings", async t => {
  const dom = new JSDOM("<!doctype html><body></body>"); Object.assign(globalThis, { document: dom.window.document });
  const starts: { operationId: string }[] = []; let run: Run | undefined;
  const view = new ExecutionView(dom.window.document.body, { connect: async () => {}, call: async (method, params) => {
    if (method === "run.start") {
      starts.push(params as { operationId: string });
      run = { id: `run-${starts.length}`, revision: 1, phase: "closed", message: "Retained closed build", workedMs: 1, request: params as Run["request"], root: { canonical: "/game" }, originHead: "a".repeat(40), originBranch: "refs/heads/main", tasks: [], evidence: [], events: [], omittedEvents: 0 };
    }
    return { ok: true, value: method === "run.list" ? [] : run };
  } });
  t.after(() => { view.dispose(); dom.window.close(); }); await view.start();
  const button = (name: string) => [...dom.window.document.querySelectorAll("button")].find(node => node.textContent === name)!;
  const fill = (label: string, value: string) => { const input = [...dom.window.document.querySelectorAll("label")].find(node => node.textContent === label)!.querySelector("input,textarea")! as HTMLInputElement; input.value = value; input.dispatchEvent(new dom.window.Event("input")); };
  const accept = () => { const input = dom.window.document.querySelector<HTMLInputElement>("input[data-build-accept]")!; input.checked = true; input.dispatchEvent(new dom.window.Event("change")); };
  fill("Build title", "Improve movement"); fill("Owner request", "Implement movement"); fill("Checks: executable and explicit arguments (JSON)", '[{"id":"smoke","title":"Project smoke","program":"godot","args":[],"timeoutMs":1000}]');
  accept(); button("Accept and start lead planning").click(); await new Promise(resolve => setTimeout(resolve, 0));
  assert.equal(starts.length, 1); button("New build").click(); await new Promise(resolve => setTimeout(resolve, 0));
  assert.equal(button("Accept and start lead planning").disabled, true); assert.equal(dom.window.document.querySelector<HTMLInputElement>("input[data-build-accept]")!.checked, false);
  accept(); button("Accept and start lead planning").click(); await new Promise(resolve => setTimeout(resolve, 0));
  assert.equal(starts.length, 2); assert.notEqual(starts[0].operationId, starts[1].operationId);
});

test("landing handoff renders exact parents, blocks Resume until acceptance, and never relabels old checks", async t => {
  const dom = new JSDOM("<!doctype html><body></body>"); Object.assign(globalThis, { document: dom.window.document });
  const calls: string[] = [], source = "b".repeat(40), destination = "c".repeat(40);
  const run: Run = { id: "run", revision: 3, phase: "paused", message: "Retained landing repair", workedMs: 2500,
    request: { title: "Movement", prompt: "Required movement", vendor: "codex", totalMs: 60000, wrapMs: 10000, parallelWorkers: 2, mode: "goal", automaticLanding: true, checks: [] },
    root: { canonical: "/game" }, originHead: "a".repeat(40), originBranch: "refs/heads/main", tasks: [], evidence: [], events: [], omittedEvents: 0,
    landingRepairs: [{ operationId: "repair-operation", source, destination, destinationBranch: "refs/heads/main", stage: "prepared", thread: { worktree: "/retained/landing-repair", phase: "ready" } }] };
  const view = new ExecutionView(dom.window.document.body, { connect: async () => {}, call: async method => {
    calls.push(method);
    if (method === "run.acceptRepair") { run.revision++; run.landingRepairs![0].stage = "accepted"; run.landingRepairs![0].result = "d".repeat(40); }
    return { ok: true, value: method === "run.list" ? [{ id: "run", title: "Movement", phase: run.phase }] : structuredClone(run) };
  } });
  t.after(() => { view.dispose(); dom.window.close(); }); await view.start();
  const button = (name: string) => [...dom.window.document.querySelectorAll("button")].find(node => node.textContent === name);
  button("Movement · paused")!.click(); await new Promise(resolve => setTimeout(resolve, 0));
  assert.match(dom.window.document.body.textContent!, new RegExp(`Checked build: ${source}`));
  assert.match(dom.window.document.body.textContent!, new RegExp(`Newer project: ${destination}`));
  assert.match(dom.window.document.body.textContent!, /\/retained\/landing-repair/);
  assert.match(dom.window.document.body.textContent!, /merged revision is unchecked/);
  assert.equal(button("Resume with a fresh lead"), undefined);
  assert.ok(button("Recover clean pause from old runtime"), "pending repair must still permit explicit old-runtime custody reconciliation");
  assert.equal(button("Land exact checked integration"), undefined);
  button("Accept exact committed landing repair")!.click(); await new Promise(resolve => setTimeout(resolve, 0));
  assert.equal(calls.filter(method => method === "run.acceptRepair").length, 1);
  assert.ok(button("Resume with a fresh lead"));
  assert.equal(button("Land exact checked integration"), undefined);
  assert.match(dom.window.document.body.textContent!, /Earlier checks apply to their recorded commits only/);
});

test("polling preserves the proof form caret and cannot roll back a completed refresh",async t=>{
 const {report}=await import("./proof-fixture.js");const proof=report();
 const dom=new JSDOM("<!doctype html><body></body>");Object.assign(globalThis,{document:dom.window.document,Option:dom.window.Option});
 let current:Run={id:proof.runId,revision:1,phase:"closed",message:"Initial revision",workedMs:0,request:{title:"Movement",prompt:"Movement",vendor:"codex",totalMs:60000,wrapMs:10000,parallelWorkers:1,mode:"goal",automaticLanding:false,checks:[]},root:{canonical:"/game"},originHead:"a".repeat(40),originBranch:"refs/heads/main",tasks:[],evidence:[],events:[],omittedEvents:0};
 let delayed:Promise<Run>|undefined;
 const view=new ExecutionView(document.body,{connect:async()=>{},call:async method=>({ok:true,value:method==="run.list"?[{id:current.id,title:"Movement",phase:"closed"}]:method==="run.read"?delayed?await delayed:current:method==="proof.read"?{...proof,revision:current.revision}:null})});
 t.after(()=>{view.dispose();dom.window.close();});await view.start();
 const button=(label:string)=>[...document.querySelectorAll("button")].find(node=>node.textContent===label)!;
 button("Movement · closed").click();for(let i=0;i<100&&!document.querySelector('[data-proof-focus="model"]');i++)await new Promise(resolve=>setTimeout(resolve,5));
 const field=document.querySelector<HTMLInputElement>('[data-proof-focus="model"]')!;field.value="claude-model";field.dispatchEvent(new dom.window.Event("input"));field.focus();field.setSelectionRange(3,7);
 await (view as unknown as {pollRun():Promise<void>}).pollRun();
 const restored=document.querySelector<HTMLInputElement>('[data-proof-focus="model"]')!;assert.equal(document.activeElement,restored);assert.equal(restored.value,"claude-model");assert.equal(restored.selectionStart,3);assert.equal(restored.selectionEnd,7);
 let release!:(run:Run)=>void;delayed=new Promise(resolve=>{release=resolve;});const old=current;const pending=(view as unknown as {pollRun():Promise<void>}).pollRun();delayed=undefined;current={...current,revision:2,message:"New current revision"};button("Refresh").click();for(let i=0;i<100&&!document.body.textContent!.includes("New current revision");i++)await new Promise(resolve=>setTimeout(resolve,5));release(old);await pending;
 assert.match(document.body.textContent!,/New current revision/);assert.doesNotMatch(document.body.textContent!,/Initial revision/);
});
