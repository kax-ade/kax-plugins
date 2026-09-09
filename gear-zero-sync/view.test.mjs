import assert from "node:assert/strict";
import { test } from "node:test";
import { JSDOM } from "jsdom";
import { SyncView } from "./view.ts";

const tick = () => new Promise(resolve => setTimeout(resolve, 20));

test("source preparation shows elapsed time without claiming files are uploaded", async t => {
  const now = Date.now();
  t.mock.method(Date, "now", () => now);
  const { document, view, state } = await setup(t, { phase: "downloading", action: "pull",
    sourceRequest: { stage: "snapshot", startedAt: Date.now() - 35000, elapsedMs: null, errorCode: null } });
  view.render(state, true);
  assert.equal(document.querySelector("#progress-card").hidden, false);
  assert.match(document.querySelector("#phase").textContent, /正在准备云端源码/);
  assert.match(document.querySelector("#progress-timing").textContent, /已用时 0 分 35 秒/);
  assert.match(document.querySelector("#progress-hint").textContent, /云端准备较慢/);
  assert.equal(document.querySelector("#sync-progress").hasAttribute("value"), false);
  assert.equal(document.querySelector(".sync-steps").hidden, true);
  assert.equal(document.querySelector("#cancel").hidden, false);
  assert.equal(document.querySelector("#cancel").disabled, false);
  assert.doesNotMatch(document.querySelector("#upload-summary").textContent, /正在上传|已上传/);
});

for (const phase of ["idle", "ready", "interrupted", "snapshot", "downloading", "scope"]) test(`metadata preparation is visible during ${phase}`, async t => {
  const { document, view, state } = await setup(t, { phase, action: "download",
    sourceRequest: { stage: "metadata", startedAt: Date.now(), elapsedMs: null, errorCode: null } });
  view.render(state, true);
  assert.equal(document.querySelector("#progress-card").hidden, false);
  assert.match(document.querySelector("#phase").textContent, /正在准备云端源码/);
  assert.equal(document.querySelector("#sync-progress").hasAttribute("value"), false);
  assert.equal(document.querySelector("#cancel").disabled, false);
  assert.doesNotMatch(document.querySelector("#upload-summary").textContent, /合并/);
});

test("source timeout diagnostics preserve the request category and stop the activity", async t => {
  const { document } = await setup(t, { phase: "interrupted", action: "upload",
    error: "读取云端源码超过 120 秒，可继续重试。",
    sourceRequest: { stage: "metadata", startedAt: Date.now() - 120000, elapsedMs: 120001, errorCode: "SOURCE_TIMEOUT" } });
  assert.equal(document.querySelector("#progress-card").hidden, true);
  assert.equal(document.querySelector("#resume").hidden, false);
  document.querySelector("#diagnostics").click(); await tick();
  const diagnostic = JSON.parse(document.querySelector("#diagnostic-info").textContent);
  assert.equal(diagnostic.sourceRequest.stage, "metadata");
  assert.equal(diagnostic.sourceRequest.elapsedMs, 120001);
  assert.equal(diagnostic.sourceRequest.errorCode, "SOURCE_TIMEOUT");
});

test("scope review keeps migration explicit and confirms the displayed revision", async t => {
  const scope = { revision: "scope-one", rules: { files: { ".gitignore": "artifacts/\n" } }, local: { files: { ".gitignore": "artifacts/\n" } }, cloud: { files: {} }, conflict: false, ruleConflicts: [], confirmed: false, excludedPaths: ["artifacts/<img src=x>.webm"], addedPaths: ["assets/reentered.png"] };
  const { document, calls } = await setup(t, { phase: "scope", scope });
  assert.equal(document.querySelector("#scope-review").hidden, false);
  assert.equal(document.querySelector("#upload").disabled, true);
  assert.equal(document.querySelector("#cancel").disabled, false);
  assert.equal(document.querySelector("#resume").disabled, true);
  assert.match(document.querySelector("#scope-summary").textContent, /1 个文件退出同步/);
  assert.equal(document.querySelectorAll("#scope-paths img").length, 0);
  assert.equal(calls.some(c => c.method === "scope.confirm"), false);
  document.querySelector("#scope-confirm").click(); await tick();
  const { project, revision } = calls.find(c => c.method === "scope.confirm").params;
  assert.deepEqual({ project, revision }, { project: ".", revision: "scope-one" });
  assert.equal(calls.some(c => c.method === "task.start" && c.params.action === "resume"), true);
});

