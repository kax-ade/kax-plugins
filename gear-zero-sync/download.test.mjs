import assert from "node:assert/strict";
import { test } from "node:test";
import { JSDOM } from "jsdom";
import { SyncView } from "../gear-zero-shared/view.ts";

const server = "https://zero-staging.alayalab.ai";
const games = [
  { gameId: "game_native123", title: "鱼塘小馆", engine: "godot", updatedAt: "2026-09-08T00:00:00Z", hasSource: true, busy: false },
  { gameId: "game_busy", title: "Busy Cube", engine: "threejs", updatedAt: "2026-09-08T00:00:00Z", hasSource: true, busy: true },
  { gameId: "game_empty", title: "Empty", engine: "godot", updatedAt: "2026-09-08T00:00:00Z", hasSource: false, busy: false },
];
const tick = () => new Promise(resolve => setTimeout(resolve, 25));
async function setup(t, respond = () => undefined) {
  const dom = new JSDOM("<html lang='zh-CN'><body></body></html>");
  const document = dom.window.document, calls = [];
  let state = { projectId: "root", title: "Workspace", server, configured: false, phase: "idle", build: { kind: "static", outputDir: "." }, conflicts: [], log: [] };
  const view = new SyncView(document.body, { connect: async () => {}, dispose() {}, async call(method, params) {
    calls.push({ method, params });
    const custom = respond(method, params); if (custom !== undefined) return custom;
    if (method === "games.list") return { ok: true, value: { items: games, server, accountId: "owner" } };
    if (method === "status") return { ok: true, value: { server, accountId: "owner", connected: true, name: "Tester" } };
    if (method === "project.directories") return { ok: true, value: { directories: params.path === "." ? ["games"] : [] } };
    if (method === "project.inspect" && params.project === ".") return { ok: false, error: { message: "项目超过上传文件或大小上限。" } };
    if (method === "task.start" && params.action === "download") state = { ...state, projectId: "download", title: "鱼塘小馆", action: "download", phase: "downloading", binding: { gameId: params.gameId, roomPath: "/coop/native" } };
    return { ok: true, value: { state: structuredClone(state), active: state.phase === "downloading", files: [] } };
  } });
  t.after(() => { view.dispose(); dom.window.close(); });
  await view.start();
  const el = id => document.getElementById(id);
  const click = async id => { el(id).click(); await tick(); };
  const change = (id, value, event = "change") => { el(id).value = value; el(id).dispatchEvent(new dom.window.Event(event)); };
  return { view, el, click, change, calls, complete() { state = { ...state, phase: "ready", head: "a".repeat(40), build: { kind: "godot", outputDir: "build" } }; } };
}

test("cloud selection works despite oversized workspace and downloads into a new child", async t => {
  const { el, click, change, calls, complete } = await setup(t, method => method === "status" ? { ok: true, value: { server, accountId: "owner", connected: true, selectedProject: "games" } } : undefined);
  await click("cloud-open"); assert.equal(el("cloud-games").options.length, 3);
  change("cloud-search", "鱼塘", "input"); assert.equal(el("cloud-games").options.length, 1);
  change("cloud-games", "game_native123"); assert.equal(el("cloud-name").value, "鱼塘小馆-ative123");
  assert.equal(el("cloud-parent"), null);
  assert.equal(el("cloud-browse"), null);
  assert.equal(el("workspace-choose").hidden, false);
  change("cloud-name", "my-local-game"); await click("cloud-download");
  assert.deepEqual(calls.find(c => c.method === "task.start").params, { project: "games/my-local-game", action: "download", gameId: "game_native123", server, environment: server, accountId: "owner" });
  assert.equal(el("project").value, "games/my-local-game"); assert.equal(el("upload").disabled, true);
  complete(); await new Promise(resolve => setTimeout(resolve, 1600));
  assert.doesNotMatch(el("notice").textContent, /正在下载/);
  assert.equal(el("local-sync-result").hidden, false);
  assert.match(el("kind-label").textContent, /Godot/);
  assert.equal(el("kind"), null); assert.equal(el("output"), null);
  assert.equal(el("configure").disabled, true); assert.equal(el("upload").disabled, true);
  assert.equal(calls.some(c => c.method === "project.inspect"), false, "downloads never inspect an upload manifest");
  assert.equal(calls.some(c => ["publish", "project.configure"].includes(c.method)), false);
});