test("rule conflict selection does not confirm scope or resume the operation", async t => {
  const scope = { revision: "conflict-one", rules: { files: { ".gitignore": "artifacts/" } }, local: { files: { ".gitignore": "artifacts/" } }, cloud: { files: { ".gitignore": "captures/" } }, conflict: true, ruleConflicts: [".gitignore"], confirmed: false, excludedPaths: [], addedPaths: [] };
  const { document, calls } = await setup(t, { phase: "scope", scope });
  assert.equal(document.querySelector("#scope-confirm").hidden, true);
  assert.match(document.querySelector("#scope-diff").textContent, /captures/);
  document.querySelector("#scope-cloud").click(); await tick();
  assert.equal(calls.find(c => c.method === "scope.confirm").params.choice, "cloud");
  assert.equal(calls.some(c => c.method === "task.start"), false);
});

test("accepted manual rules remain editable before final scope confirmation", async t => {
  const scope = { revision: "edited", rules: { files: { ".gitignore": "accepted.tmp\n" } }, local: { files: { ".gitignore": "old.tmp\n" } }, cloud: { files: {} }, conflict: false, ruleConflicts: [], confirmed: false, excludedPaths: [], addedPaths: [] };
  const { document, calls, view } = await setup(t, { phase: "scope", scope });
  assert.equal(document.querySelector("#scope-conflict").hidden, false);
  assert.equal(document.querySelector("#scope-editor").value, "accepted.tmp\n");
  document.querySelector("#scope-editor").value = "corrected.tmp\n";
  document.querySelector("#scope-manual").click(); await tick();
  const call = calls.find(c => c.method === "scope.confirm");
  assert.equal(call.params.path, ".gitignore");
  assert.equal(call.params.content, "corrected.tmp\n");
  assert.equal(calls.some(c => c.method === "task.start"), false);
});

test("source check failure remains visible in the file summary", async t => {
  const { document } = await setup(t, {}, 0, method => method === "project.inspect" ? { ok: false, error: { message: "总大小超限：513 MiB，上限 512 MiB。" } } : undefined);
  assert.match(document.querySelector("#file-summary").textContent, /513 MiB/);
  assert.equal(document.querySelector("#files").children.length, 0);
});

test("finalizing distinguishes completed upload, real cloud progress and last successful check", async t => {
  const now = Date.now();
  const { document } = await setup(t, { phase: "finalizing", serverJob: "job", phaseStartedAt: now - 83000,
    lastCheckedAt: now - 3000, serverStatus: "committing",
    uploadProgress: { completedFiles: 692, totalFiles: 692, completedBytes: 2000, totalBytes: 2000 },
    progress: { stage: "validating", completedFiles: 428, totalFiles: 692, completedBytes: 1000, totalBytes: 2000,
      startedAt: new Date(now - 83000).toISOString(), stageStartedAt: new Date(now - 80000).toISOString(), updatedAt: new Date(now - 3000).toISOString() } });
  assert.match(document.querySelector("#upload-summary").textContent, /692\/692/);
  assert.match(document.querySelector("#progress-detail").textContent, /428\/692/);
  assert.equal(document.querySelector("#sync-progress").value, 428);
  assert.doesNotMatch(document.querySelector("#version").textContent, /尚未上传/);
  assert.match(document.querySelector("#progress-timing").textContent, /查询成功/);
  assert.equal(document.querySelector("#cancel").hidden, true);
  assert.equal(document.querySelector("#recover").hidden, true);
  assert.equal(document.querySelector("#task-log").open, false);
});

test("old server shows honest indeterminate progress and a slow task is not called failed", async t => {
  const { document } = await setup(t, { phase: "finalizing", serverJob: "job", phaseStartedAt: Date.now() - 310000 });
  assert.equal(document.querySelector("#sync-progress").hasAttribute("value"), false);
  assert.match(document.querySelector("#progress-hint").textContent, /处理时间较长/);
  assert.equal(document.querySelector("#diagnostics").hidden, false);
  assert.doesNotMatch(document.querySelector("#phase").textContent, /失败/);
});

test("source saving displays its own verified file totals", async t => {
  const now = new Date().toISOString();
  const { document } = await setup(t, { phase: "finalizing", serverJob: "job", serverStatus: "committing",
    progress: { stage: "saving_source", completedFiles: 428, totalFiles: 697, completedBytes: 1000, totalBytes: 2000,
      startedAt: now, stageStartedAt: now, updatedAt: now } });
  assert.match(document.querySelector("#progress-detail").textContent, /428\/697/);
  assert.equal(document.querySelector("#sync-progress").value, 428);
  assert.equal(document.querySelector("#sync-progress").max, 697);
});

test("completed upload stays uploaded after a server validation failure", async t => {
  const { document } = await setup(t, { phase: "interrupted", serverStatus: "failed", serverJob: "job",
    uploadProgress: { completedFiles: 692, totalFiles: 692, completedBytes: 2000, totalBytes: 2000 } });
  assert.equal(document.querySelector("#version").textContent, "文件已上传");
  assert.equal(document.querySelector("#upload").textContent, "重新上传");
  assert.equal(document.querySelector("#upload").disabled, false);
});

test("a long upload with recent file progress is not described as stalled", async t => {
  const { document } = await setup(t, { phase: "uploading", phaseStartedAt: Date.now() - 310000,
    uploadUpdatedAt: Date.now() - 2000,
    uploadProgress: { completedFiles: 428, totalFiles: 692, completedBytes: 1000, totalBytes: 2000 } });
  assert.doesNotMatch(document.querySelector("#progress-hint").textContent, /尚未收到新的进度/);
});

test("cancel remains available until the server accepts completion", async t => {
  const { document } = await setup(t, { phase: "finalizing", serverStatus: "uploading", serverJob: "job", head: "old-base" });
  assert.equal(document.querySelector("#cancel").hidden, false);
  assert.equal(document.querySelector("#cancel").disabled, false);
  assert.match(document.querySelector("#version").textContent, /上次同步版本/);
});

test("local work interrupted by a restart asks to continue instead of promising background completion", async t => {
  for (const phase of ["uploading", "applying", "binding", "finalizing"]) {
    const { document } = await setup(t, { phase });
    assert.match(document.querySelector("#phase").textContent, /等待继续/);
    assert.match(document.querySelector("#progress-hint").textContent, /继续/);
    assert.doesNotMatch(document.querySelector("#progress-hint").textContent, /完成后会/);
    assert.equal(document.querySelector("#sync-progress").hidden, true);
  }
});

test("cloud ready with unfinished local writeback is not reported as complete", async t => {
  const { document } = await setup(t, { phase: "interrupted", serverStatus: "ready", localApplyStatus: "pending",
    binding: { gameId: "game", roomPath: "/coop/game", versionId: "new-version", head: "new-cloud-head" },
    head: "old-base", recoveryRequired: true });
  assert.match(document.querySelector("#phase").textContent, /私有版本已就绪.*本地同步待完成/);
  assert.match(document.querySelector("#version").textContent, /new-cloud/);
  assert.equal(document.querySelector("#recover").hidden, false);
  assert.equal(document.querySelector("#open-result").hidden, false);
});

const chinese = { presentation: { title: "鱼塘小馆", language: "zh", description: "钓鱼、做菜。", localizedTitles: { en: "Old name", zh: "旧中文" } } };
const translated = { zh: "鱼塘小馆", en: "Pond Kitchen", "zh-Hant": "魚塘小館", ja: "池の食堂", ko: "연못 식당", es: "Cocina del estanque" };