test("busy and sourceless games are visible with reasons and cannot download", async t => {
  const { el, click, change } = await setup(t); await click("cloud-open");
  for (const id of ["game_busy", "game_empty"]) {
    change("cloud-games", id); assert.equal(el("cloud-download").disabled, true); assert.ok(el("cloud-detail").textContent);
  }
});

test("empty and failed lists have distinct states and support retry", async t => {
  for (const result of [{ ok: true, value: { items: [], server, accountId: "owner" } }, { ok: false, error: { message: "网络无法连接" } }]) {
    const { el, click } = await setup(t, method => method === "games.list" ? result : undefined);
    await click("cloud-open"); assert.match(el("cloud-status").textContent, result.ok ? /没有可编辑/ : /网络无法连接/);
    assert.equal(el("cloud-download").disabled, true); assert.equal(el("cloud-refresh").disabled, false);
  }
});

test("late lists are discarded after logout or closing the picker", async t => {
  for (const action of ["logout", "cloud-close"]) {
    let finish; const pending = new Promise(resolve => { finish = resolve; });
    const { el, click } = await setup(t, method => method === "games.list" ? pending : undefined);
    await click("cloud-open"); await click(action);
    finish({ ok: true, value: { items: games, server, accountId: "owner" } }); await tick();
    assert.equal(el("cloud-games").options.length, 0); assert.equal(el("cloud-download").disabled, true);
  }
});

test("account or environment changes reject old lists", async t => {
  for (const identity of [{ server, accountId: "other" }, { server: "https://zero.alayalab.ai", accountId: "owner" }]) {
    const { el, click } = await setup(t, method => method === "games.list" ? { ok: true, value: { items: games, ...identity } } : undefined);
    await click("cloud-open"); assert.equal(el("cloud-games").options.length, 0);
    assert.match(el("cloud-status").textContent, /账号或环境已变化/);
  }
});

test("directory collision preserves the current project and chosen folder name", async t => {
  const { el, click, change } = await setup(t, method => method === "task.start" ? { ok: false, error: { message: "目标目录已存在" } } : undefined);
  await click("cloud-open"); change("cloud-games", "game_native123"); change("cloud-name", "custom-folder"); await click("cloud-download");
  assert.equal(el("project").value, "."); assert.equal(el("cloud-name").value, "custom-folder");
  assert.match(el("notice").textContent, /已存在/); assert.equal(el("cloud-download").disabled, false);
});

test("an account switched in another view invalidates an already visible list", async t => {
  let switched = false;
  const { view, el, click } = await setup(t, method => method === "status" && switched ? { ok: true, value: { server, accountId: "other", name: "Other", connected: true } } : undefined);
  await click("cloud-open"); assert.equal(el("cloud-games").options.length, 3);
  switched = true; await view.checkCloudIdentity();
  assert.equal(el("cloud-games").options.length, 0); assert.equal(el("cloud-download").disabled, true);
  assert.match(el("account").textContent, /Other/);
});

test("device approval clears games opened while sign-in was pending", async t => {
  const { view, el, click } = await setup(t, method => method === "auth.poll" ? { ok: true, value: { name: "Other" } } : undefined);
  await click("cloud-open"); assert.equal(el("cloud-games").options.length, 3);
  view.pollAuth(); await new Promise(resolve => setTimeout(resolve, 3100));
  assert.equal(el("cloud-games").options.length, 0); assert.equal(el("cloud-download").disabled, true);
});

test("downloads directly into the selected directory without a child name", async t => {
  const { el, click, change, calls } = await setup(t, method => method === "status" ? { ok: true, value: { server, accountId: "owner", connected: true, selectedProject: "games", emptyDirectoryDownload: true } } : undefined);
  await click("cloud-open"); change("cloud-games", "game_native123");
  assert.equal(el("cloud-new").checked, true);
  await click("cloud-current");
  assert.equal(el("cloud-name-wrap").hidden, true);
  change("cloud-name", "");
  assert.match(el("cloud-target").textContent, /games/);
  await click("cloud-download");
  assert.deepEqual(calls.find(c => c.method === "task.start").params, { project: "games", action: "download", existing: true, gameId: "game_native123", server, environment: server, accountId: "owner" });
});

test("older daemons cannot enable direct downloads", async t => {
  const { el, click, change, calls } = await setup(t);
  await click("cloud-open"); change("cloud-games", "game_native123");
  assert.equal(el("cloud-current").disabled, true);
  assert.match(el("cloud-location-hint").textContent, /更新 Gear Cadre/);
  el("cloud-current").checked = true;
  await click("cloud-download");
  assert.equal(calls.some(c => c.method === "task.start"), false);
});