test("renders the entire source manifest from a binary JSON reply", async t => {
  const files = Array.from({ length: 1000 }, (_, i) => ({ path: `artifacts/猫咪/${"a".repeat(80)}/${i}.png`, size: 1024 }));
  const { document } = await setup(t, chinese, 0, method => method === "project.inspect"
    ? { encoding: "json", bytes: new TextEncoder().encode(JSON.stringify({ ok: true, value: { files } })).buffer }
    : undefined);
  assert.match(document.querySelector("#file-summary").textContent, /1000 个源码文件/);
  assert.equal(document.querySelectorAll("#files li").length, 1000);
  assert.match(document.querySelector("#files li:last-child").textContent, /999\.png/);
  assert.equal(document.querySelector("#notice").textContent, "");
});

test("generates from the official Chinese title and saves editable translations only on configure", async t => {
  const { document, calls } = await setup(t, chinese, 0, method => method === "presentation.localize" ? { ok: true, value: { localizedTitles: translated } } : undefined);
  const zh = document.querySelector('[data-language="zh"]');
  assert.equal(zh.value, "鱼塘小馆");
  assert.equal(zh.readOnly, true);
  document.querySelector("#localize").click(); await tick();
  assert.deepEqual(calls.find(c => c.method === "presentation.localize").params, { project: ".", title: "鱼塘小馆", description: "钓鱼、做菜。" });
  for (const [language, title] of Object.entries(translated)) assert.equal(document.querySelector(`[data-language="${language}"]`).value, title);
  assert.equal(calls.some(c => ["project.configure", "task.start", "publish"].includes(c.method)), false);
  document.querySelector('[data-language="en"]').value = "My Kitchen";
  document.querySelector("#configure").click(); await tick();
  assert.equal(calls.find(c => c.method === "project.configure").params.presentation.localizedTitles.en, "My Kitchen");
});

test("generation locks editing and uploads and ignores repeat clicks", async t => {
  let finish;
  const { document, calls } = await setup(t, chinese, 0, method => method === "presentation.localize" ? new Promise(resolve => { finish = resolve; }) : undefined);
  document.querySelector("#localize").click(); await tick();
  for (const id of ["localize", "title", "language", "description", "configure", "upload"]) assert.equal(document.querySelector(`#${id}`).disabled, true, id);
  assert.match(document.querySelector("#localize").textContent, /正在生成/);
  document.querySelector("#localize").click(); await tick();
  assert.equal(calls.filter(c => c.method === "presentation.localize").length, 1);
  finish({ ok: true, value: { localizedTitles: translated } }); await tick();
  assert.equal(document.querySelector("#title").disabled, false);
  assert.equal(document.querySelector("#localize").disabled, false);
});

test("generation requires a nonempty Chinese official name and does not request while syncing", async t => {
  const { document, calls } = await setup(t, chinese);
  const title = document.querySelector("#title"), language = document.querySelector("#language");
  title.value = " "; title.dispatchEvent(new document.defaultView.Event("input"));
  assert.equal(document.querySelector("#localize").disabled, true);
  title.value = "新游戏"; title.dispatchEvent(new document.defaultView.Event("input"));
  assert.equal(document.querySelector('[data-language="zh"]').value, "新游戏");
  language.value = "en"; language.dispatchEvent(new document.defaultView.Event("change"));
  assert.equal(document.querySelector("#localize").disabled, true);
  assert.equal(document.querySelector('[data-language="zh"]').readOnly, false);
  language.value = "zh"; language.dispatchEvent(new document.defaultView.Event("change"));
  document.querySelector("#upload").click(); await tick();
  assert.equal(document.querySelector("#localize").disabled, true);
  assert.equal(calls.some(c => c.method === "presentation.localize"), false);
});

test("failed or incomplete generation preserves every original translation", async t => {
  for (const reply of [{ ok: false, error: { message: "生成超时，请重试。" } }, { ok: true, value: { localizedTitles: { en: "Partial" } } }, { ok: true, value: { localizedTitles: { ...translated, ja: "名".repeat(41) } } }]) {
    const { document } = await setup(t, chinese, 0, method => method === "presentation.localize" ? reply : undefined);
    const before = [...document.querySelectorAll("[data-language]")].map(el => el.value);
    document.querySelector("#localize").click(); await tick();
    assert.deepEqual([...document.querySelectorAll("[data-language]")].map(el => el.value), before);
    assert.match(document.querySelector("#localize-status").textContent, /重试/);
    assert.equal(document.querySelector("#localize").disabled, false);
  }
});

test("logged-out generation asks to connect without contacting the naming endpoint", async t => {
  const { document, calls } = await setup(t, chinese, 0, method => method === "status" ? { ok: true, value: { connected: false, server: "staging" } } : undefined);
  document.querySelector("#localize").click(); await tick();
  assert.match(document.querySelector("#localize-status").textContent, /连接 Gear Zero/);
  assert.equal(calls.some(c => c.method === "presentation.localize"), false);
});

test("a response from an old project, account, or environment cannot replace names", async t => {
  for (const change of ["project", "account", "server", "logout"]) {
    let finish, accountId = "owner", server = "https://zero-staging.alayalab.ai";
    const { document, state } = await setup(t, chinese, 0, method => {
      if (method === "presentation.localize") return new Promise(resolve => { finish = resolve; });
      if (method === "status") return { ok: true, value: { connected: true, accountId, server } };
    });
    document.querySelector("#localize").click(); await tick();
    if (change === "account") accountId = "another";
    if (change === "server") server = "https://zero.alayalab.ai";
    if (change === "logout") document.querySelector("#logout").click();
    if (change === "project") {
      state.projectId = "another-project";
      document.querySelector("#project").value = "games/another";
      document.querySelector("#inspect").click();
    }
    await tick();
    finish({ ok: true, value: { localizedTitles: translated } }); await tick();
    assert.equal(document.querySelector('[data-language="en"]').value, "Old name", change);
  }
});

test("an older final identity response cannot undo an account change observed by polling", async t => {
  for (const oldReplyFirst of [true, false]) {
    let generations = 0;
    let accountId = "owner", holdStatus = false, release;
    const server = "https://zero-staging.alayalab.ai";
    const { document } = await setup(t, chinese, 0, method => {
      if (method === "games.list") return { ok: true, value: { items: [], accountId, server } };
      if (method === "presentation.localize") {
        holdStatus = ++generations === 1;
        return { ok: true, value: { localizedTitles: { ...translated, en: generations === 1 ? "First preview" : "New account preview" } } };
      }
      if (method === "status") {
        const reply = { ok: true, value: { connected: true, accountId, server } };
        if (holdStatus) { holdStatus = false; return new Promise(resolve => { release = () => resolve(reply); }); }
        return reply;
      }
    });
    document.querySelector("#cloud-open").click(); await tick();
    document.querySelector("#localize").click(); await tick();
    accountId = "another-owner";
    await new Promise(resolve => setTimeout(resolve, 1650));
    assert.match(document.querySelector("#localize-status").textContent, /账号或环境已变化/);
    assert.equal(document.querySelector('[data-language="en"]').value, "Old name");
    if (oldReplyFirst) { release(); await tick(); }
    document.querySelector("#localize").click(); await tick();
    if (!oldReplyFirst) { release(); await tick(); }
    assert.equal(generations, 2);
    assert.equal(document.querySelector('[data-language="en"]').value, "New account preview");
  }
});