test("nonempty direct targets retain the selection and offer no overwrite", async t => {
  const { el, click, change, calls } = await setup(t, method => method === "status" ? { ok: true, value: { server, accountId: "owner", connected: true, emptyDirectoryDownload: true } } : method === "task.start" ? { ok: false, error: { message: "此目录不是空目录，请选择空目录或新建子目录。" } } : undefined);
  await click("cloud-open"); change("cloud-games", "game_native123"); await click("cloud-current");
  await click("cloud-download");
  assert.match(el("notice").textContent, /不是空目录/);
  assert.equal(el("cloud-current").checked, true);
  assert.equal(el("cloud-games").value, "game_native123");
  assert.equal(el("overwrite-review").hidden, true);
  assert.equal(calls.filter(c => c.method === "task.start").length, 1);
});

test("download location starts at the current project and previews changes", async t => {
  const { el, click, change } = await setup(t, method => method === "status" ? { ok: true, value: { server, accountId: "owner", connected: true, selectedProject: "games", emptyDirectoryDownload: true } } : undefined);
  await click("cloud-open");
  assert.equal(el("cloud-parent"), null);
  change("cloud-games", "game_native123"); change("cloud-name", "my-game", "input");
  assert.match(el("cloud-target").textContent, /games\/my-game/);
  await click("cloud-current"); assert.match(el("cloud-target").textContent, /games$/);
  await click("cloud-new"); assert.equal(el("cloud-name").value, "my-game");
});

test("direct download rechecks a daemon capability that disappeared after opening", async t => {
  let supported = true;
  const { el, click, change, calls } = await setup(t, method => method === "status" ? { ok: true, value: { server, accountId: "owner", connected: true, emptyDirectoryDownload: supported } } : undefined);
  await click("cloud-open"); change("cloud-games", "game_native123"); await click("cloud-current");
  supported = false;
  await click("cloud-download");
  assert.equal(calls.some(c => c.method === "task.start"), false);
  assert.match(el("notice").textContent, /更新 Gear Cadre/);
  assert.equal(el("cloud-current").disabled, true);
  assert.equal(el("cloud-download").disabled, true);
  assert.match(el("cloud-location-hint").textContent, /更新 Gear Cadre/);
});

test("home and download are independent of a missing local upload folder", async t => {
  const { el, calls, click, change } = await setup(t, method => ["task.poll", "project.inspect"].includes(method)
    ? { ok: false, error: { code: "PROJECT_IO", message: "No such file or directory (os error 2)" } } : undefined);
  assert.deepEqual(calls.map(c => c.method), ["status"]);
  assert.equal(el("notice").textContent, "");
  await click("upload-open");
  assert.match(el("project-error").textContent, /重新选择目录/);
  assert.equal(el("upload").disabled, true);
  assert.equal(el("workspace-choose").disabled, false);
  const before = calls.length;
  await click("cloud-open");
  assert.equal(el("notice").textContent, "");
  assert.equal(el("project-error").textContent, "");
  change("cloud-games", "game_native123");
  assert.equal(el("cloud-download").disabled, true);
  assert.match(el("cloud-location-hint").textContent, /下载目录不存在/);
  await new Promise(resolve => setTimeout(resolve, 1600));
  assert.equal(calls.slice(before).some(c => c.method === "project.inspect"), false);
  assert.equal(calls.slice(before).filter(c => c.method === "task.poll").length, 1);
  await click("workspace-choose");
  assert.equal(calls.find(c => c.method === "workspace.choose").params.flow, "download");
});


test("download restores a bound interrupted task without visiting upload", async t => {
  const state = { projectId: "root", title: "Pond", server, configured: true, phase: "interrupted", action: "pull", operation: "pull-1", head: "old", binding: { gameId: "game_native123", title: "Pond", roomPath: "/coop/pond" }, build: { kind: "static", outputDir: "." }, conflicts: [], log: [] };
  const { el, calls, click } = await setup(t, method => method === "task.poll" ? { ok: true, value: { state, active: false } } : undefined);
  await click("cloud-open");
  assert.equal(el("download-update").hidden, false);
  assert.equal(el("resume").hidden, false);
  assert.equal(el("sync-operations").hidden, false);
  assert.equal(calls.some(c => c.method === "project.inspect"), false);
  await click("pull");
  assert.equal(el("overwrite-review").hidden, false);
  assert.equal(el("cloud-close").disabled, true);
  await click("cloud-close");
  assert.equal(el("overwrite-review").hidden, false);
  await click("overwrite-cancel");
  assert.equal(el("cloud-close").disabled, false);
});