test("official names and description are editable and sent with presentation", async t => {
  const { document, calls } = await setup(t, { configured: false, title: "pond-kitchen", presentation: {
    title: "鱼塘小馆", language: "zh", description: "蘑菇屋边钓鱼、做菜。", localizedTitles: { en: "Pond & Plate", zh: "鱼塘小馆" },
  } });
  assert.equal(document.querySelector("#title").value, "鱼塘小馆");
  assert.equal(document.querySelector('[data-language="en"]').value, "Pond & Plate");
  document.querySelector("#description").value = "新的玩法简介";
  document.querySelector("#configure").click(); await tick();
  assert.equal(calls.at(-1).params.presentation.description, "新的玩法简介");
  assert.equal(calls.at(-1).params.presentation.localizedTitles.en, "Pond & Plate");
  assert.equal(calls.at(-1).params.presentation.title, "鱼塘小馆");
});
async function setup(t, overrides = {}, inspectFailures = 0, respond = () => undefined) {
  const dom = new JSDOM("<!doctype html><body></body>");
  const state = { projectId: "project", title: "Little Forest", configured: true, build: { kind: "static", outputDir: "." },
    server: "https://zero-staging.alayalab.ai", phase: "idle", log: [], conflicts: [], ...overrides };
  const calls = [];
  const bridge = { async connect() {}, dispose() {}, async call(method, params) {
    calls.push({ method, params });
    const custom = respond(method, params);
    if (custom !== undefined) return await custom;
    if (method === "project.directories") return { ok: true, value: { path: params.path,
      directories: ({ ".": ["games", "empty"], games: ["鱼塘 小馆"], "games/鱼塘 小馆": [], empty: [] })[params.path] ?? [] } };
    if (method === "project.inspect" && state.phase === "ready" && inspectFailures-- > 0) throw new Error("temporary network failure");
    if (method === "status") return { ok: true, value: { server: state.server, connected: true, accountId: "owner" } };
    if (method === "task.start") return { ok: true, value: { started: true } };
    if (method === "conflict.read") return { ok: true, value: { local: "<img src=x onerror=alert(1)>", cloud: "cloud", merged: "edit here" } };
    if (method === "conflict.resolve") state.conflicts = [];
    if (method === "project.unbind") state.binding = undefined;
    return { ok: true, value: { state: structuredClone(state), files: [{ path: "<script>file</script>", size: 10 }], active: false,
      ...(method === "project.inspect" ? { localChanges: state.phase === "ready" ? 0 : 1, cloudChanged: false } : {}) } };
  } };
  const view = new SyncView(dom.window.document.body, bridge);
  t.after(() => { view.dispose(); dom.window.close(); });
  await view.start();
  return { document: dom.window.document, calls, state, view };
}

test("binding card distinguishes cloud identity from local title and clears after unbinding", async t => {
  const { document, state } = await setup(t, { title: "Local draft", binding: { gameId: "game_original", title: "<img src=x>云端原作", roomPath: "/coop/original" } });
  assert.equal(document.querySelector("#binding-status").textContent, "已关联 Gear Zero 游戏");
  assert.equal(document.querySelector("#binding-name").textContent, "<img src=x>云端原作");
  assert.equal(document.querySelector("#binding-name img"), null);
  assert.match(document.querySelector("#binding-detail").textContent, /game_original/);
  document.querySelector("#title").value = "Different upload title";
  document.querySelector("#configure").click(); await tick();
  assert.equal(document.querySelector("#binding-name").textContent, "<img src=x>云端原作");
  state.binding.title = "Cloud renamed";
  document.querySelector("#inspect").click(); await tick();
  assert.equal(document.querySelector("#binding-name").textContent, "Cloud renamed");
  document.querySelector("#unbind").click(); await tick();
  assert.equal(document.querySelector("#binding-status").textContent, "未关联 Gear Zero 游戏");
  assert.equal(document.querySelector("#binding-name").hidden, true);
  assert.equal(document.querySelector("#room").disabled, true);
  assert.doesNotMatch(document.querySelector("#binding-detail").textContent, /game_original/);
});

test("binding card marks unfinished downloads and old bindings without inventing a cloud name", async t => {
  const { document, state } = await setup(t, { title: "Local draft", action: "download", phase: "interrupted", binding: { gameId: "game_pending", title: "下载目标", roomPath: "/coop/pending" } });
  assert.match(document.querySelector("#binding-status").textContent, /下载未完成/);
  assert.equal(document.querySelector("#binding-name").textContent, "下载目标");
  state.head = "source-version"; state.phase = "ready";
  document.querySelector("#inspect").click(); await tick();
  assert.equal(document.querySelector("#binding-status").textContent, "已关联 Gear Zero 游戏");
  delete state.binding.title;
  document.querySelector("#inspect").click(); await tick();
  assert.equal(document.querySelector("#binding-name").textContent, "云端游戏名称待刷新");
});

test("upload remains separate from publishing and displays the staging destination", async t => {
  const { document, calls } = await setup(t);
  assert.match(document.querySelector("#environment").textContent, /zero-staging/);
  assert.equal(document.querySelector("#publish").disabled, true);
  assert.equal(document.querySelector("#files script"), null);
  document.querySelector("#upload").click(); await tick();
  assert.equal(calls.filter(call => call.method === "task.start").length, 1);
  assert.equal(calls.at(-1).params.action, "upload");
  assert.equal(calls.some(call => call.method === "publish"), false);
  assert.equal(document.querySelector("#upload").disabled, true);
});

test("text conflict choices preserve user text and prevent upload until resolved", async t => {
  const { document, calls } = await setup(t, { phase: "conflicts", conflicts: ["src/game.js"] });
  assert.equal(document.querySelector("#upload").disabled, true);
  const buttons = [...document.querySelectorAll(".conflict button")];
  buttons.find(button => button.textContent === "查看差异").click(); await tick();
  assert.equal(document.querySelector(".conflict img"), null);
  document.querySelector(".conflict textarea").value = "resolved text";
  buttons.find(button => button.textContent === "保存编辑").click(); await tick();
  assert.deepEqual(calls.at(-1).params, { project: ".", path: "src/game.js", choice: "manual", content: "resolved text" });
  assert.equal(document.querySelectorAll(".conflict").length, 0);
  assert.equal(document.querySelector("#resume").disabled, false);
});

test("completed sync refreshes the local and cloud change summary", async t => {
  const { document, calls, state } = await setup(t);
  assert.match(document.querySelector("#changes").textContent, /本地 1 个文件/);
  document.querySelector("#upload").click(); await tick();
  state.phase = "ready"; state.head = "synced-commit";
  await new Promise(resolve => setTimeout(resolve, 1600));
  assert.match(document.querySelector("#changes").textContent, /本地 0 个文件/);
  assert.equal(calls.filter(call => call.method === "project.inspect").length, 2);
});

test("retries a failed change refresh on the next poll", async t => {
  const { document, calls, state } = await setup(t, {}, 1);
  document.querySelector("#upload").click(); await tick();
  state.phase = "ready"; state.head = "synced-commit";
  await new Promise(resolve => setTimeout(resolve, 3200));
  assert.match(document.querySelector("#changes").textContent, /本地 0 个文件/);
  assert.equal(calls.filter(call => call.method === "project.inspect").length, 3);
});


test("directory browser navigates, cancels without changes, and inspects the confirmed folder", async t => {
  const { document, calls } = await setup(t);
  const click = async id => { document.querySelector(`#${id}`).click(); await tick(); };
  const open = async name => { [...document.querySelectorAll("#directory-list button")].find(b => b.textContent.includes(name)).click(); await tick(); };
  await click("browse");
  assert.equal(document.querySelector("#directory-up").disabled, true);
  await open("games");
  await open("鱼塘 小馆");
  assert.match(document.querySelector("#directory-status").textContent, /没有子目录/);
  await click("directory-cancel");
  assert.equal(document.querySelector("#project").value, ".");
  assert.equal(calls.filter(c => c.method === "project.inspect").length, 1);
  await click("browse");
  await open("games");
  await click("directory-up");
  assert.equal(document.querySelector("#directory-path").textContent, "工作区根目录");
  await open("games");
  await open("鱼塘 小馆");
  await click("directory-select");
  assert.equal(document.querySelector("#project").value, "games/鱼塘 小馆");
  assert.equal(calls.at(-1).method, "project.inspect");
  assert.equal(calls.at(-1).params.project, "games/鱼塘 小馆");
  assert.equal(document.querySelector("#directory-picker").hidden, true);
});

test("failed listing cannot select the previous folder and remains cancellable", async t => {
  const { document } = await setup(t, {}, 0, (method, params) => method === "project.directories" && params.path === "games"
    ? { ok: false, error: { message: "目录无法读取" } } : undefined);
  document.querySelector("#browse").click(); await tick();
  document.querySelector("#directory-list button").click(); await tick();
  assert.match(document.querySelector("#directory-status").textContent, /目录无法读取/);
  assert.equal(document.querySelector("#directory-select").disabled, true);
  document.querySelector("#directory-cancel").click();
  assert.equal(document.querySelector("#project").value, ".");
});