test("back stays unavailable while starting a download", async t => {
  let finish;
  const pending = new Promise(resolve => { finish = resolve; });
  const { el, click, change } = await setup(t, method => method === "task.start" ? pending : undefined);
  await click("cloud-open"); change("cloud-games", "game_native123"); await click("cloud-download");
  assert.equal(el("cloud-close").disabled, true);
  await click("cloud-close");
  assert.equal(el("cloud-picker").hidden, false);
  finish({ ok: false, error: { message: "retry" } }); await tick();
  assert.equal(el("cloud-close").disabled, false);
});


test("a folder picker handoff opens download in the selected repository subfolder", async t => {
  const { el, calls, click, change } = await setup(t, method => method === "status" ? { ok: true, value: { server, accountId: "owner", connected: true, selectedProject: "games/pond", selectedFlow: "download", flowRequest: 1, workspacePath: "/repo" } } : undefined);
  assert.equal(el("cloud-parent"), null);
  assert.match(el("cloud-target").textContent, /\/repo\/games\/pond/);
  assert.equal(calls.some(c => c.method === "project.inspect"), false);
  change("cloud-games", "game_native123"); change("cloud-name", "chosen-game", "input");
  await click("cloud-download");
  assert.equal(calls.find(c => c.method === "task.start").params.project, "games/pond/chosen-game");
});


test("switching download environment restores its local task without inspecting source", async t => {
  const { view, el, click, calls } = await setup(t, (method, params) => {
    const environment = params.environment || server;
    if (method === "status") return { ok: true, value: { server: environment, accountId: "owner", connected: true, environmentSelection: true } };
    if (method === "task.poll") return { ok: true, value: { environmentSelection: true, active: false, state: { projectId: "root", title: "Pond", server: environment, configured: true, phase: "interrupted", action: "pull", operation: "pull-1", head: "old", binding: { gameId: "game_native123", title: "Pond", roomPath: "/coop/pond" }, build: { kind: "static", outputDir: "." }, conflicts: [], log: [] } } };
  });
  await click("cloud-open");
  await view.switchEnvironment("https://zero.alayalab.ai");
  assert.equal(el("resume").hidden, false);
  assert.equal(el("download-update").hidden, false);
  assert.equal(calls.some(c => c.method === "project.inspect"), false);
  assert.ok(calls.some(c => c.method === "task.poll" && c.params.environment === "https://zero.alayalab.ai"));
});


for (const resultOperation of [undefined, "old-download"]) test(`download handoff distinguishes directory choice from result ${resultOperation}`, async t => {
  const state = { projectId: "root", title: "Pond", server, configured: true, phase: "ready", action: "download", operation: "old-download", head: "old", binding: { gameId: "game_native123", roomPath: "/coop/pond" }, build: { kind: "static", outputDir: "." }, conflicts: [], log: [] };
  const { el, calls } = await setup(t, method => {
    if (method === "status") return { ok: true, value: { server, accountId: "owner", connected: true, selectedProject: "pond", selectedFlow: "download", flowRequest: 1, resultOperation } };
    if (method === "task.poll") return { ok: true, value: { state, active: false } };
  });
  assert.equal(el("cloud-picker").hidden, !!resultOperation);
  assert.equal(el("cloud-open").getAttribute("aria-expanded"), String(!resultOperation));
  const ackIndex = calls.findIndex(c => c.method === "flow.ack");
  assert.ok(ackIndex >= 0, "the view acknowledges navigation");
  assert.ok(ackIndex < calls.findIndex(c => c.method === "task.poll"), "acknowledge before touching local files");
});


test("an empty selected project still downloads below the workspace root", async t => {
  const { click, change, calls } = await setup(t, method => method === "status" ? { ok: true, value: { server, accountId: "owner", connected: true, selectedProject: "" } } : undefined);
  await click("cloud-open"); change("cloud-games", "game_native123"); change("cloud-name", "chosen-game");
  await click("cloud-download");
  assert.equal(calls.find(c => c.method === "task.start").params.project, "chosen-game");
});