test("failed local project validation preserves the previous target and configuration", async t => {
  const { document, calls } = await setup(t, {}, 0, (method, params) => method === "task.poll" && params.project === "empty"
    ? { ok: false, error: { message: "项目无法检查" } } : undefined);
  document.querySelector("#project").value = "empty";
  document.querySelector("#inspect").click(); await tick();
  assert.equal(document.querySelector("#project").value, ".");
  document.querySelector("#configure").click(); await tick();
  assert.equal(calls.at(-1).params.project, ".");
});


test("late directory responses cannot reopen a cancelled picker", async t => {
  let finish;
  const pending = new Promise(resolve => { finish = resolve; });
  const { document } = await setup(t, {}, 0, method => method === "project.directories" ? pending : undefined);
  document.querySelector("#browse").click(); await tick();
  assert.equal(document.querySelector("#directory-select").disabled, true);
  document.querySelector("#directory-cancel").click();
  finish({ ok: true, value: { directories: ["late"] } }); await tick();
  assert.equal(document.querySelector("#directory-picker").hidden, true);
  assert.equal(document.querySelectorAll("#directory-list button").length, 0);
});

test("project switching locks actions until the selected project's state has arrived", async t => {
  let finish;
  const pending = new Promise(resolve => { finish = resolve; });
  const { document, state } = await setup(t, {}, 0, (method, params) => method === "task.poll" && params.project === "games" ? pending : undefined);
  document.querySelector("#project").value = "games";
  document.querySelector("#inspect").click(); await tick();
  for (const id of ["project", "browse", "inspect", "upload", "configure"]) assert.equal(document.querySelector(`#${id}`).disabled, true, id);
  state.projectId = "games"; state.configured = false;
  finish({ ok: true, value: { state } }); await tick();
  assert.equal(document.querySelector("#project").value, "games");
  assert.equal(document.querySelector("#browse").disabled, false);
  assert.equal(document.querySelector("#upload").disabled, true);
});


test("a cloud inspection failure keeps the selected local project accessible for unbinding", async t => {
  const { document, calls, state } = await setup(t, {}, 0, (method, params) => method === "project.inspect" && params.project === "games"
    ? { ok: false, error: { message: "云端游戏不存在" } } : undefined);
  state.projectId = "games"; state.title = "Selected game";
  document.querySelector("#project").value = "games";
  document.querySelector("#inspect").click(); await tick();
  assert.equal(document.querySelector("#project").value, "games");
  assert.equal(document.querySelector("#title").value, "Selected game");
  assert.match(document.querySelector("#notice").textContent, /云端游戏不存在/);
  assert.equal(document.querySelectorAll("#files li").length, 0);
  document.querySelector("#unbind").click(); await tick();
  assert.equal(calls.at(-1).params.project, "games");
});


test("inspection fills newly detected presentation after selecting a legacy project", async t => {
  let selected;
  const { document, state } = await setup(t, {}, 0, (method, params) => {
    if (params.project !== "games") return undefined;
    if (method === "task.poll") return { ok: true, value: { state: selected } };
    if (method === "project.inspect") return { ok: true, value: { state: { ...selected, title: "Detected", presentation: { title: "Detected", description: "New description", language: "en", localizedTitles: {} } } } };
  });
  selected = { ...state, projectId: "legacy", title: "Old title", presentation: undefined };
  document.querySelector("#project").value = "games";
  document.querySelector("#inspect").click(); await tick();
  assert.equal(document.querySelector("#title").value, "Detected");
  assert.equal(document.querySelector("#description").value, "New description");
});


test("the elapsed clock does not rewrite unchanged screen reader announcements", async t => {
  const { document, view, state } = await setup(t, { phase: "ready", serverStatus: "ready", localApplyStatus: "local_changes" });
  view.pollError = "offline";
  view.renderProgress();
  const connectionText = document.querySelector("#connection-error").firstChild;
  const phase = document.querySelector("#phase"), alert = document.querySelector("#task-error");
  const phaseText = phase.firstChild, alertText = alert.firstChild;
  view.renderProgress();
  view.render(state, false);
  assert.equal(phase.firstChild, phaseText);
  assert.equal(alert.firstChild, alertText);
  assert.equal(document.querySelector("#connection-error").firstChild, connectionText);
});
