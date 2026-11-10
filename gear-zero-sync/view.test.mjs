import assert from "node:assert/strict";
import { test } from "node:test";
import { JSDOM } from "jsdom";
import { translator, viewLocale } from "../gear-zero-shared/i18n.ts";
import { en } from "../gear-zero-shared/en.ts";
import { SyncView } from "../gear-zero-shared/view.ts";

const tick = () => new Promise(resolve => setTimeout(resolve, 20));

const mergeStatus = method => method === "status" ? { ok: true, value: { connected: true, sourceMerge: true, sourcePush: true, playableUpload: true, server: "https://zero-staging.alayalab.ai", accountId: "owner" } } : undefined;
const mergeReview = { operationId: "aabbcc", revision: "review-one", base: "a".repeat(40), head: "b".repeat(40), phase: "review", changes: { added: ["new.js"], modified: ["game.js"], deleted: ["<img src=x>.txt"] } };

const sourceSelection = { taken: [{ path: "main.gd", bytes: 100 }], heldBack: [{ path: "references/chat/<img src=x>.png", bytes: 999 }], bytes: 100, carried: [], recipeBytes: null, over: null };
test("metadata-only source inspection clears stale content counts", async t => {
  const { document, view, state } = await setup(t);
  view.files({files:[{path:"main.gd",size:100}],localChanges:7,cloudChanged:false});
  assert.match(document.querySelector("#changes").textContent,/本地 7/);
  view.files({files:[{path:"main.gd",size:100}],localChanges:null,sourcePlan:sourceSelection});
  assert.match(document.querySelector("#changes").textContent,/不计算内容改动/);
  assert.doesNotMatch(document.querySelector("#changes").textContent,/本地 [07]/);
  view.render(state,false);
});
test("source selection reviews actual held-back paths and revision before continuing", async t => {
  const { document, calls } = await setup(t, { action: "push", operation: "aabbcc", phase: "source-plan", sourcePlan: { revision: "plan-one", confirmed: false, plan: sourceSelection } }, 0, () => undefined, false, "en");
  assert.equal(document.querySelector("#source-plan-review").hidden, false);
  assert.match(document.querySelector("#source-plan-summary").textContent, /1 included.*100 B.*1 held-back.*999 B/);
  assert.match(document.querySelector("#source-plan-held").textContent, /<img src=x>/);
  assert.equal(document.querySelector("#source-plan-held img"), null);
  assert.equal(document.querySelector("#resume").disabled, true);
  assert.equal(document.querySelector("#cancel").disabled, false);
  assert.equal(calls.some(c => c.method === "scope.confirm"), false);
  document.querySelector("#source-plan-confirm").click(); await tick();
  assert.equal(calls.find(c => c.method === "scope.confirm").params.sourcePlanRevision, "plan-one");
  assert.equal(calls.findLast(c => c.method === "task.start").params.action, "resume");
});
for (const changed of ["operation", "project", "revision"]) test(`source consent does not resume a changed ${changed}`, async t => {
  let complete;
  const {document,view,state,calls} = await setup(t,{action:"push",operation:"old",phase:"source-plan",sourcePlan:{revision:"one",confirmed:false,plan:sourceSelection}},0,method=>method === "scope.confirm" ? new Promise(resolve=>{complete=resolve;}) : undefined);
  document.querySelector("#source-plan-confirm").click(); await tick();
  assert.equal(document.querySelector("#source-plan-confirm").disabled,true);
  if (changed === "project") view.project="other";
  view.render({...state,operation:changed === "operation" ? "new" : state.operation,sourcePlan:{...state.sourcePlan,revision:changed === "revision" ? "two" : "one"}},false);
  complete({ok:true,value:{state:{...state,sourcePlan:{...state.sourcePlan,confirmed:true}},confirmed:true}});await tick();
  assert.equal(calls.some(call=>call.method === "task.start"),false);
});
test("accepted source consent can retry a failed resume without cancelling", async t => {
  let resumes=0;
  const {document,calls} = await setup(t,{action:"push",operation:"accepted",phase:"source-plan",sourcePlan:{revision:"one",confirmed:false,plan:sourceSelection}},0,method=>{if(method === "task.start" && ++resumes === 1) throw new Error("temporary resume failure");});
  document.querySelector("#source-plan-confirm").click();await tick();
  assert.equal(document.querySelector("#source-plan-confirm").hidden,true);
  assert.equal(document.querySelector("#resume").disabled,false);
  document.querySelector("#resume").click();await tick();
  assert.equal(calls.filter(call=>call.method === "task.start").length,2);
  assert.equal(calls.filter(call=>call.method === "scope.confirm").length,1);
});
for(const restriction of ["environment","help","disconnected"]) test(`source consent respects ${restriction} restrictions`,async t=>{
  const {document,view,state,calls} = await setup(t,{action:"push",operation:"pending",phase:"source-plan",sourcePlan:{revision:"one",confirmed:false,plan:sourceSelection}});
  if(restriction === "environment") view.environmentReady=false;
  if(restriction === "help") state.binding={gameId:"help",helpRequestId:"request"};
  if(restriction === "disconnected") view.connected=false;
  view.render(state,false);
  assert.equal(document.querySelector("#source-plan-confirm").disabled,true);
  document.querySelector("#source-plan-confirm").click();await tick();
  assert.equal(calls.some(call=>call.method === "scope.confirm"),false);
});
test("required source blockers prevent consent and show limits plus largest files", async t => {
  const plan = { ...sourceSelection, over: { limit: "file", allowed: 256, files: 2, bytes: 999, largest: [{ path: "required.gd", bytes: 899 }] } };
  const { document, calls } = await setup(t, { action: "upload", operation: "aabbcc", phase: "source-plan", sourcePlan: { revision: "blocked", confirmed: false, plan } }, 0, () => undefined, true, "en");
  assert.match(document.querySelector("#source-plan-blocker").textContent, /required source.*256.*required.gd/);
  assert.equal(document.querySelector("#source-plan-confirm").disabled, true);
  document.querySelector("#source-plan-confirm").click(); await tick();
  assert.equal(calls.some(c => c.method === "scope.confirm"), false);
});

test("cloud merge preparation never starts upload or overwrites local files", async t => {
  const { document, calls } = await setup(t, { phase: "ready", head: "a".repeat(40), binding: { gameId: "game", title: "Cloud garden" } }, 0, mergeStatus);
  const prepare = document.querySelector("#merge");
  assert.ok(prepare, "Sync must expose the separate merge action");
  assert.equal(prepare.disabled, false);
  prepare.click(); await tick();
  const request = calls.findLast(call => call.method === "task.start");
  assert.equal(request.params.action, "merge");
  assert.equal(request.params.expectedHead, "a".repeat(40));
  assert.equal(request.params.replaceSource, undefined);
  assert.equal(calls.some(call => call.method === "merge.apply"), false);
});

test("merge apply needs a current explicit review and renders paths as text", async t => {
  const { document, calls, view, state } = await setup(t, { action: "merge", operation: "aabbcc", phase: "merge-review", head: "a".repeat(40), accountId: "owner", binding: { gameId: "game", title: "Cloud garden" }, cloudMerge: structuredClone(mergeReview) }, 0, mergeStatus);
  assert.ok(document.querySelector("#merge-apply"), "prepared merge must have an explicit Apply action");
  assert.match(document.querySelector("#merge-summary").textContent, /1.*1.*1/);
  assert.match(document.querySelector("#merge-files").textContent, /<img src=x>/);
  assert.equal(document.querySelector("#merge-files img"), null);
  document.querySelector("#merge-apply").click(); await tick();
  assert.equal(calls.some(call => call.method === "merge.apply"), false);
  assert.equal(document.querySelector("#overwrite-review").hidden, false);
  view.render({ ...state, cloudMerge: { ...mergeReview, revision: "review-two" } }, false);
  assert.equal(document.querySelector("#overwrite-review").hidden, true, "polling a revised merge cancels prior consent");
  document.querySelector("#overwrite-confirm").click(); await tick();
  assert.equal(calls.some(call => call.method === "merge.apply"), false);
  document.querySelector("#merge-apply").click(); await tick();
  document.querySelector("#overwrite-confirm").click(); await tick();
  const request = calls.findLast(call => call.method === "merge.apply");
  assert.deepEqual({ operationId: request.params.operationId, revision: request.params.revision }, { operationId: "aabbcc", revision: "review-two" });
});

test("merge undo requires its own confirmation and delivery never offers merging", async t => {
  const { document, calls } = await setup(t, { action: "merge", operation: "aabbcc", phase: "ready", head: "b".repeat(40), binding: { gameId: "game" }, cloudMerge: { ...mergeReview, phase: "applied" } }, 0, mergeStatus);
  assert.ok(document.querySelector("#merge-undo"));
  document.querySelector("#merge-undo").click(); await tick();
  assert.equal(calls.some(call => call.method === "merge.undo"), false);
  document.querySelector("#overwrite-confirm").click(); await tick();
  assert.equal(calls.findLast(call => call.method === "merge.undo").params.operationId, "aabbcc");
  const delivery = await setup(t, { head: "a".repeat(40), binding: { gameId: "game", helpRequestId: "help" } }, 0, mergeStatus, true);
  assert.equal(delivery.document.querySelector("#merge").hidden, true);
});

for (const locale of ["en", "zh-CN"]) test(`custom cover requires an explicit save and retains a failed draft (${locale})`, async t => {
  const publication = { uploadedVersion: { id: "v2", number: 2 }, publishedVersion: null, cover: { assetId: "old", language: "en" } };
  let fail = true;
  const { document, calls, view, state } = await setup(t, { phase: "ready", binding: { gameId: "game" }, publication }, 0, method => {
    if (method === "status") return { ok: true, value: { connected: true, accountId: "owner", playableUpload: true, server: "https://zero-staging.alayalab.ai", capabilities: { publicationChoices: 1, customCoverUpload: 1 } } };
    if (method === "games.get") return { ok: true, value: { publication } };
    if (method === "cover.upload") {
      if (fail) return { ok: false, error: { message: "Storage unavailable" } };
      publication.cover.assetId = "new";
      return { ok: true, value: { coverId: "new" } };
    }
  }, false, locale);
  const input = document.querySelector('#custom-cover-file'), save = document.querySelector('#custom-cover-save');
  Object.defineProperty(input, 'files', { configurable: true, value: [new document.defaultView.File(['picture'], 'cover.png', {type:'image/png'})] });
  input.dispatchEvent(new document.defaultView.Event('change')); await tick(); await tick();
  assert.equal(document.querySelector('#custom-cover-preview').hidden, false);
  assert.equal(calls.filter(c => c.method === 'cover.upload').length, 0);
  assert.equal(save.disabled, false);
  save.click(); await tick();
  assert.match(document.querySelector('#notice').textContent, /Storage unavailable/);
  assert.equal(document.querySelector('#custom-cover-preview').hidden, false);
  fail = false; save.click(); await tick();
  const call = calls.findLast(c => c.method === 'cover.upload');
  assert.equal(call.params.versionId, 'v2'); assert.equal(call.params.expectedCoverId, 'old');
  assert.equal(call.params.contentBase64, Buffer.from('picture').toString('base64'));
  assert.equal(document.querySelector('#custom-cover-preview').hidden, true);
  assert.equal(publication.publishedVersion, null);
  assert.equal(calls.some(c => c.method === 'publish' || c.method === 'task.start'), false);
  view.render({...state, publication:{...publication, uploadedVersion:{id:'v3',number:3}}}, false);
  assert.equal(save.disabled, true);
});

test('custom cover is unavailable on an older server', async t => {
  const { document, calls } = await setup(t, {phase:'ready', binding:{gameId:'game'}, publication:{uploadedVersion:{id:'v1',number:1}}});
  assert.equal(document.querySelector('#custom-cover-file').disabled, true);
  assert.match(document.querySelector('#custom-cover-hint').textContent, /更新服务端/);
  assert.equal(calls.some(c => c.method === 'cover.upload'), false);
});

test("a frozen legacy playable failure can retry and keeps target controls locked", async t => {
  const { document, calls, view, state } = await setup(t, { action: "push", phase: "interrupted", operation: "legacy", frozenUpload: true, screenshot: null, binding: null, serverJob: "old-job", serverStatus: "failed" });
  assert.equal(document.querySelector("#resume").disabled, false);
  assert.equal(document.querySelector("#upload").hidden, true);
  for (const id of ["mode-create", "mode-existing", "existing-game", "title", "configure", "unbind"]) assert.equal(document.getElementById(id).disabled, true, id);
  document.querySelector("#resume").click(); await tick();
  assert.equal(document.querySelector("#overwrite-review").hidden, true);
  assert.equal(calls.at(-1).params.action, "resume");
  view.render({ ...state, frozenUpload: false }, false);
  assert.equal(document.querySelector("#resume").disabled, true, "a terminal source-only task uses the original new-upload action");
  assert.equal(document.querySelector("#upload").hidden, false);
  view.render({ ...state, uploadConflict: true, screenshot: { status: "ready" } }, false);
  assert.equal(document.querySelector("#resume").disabled, true);
  assert.equal(document.querySelector("#recapture").hidden, true);
  assert.match(document.querySelector("#upload-hint").textContent, /取消本轮任务/);
  view.render({ ...state, phase: "cancelled", serverJob: null, serverStatus: null }, false);
  assert.equal(document.querySelector("#resume").disabled, true);
  assert.equal(document.querySelector("#recapture").hidden, true);
});

test("screenshot failure keeps both recovery actions and recapture does not start a new upload", async t => {
  const { document, calls, view, state } = await setup(t, { action: "push", phase: "interrupted", operation: "frozen", screenshot: { status: "failed", error: "Loading layer is still visible" }, error: "Loading layer is still visible" });
  assert.equal(document.querySelector("#recapture").hidden, false);
  assert.equal(document.querySelector("#recapture").disabled, false);
  assert.equal(document.querySelector("#resume").textContent, "重试上传");
  document.querySelector("#recapture").click(); await tick();
  assert.equal(document.querySelector("#overwrite-review").hidden, true);
  assert.equal(calls.at(-1).method, "task.start");
  assert.equal(calls.at(-1).params.action, "recapture");
  view.render({ ...state, phase: "screenshot-ready", screenshot: { status: "ready" } }, false);
  assert.equal(document.querySelector("#phase").textContent, "截图就绪 · 等待上传");
  assert.equal(document.querySelector("#cancel").disabled, false);
  assert.equal(document.querySelector("#upload").hidden, true);
  document.querySelector("#resume").click(); await tick();
  assert.equal(document.querySelector("#overwrite-review").hidden, true);
  assert.equal(calls.at(-1).params.action, "resume");
  view.render({ ...state, serverJob: "same-job", serverStatus: "failed" }, false);
  assert.equal(document.querySelector("#resume").disabled, false);
  view.render({ ...state, serverJob: "same-job", serverStatus: "committing" }, false);
  assert.equal(document.querySelector("#recapture").hidden, true);
});

for (const action of ["download", "pull"]) for (const locale of ["zh-CN", "en"]) test(`${action} shows byte progress through local completion (${locale})`, async t => {
  const { document, view, state } = await setup(t, { action, operation: "download-one", phase: "downloading", phaseStartedAt: Date.now() - 65000 }, 0, () => undefined, false, locale);
  const el = id => document.getElementById(id);
  view.render(state, true);
  assert.equal(el("progress-card").hidden, false, "older daemons still show an indeterminate download");
  assert.equal(el("sync-progress").hasAttribute("value"), false);
  assert.match(el("upload-summary").textContent, /暂不可用|unavailable/);
  assert.doesNotMatch(el("version").textContent, /上传|uploaded/);
  const downloading = { ...state, downloadProgress: { completedFiles: 2, totalFiles: 5, completedBytes: 4194304, totalBytes: 8388608 }, downloadUpdatedAt: Date.now() };
  view.render(downloading, true);
  assert.equal(el("sync-progress").max, 8388608);
  assert.equal(el("sync-progress").value, 4194304);
  assert.match(el("progress-detail").textContent, /2\/5/);
  assert.match(el("upload-summary").textContent, /50%/);
  assert.match(el("upload-summary").textContent, /4\.00 MiB.*8\.00 MiB/);
  assert.equal(document.querySelector(".sync-steps").hidden, true);
  for (const phase of ["downloading", "interrupted", "cancelled"]) {
    view.render({ ...downloading, phase }, false);
    assert.equal(el("progress-card").hidden, false);
    assert.equal(el("sync-progress").value, 4194304);
    assert.equal(el("local-sync-result").hidden, true);
  }
  view.render({ ...downloading, phase: "applying" }, true);
  assert.equal(el("progress-card").hidden, false);
  assert.equal(el("sync-progress").hasAttribute("value"), false);
  assert.match(el("progress-detail").textContent, /本地同步|local sync/);
  assert.doesNotMatch(el("upload-summary").textContent, /上传|upload/i);
  const received = { ...downloading, downloadProgress: { completedFiles: 5, totalFiles: 5, completedBytes: 8388608, totalBytes: 8388608 }, downloadUpdatedAt: Date.now() - 3600000 };
  view.render({ ...received, phase: "applying", phaseStartedAt: Date.now() }, true);
  assert.equal(el("diagnostics").hidden, true, "a prepared retry must not look stalled immediately");
  for (const phase of ["interrupted", "cancelled"]) {
    view.render({ ...received, phase, error: "Local apply failed" }, false);
    assert.equal(el("progress-card").hidden, true, "a local apply failure is not an incomplete file transfer");
    assert.equal(el("task-error").textContent, "Local apply failed");
    assert.equal(el("local-sync-result").hidden, true);
  }
  view.render({ ...received, phase: "applying", phaseStartedAt: Date.now() - 65000 }, false);
  assert.match(el("progress-timing").textContent, /1 分 5 秒|1 min 5 sec/);
  view.render({ ...received, phase: "interrupted", downloadProgress: { ...received.downloadProgress, completedFiles: 4 }, error: "Checksum mismatch" }, false);
  assert.equal(el("progress-card").hidden, false);
  assert.equal(el("sync-progress").hidden, true, "a failed integrity check must not leave a full bar on screen");
  assert.doesNotMatch(el("upload-summary").textContent, /100%/);
  assert.equal(el("task-error").textContent, "Checksum mismatch");
  view.render({ ...downloading, phase: "ready", head: "a".repeat(40) }, false);
  assert.equal(el("progress-card").hidden, true);
  assert.equal(el("local-sync-result").hidden, false);
  assert.match(el("phase").textContent, /下载完成|拉取完成|Download complete|Pull complete/);
});

test("lang read status is scoped to this upload and never claims translation support", async t => {
  const languageCheck = { operationId: "lang-one", read: true, error: null };
  const { document, view, state } = await setup(t, { action: "push", phase: "ready", operation: "lang-one", languageCheck });
  assert.equal(document.querySelector("#lang-check").hidden, false);
  assert.match(document.querySelector("#lang-check").textContent, /启动入口已读取.*不验证翻译内容/);
  view.render({ ...state, languageCheck: { ...languageCheck, read: false } }, false);
  assert.match(document.querySelector("#lang-check").textContent, /未检测到读取.*其他解析方式/);
  view.render({ ...state, languageCheck: { ...languageCheck, error: "unavailable" } }, false);
  assert.match(document.querySelector("#lang-check").textContent, /无法判断/);
  view.render({ ...state, operation: "next" }, true);
  assert.equal(document.querySelector("#lang-check").hidden, true);
  view.render({ ...state, operation: "next", phase: "language-check" }, true);
  assert.equal(document.querySelector("#progress-card").hidden, false);
  assert.equal(document.querySelector("#progress-detail").textContent, "检查 lang 参数");
});

const pullResult = { operationId: "pull-one", action: "pull", path: "/games/graveyard-shift", head: "a6de7ee2ca8b3dd6a21824a6c90aa0e5ee271d61", completedAt: 1789132422541,
  changes: { added: ["new.gd", "<img src=x>.txt"], modified: ["scripts/main.gd"], deleted: ["old.txt"] } };

test("English pull result translates counts and preserves literal paths", async t => {
  const { document } = await setup(t, { action: "pull", phase: "ready", operation: "pull-one", localSyncResult: pullResult }, 0, () => undefined, false, "en");
  assert.equal(document.querySelector("#local-result-title").textContent, "Pull result");
  assert.equal(document.querySelector("#local-result-summary").textContent, "Pull complete: 2 added, 1 modified, 1 deleted");
  assert.match(document.querySelector("#local-result-target").textContent, /Cloud → local.*graveyard-shift/);
  assert.match(document.querySelector("#local-result-version").textContent, /Completed at/);
  assert.match(document.querySelector("#changes").textContent, /Current unsynced changes: 0 local files/);
  assert.equal(document.querySelector("#local-result-files li").textContent, "new.gd");
});

test("restored pull results retain real changes after project inspection reports zero", async t => {
  const { document, view, state } = await setup(t, { action: "pull", phase: "ready", operation: "pull-one", localSyncResult: pullResult });
  assert.equal(document.querySelector("#local-sync-result").hidden, false);
  assert.equal(document.querySelector("#local-result-summary").textContent, "拉取完成：新增 2、修改 1、删除 1");
  assert.match(document.querySelector("#changes").textContent, /当前未同步改动：本地 0 个文件/);
  assert.match(document.querySelector("#local-result-target").textContent, /云端 → 本地.*graveyard-shift/);
  assert.match(document.querySelector("#local-result-version").textContent, /a6de7ee2.*完成于/);
  assert.equal(document.querySelectorAll("#local-result-files li").length, 4);
  assert.equal(document.querySelector("#local-result-files img"), null);
  const details = document.querySelector("#local-result-details"); details.open = true;
  view.render(structuredClone(state), false);
  assert.equal(details.open, true, "polls must not close the file list");
  for (const patch of [{ phase: "interrupted" }, { recoveryRequired: true }, { localApplyStatus: "pending" }]) {
    view.render({ ...state, ...patch }, false);
    assert.equal(document.querySelector("#local-sync-result").hidden, true);
  }
  view.render({ ...state, operation: "next", phase: "downloading" }, true);
  assert.equal(document.querySelector("#local-sync-result").hidden, true);
  view.render({ ...state, projectId: "other", operation: "other", localSyncResult: undefined }, false);
  assert.match(document.querySelector("#local-result-summary").textContent, /历史变更明细未记录/);
  assert.equal(document.querySelector("#local-result-details").hidden, true);
});

test("a successful no-op is distinct from legacy results with no recorded statistics", async t => {
  const { document, view, state } = await setup(t, { action: "pull", phase: "ready", operation: "pull-one",
    localSyncResult: { ...pullResult, changes: { added: [], modified: [], deleted: [] } } });
  assert.equal(document.querySelector("#local-result-summary").textContent, "拉取完成，文件已一致，无需修改");
  assert.equal(document.querySelector("#local-result-details").hidden, true);
  view.render({ ...state, localSyncResult: undefined }, false);
  assert.equal(document.querySelector("#local-result-summary").textContent, "拉取完成，历史变更明细未记录");
});

for (const delivery of [false, true]) test(`gitignore blocker disables upload and recheck clears it (delivery=${delivery})`, async t => {
  let blocked = true, checkFailed = false;
  const blocker = { code: "GITIGNORE_REQUIRED", message: "项目根目录缺少 .gitignore，请补齐后重新检查。" };
  const { document, view, state, calls } = await setup(t, { binding: { gameId: "game", roomPath: "/coop/game" } }, 0,
    method => method === "project.inspect" ? checkFailed ? { ok: false, error: { code: "CHECK_FAILED", message: "检查失败" } } : { ok: true, value: blocked
      ? { uploadBlocker: blocker }
      : { uploadBlocker: null, files: [{ path: ".gitignore", size: 12 }], gitignores: { ".gitignore": "artifacts/\n" } } } : undefined, delivery);
  assert.equal(document.querySelector("#upload").disabled, true);
  assert.match(document.querySelector("#file-summary").textContent, /缺少 .gitignore/);
  assert.equal(document.querySelector("#pull").disabled, false);
  view.render(state, false);
  assert.equal(document.querySelector("#upload").disabled, true, "polling cannot clear the blocker");
  document.querySelector("#upload").click(); await tick();
  assert.equal(calls.some(c => c.method === "task.start"), false);
  checkFailed = true;
  document.querySelector("#inspect").click(); await tick();
  assert.equal(document.querySelector("#upload").disabled, true, "a failed recheck cannot clear the blocker");
  checkFailed = false;
  blocked = false;
  document.querySelector("#inspect").click(); await tick();
  assert.equal(document.querySelector("#upload").disabled, false);
  assert.equal(document.querySelector("#files").children.length, 1);
});

test("an interrupted upload with no cloud job can still be cancelled", async t => {
  const { document, calls } = await setup(t, { action: "push", phase: "interrupted", operation: "aa", error: "请取消本轮任务、补齐规则后重新上传。" });
  assert.equal(document.querySelector("#cancel").hidden, false);
  assert.equal(document.querySelector("#cancel").disabled, false);
  document.querySelector("#cancel").click(); await tick();
  assert.equal(calls.some(c => c.method === "task.cancel"), true);
});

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
  const { document, calls } = await setup(t, { phase: "scope", scope });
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
  assert.equal(document.querySelector("#upload").textContent, "重新构建并上传（本地覆盖云端）");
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

async function setup(t, overrides = {}, inspectFailures = 0, respond = () => undefined, delivery = false, locale = "zh-CN") {
  const dom = new JSDOM("<!doctype html><html lang='zh-CN'><body></body></html>");
  dom.window.File.prototype.arrayBuffer = function() {
    return new Promise((resolve, reject) => { const reader = new dom.window.FileReader(); reader.onload = () => resolve(reader.result); reader.onerror = reject; reader.readAsArrayBuffer(this); });
  };
  const state = { projectId: "project", title: "Little Forest", configured: true, build: { kind: "static", outputDir: "." },
    server: "https://zero-staging.alayalab.ai", phase: "idle", log: [], conflicts: [], ...overrides };
  const calls = [];
  const bridge = { locale, async connect() {}, dispose() {}, async callBinary(method, bytes, params) { return this.call(method, {...params, contentBase64:Buffer.from(bytes).toString("base64")}); }, async call(method, params) {
    calls.push({ method, params });
    const custom = respond(method, params);
    if (custom !== undefined) return await custom;
    if (method === "project.directories") return { ok: true, value: { path: params.path,
      directories: ({ ".": ["games", "empty"], games: ["鱼塘 小馆"], "games/鱼塘 小馆": [], empty: [] })[params.path] ?? [] } };
    if (method === "project.inspect" && state.phase === "ready" && inspectFailures-- > 0) throw new Error("temporary network failure");
    if (method === "status") return { ok: true, value: { server: state.server, connected: true, sourcePush: true, playableUpload: true, accountId: "owner" } };
    if (method === "project.excludedStats") return { ok: true, value: { excludedFiles: 7, bytes: 1024, truncated: false } };
    if (method === "project.configure") Object.assign(state, { configured: true, title: params.title, presentation: params.presentation });
    if (method === "scope.confirm" && params.sourcePlanRevision) {
      if (state.sourcePlan) state.sourcePlan.confirmed = true;
      return {ok:true,value:{state:structuredClone(state),confirmed:true}};
    }
    if (method === "task.start") return { ok: true, value: { started: true } };
    if (method === "conflict.read") return { ok: true, value: { local: "<img src=x onerror=alert(1)>", cloud: "cloud", merged: "edit here" } };
    if (method === "conflict.resolve") state.conflicts = [];
    if (method === "project.unbind") state.binding = undefined;
    return { ok: true, value: { state: structuredClone(state), files: [{ path: "<script>file</script>", size: 10 }], active: false,
      ...(method === "project.inspect" ? { localChanges: state.phase === "ready" ? 0 : 1, cloudChanged: false } : {}) } };
  } };
  const view = new SyncView(dom.window.document.body, bridge, delivery);
  t.after(() => { view.dispose(); dom.window.close(); });
  await view.start();
  if (!delivery) { dom.window.document.querySelector("#upload-open").click(); await tick(); }
  return { document: dom.window.document, calls, state, view };
}

test("publication defaults preserve art and shows actual uploaded and public versions", async t => {
  const image = "data:image/jpeg;base64,/9j/AA==";
  const publication = { uploadedVersion: { id: "v2", number: 2 }, publishedVersion: { id: "v1", number: 1 }, previewUrl: "/preview/v2", pageUrl: "/play/share", cover: { assetId: "art", url: "/image", dataUrl: image, language: "en" }, publicCover: { assetId: "art", url: "/image", dataUrl: image, language: "en" }, english: { contentLanguage: "en", entry: "index.html", rendition: false } };
  const { document, calls, view, state } = await setup(t, { phase: "ready", binding: { gameId: "game", title: "Cloud title" }, publication, content: { language: "en", supportedLanguages: ["en"], englishEntry: "auto" } }, 0, method => method === "status" ? { ok: true, value: { connected: true, accountId: "owner", sourcePush: true, playableUpload: true, server: "https://zero-staging.alayalab.ai", capabilities: { publicationChoices: 1 } } } : method === "games.get" ? { ok: true, value: { publication } } : undefined);
  await tick();
  assert.equal(document.querySelector("#cover-mode").value, "preserve");
  assert.equal(document.querySelector("#publication-options").open, false);
  assert.equal(document.querySelector("#cover-preview").src, image, "CSP requires embedded bytes, not a remote image URL");
  assert.match(document.querySelector("#publication-versions").textContent, /Version 2.*Version 1/);
  assert.match(document.querySelector("#publication-language").textContent, /en.*index.html/);
  publication.publishedVersion = { id: "v2", number: 2 };
  document.querySelector("#refresh-publication").click(); await tick();
  state.publication = { ...publication, publishedVersion: { id: "v1", number: 1 } };
  await view.call("task.poll");
  assert.match(document.querySelector("#publication-versions").textContent, /Version 2.*Version 2/, "polling must retain the refreshed public version even when the cover is unchanged");
  document.querySelector("#public-play").click(); await tick();
  assert.equal(calls.at(-1).method, "open.room");
  assert.equal(calls.at(-1).params.target, "public");
  document.querySelector("#cover-mode").value = "generate";
  document.querySelector("#cover-mode").dispatchEvent(new document.defaultView.Event("input"));
  document.querySelector("#cover-language").value = "en";
  document.querySelector("#configure").click(); await tick();
  const config = calls.findLast(call => call.method === "project.configure").params;
  assert.deepEqual(config.cover, { mode: "generate", language: "en" });
  assert.equal(config.content.englishEntry, "auto");
  view.render({ ...state, action: "push", operation: "frozen", frozenUpload: true, phase: "interrupted" }, false);
  assert.equal(document.querySelector("#cover-mode").disabled, true);
  assert.equal(document.querySelector("#content-language").disabled, true);
  view.render({ ...state, action: "push", operation: "frozen", phase: "ready", cover: { mode: "preserve" } }, false);
  assert.equal(document.querySelector("#cover-mode").value, "preserve", "finishing an existing binding resets the next upload's cover choice");
});

test("an older publication response cannot replace a newer upload's result", async t => {
  const replies = [];
  const { document, view, state } = await setup(t, { phase: "ready", operation: "first", binding: { gameId: "game", title: "Cloud title" }, lastPush: { versionId: "v1" } }, 0,
    method => method === "status" ? { ok: true, value: { connected: true, accountId: "owner", sourcePush: true, playableUpload: true, server: "https://zero-staging.alayalab.ai", capabilities: { publicationChoices: 1 } } }
      : method === "games.get" ? new Promise(resolve => replies.push(resolve)) : undefined);
  const first = view.loadTargetPublication();
  view.render({ ...state, operation: "second", lastPush: { versionId: "v2" } }, false);
  const second = view.loadTargetPublication();
  replies[1]({ ok: true, value: { publication: { uploadedVersion: { id: "v2", number: 2 } } } }); await second;
  replies[0]({ ok: true, value: { publication: { uploadedVersion: { id: "v1", number: 1 } } } }); await first;
  assert.match(document.querySelector("#publication-versions").textContent, /Version 2/);
  assert.doesNotMatch(document.querySelector("#publication-versions").textContent, /Version 1/);
});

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

test("project inspection and upload controls live on the sync page", async t => {
  const { document } = await setup(t, { configured: false });
  assert.equal(document.querySelector('[data-page="sync"]').hidden, false);
  assert.equal(document.querySelector('[data-page="settings"]').hidden, true);
  assert.equal(document.querySelector("#configuration").closest('[data-page="sync"]') !== null, true);
  assert.equal(document.querySelector("#inspect").textContent, "检查项目");
  assert.equal(document.querySelector("#upload").disabled, false);
  assert.match(document.querySelector("#upload-hint").textContent, /构建/);
  assert.equal(document.querySelector("#pull").textContent, "拉取云端源码（覆盖本地）");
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

test("personal upload requests a playable snapshot and displays the staging destination", async t => {
  const { document, calls } = await setup(t);
  assert.match(document.querySelector("#environment").textContent, /zero-staging/);
  assert.equal(document.querySelector("#publish"), null);
  assert.equal(document.querySelector("#files script"), null);
  document.querySelector("#upload").click(); await tick();
  assert.equal(calls.some(c => c.method === "task.start"), false);
  document.querySelector("#overwrite-confirm").click(); await tick();
  assert.equal(calls.filter(call => call.method === "task.start").length, 1);
  assert.equal(calls.at(-1).params.action, "upload");
  assert.equal(calls.some(call => call.method === "publish"), false);
  assert.equal(document.querySelector("#upload").disabled, true);
});

test("legacy conflict choices preserve user text while allowing an explicit overwrite", async t => {
  const { document, calls } = await setup(t, { phase: "conflicts", conflicts: ["src/game.js"] });
  assert.equal(document.querySelector("#upload").disabled, false);
  assert.match(document.querySelector("#upload-hint").textContent, /确认覆盖方向/);
  const buttons = [...document.querySelectorAll(".conflict button")];
  buttons.find(button => button.textContent === "查看差异").click(); await tick();
  assert.equal(document.querySelector(".conflict img"), null);
  document.querySelector(".conflict textarea").value = "resolved text";
  buttons.find(button => button.textContent === "保存编辑").click(); await tick();
  assert.deepEqual(calls.at(-1).params, { project: ".", environment: "https://zero-staging.alayalab.ai", path: "src/game.js", choice: "manual", content: "resolved text" });
  assert.equal(document.querySelectorAll(".conflict").length, 0);
  assert.equal(document.querySelector("#resume").disabled, false);
});

test("completed sync refreshes the local and cloud change summary", async t => {
  const { document, calls, state } = await setup(t);
  assert.match(document.querySelector("#changes").textContent, /本地 1 个文件/);
  document.querySelector("#upload").click(); await tick();
  document.querySelector("#overwrite-confirm").click(); await tick();
  state.phase = "ready"; state.head = "synced-commit";
  await new Promise(resolve => setTimeout(resolve, 1600));
  assert.match(document.querySelector("#changes").textContent, /本地 0 个文件/);
  assert.equal(calls.filter(call => call.method === "project.inspect").length, 2);
});

test("retries a failed change refresh on the next poll", async t => {
  const { document, calls, state } = await setup(t, {}, 1);
  document.querySelector("#upload").click(); await tick();
  document.querySelector("#overwrite-confirm").click(); await tick();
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
  assert.equal(calls.filter(c => c.method === "project.inspect").at(-1).params.project, "games/鱼塘 小馆");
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
  assert.equal(document.querySelector("#upload").disabled, false);
});


test("a cloud inspection failure keeps the selected local project accessible for unbinding", async t => {
  const { document, calls, state } = await setup(t, {}, 0, (method, params) => method === "project.inspect" && params.project === "games"
    ? { ok: false, error: { message: "云端游戏不存在" } } : undefined);
  state.projectId = "games"; state.title = "Selected game";
  document.querySelector("#project").value = "games";
  document.querySelector("#inspect").click(); await tick();
  assert.equal(document.querySelector("#project").value, "games");
  assert.equal(document.querySelector("#title").value, "Selected game");
  assert.match(document.querySelector("#project-error").textContent, /云端游戏不存在/);
  assert.equal(document.querySelectorAll("#files li").length, 0);
  document.querySelector("#unbind").click(); await tick();
  assert.equal(calls.at(-1).params.project, "games");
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


test("bound project opens its cloud room in the selected environment", async t => {
  const { document, calls } = await setup(t, { binding: { gameId: "game", roomPath: "/coop/game" } });
  document.querySelector("#room").click(); await tick();
  const call = calls.find(call => call.method === "open.room");
  assert.equal(call.params.environment, "https://zero-staging.alayalab.ai");
  assert.equal(call.params.project, ".");
});


test("migrated helper state exposes no personal scope, conflict or recovery actions", async t => {
  const { document, view, state } = await setup(t, { binding: { helpRequestId: "help_1", gameId: "game", roomPath: "/coop/game" }, phase: "conflicts", recoveryRequired: true, conflicts: ["index.html"] });
  assert.equal(document.querySelector("#help-migration").hidden, false);
  assert.equal(document.querySelector("#nav-settings").disabled, true);
  assert.equal(document.querySelector("#sync-operations").hidden, true);
  view.render(state, false);
  assert.equal(document.querySelector("#sync-operations").hidden, true);
  assert.equal(document.querySelector("#room").disabled, true);
});

test("delivery can return to its lobby when the selected environment is unavailable", async t => {
  const { document, calls } = await setup(t, {}, 0, method => method === "status" ? { ok: false, error: { message: "offline" } } : undefined, true);
  document.querySelector("#back-lobby").click(); await tick();
  assert.equal(calls.some(call => call.method === "help.lobby"), true);
});


const graveyard = { title: "GRAVEYARD SHIFT", titleHint: "graveyard-shift", presentation: {
  title: "GRAVEYARD SHIFT", language: "en", description: "Guard the graveyard.", localizedTitles: { ja: "墓地の夜勤" },
  detectedFrom: "project.godot", supportedLanguages: ["zh", "en", "zh-Hant", "es", "ja", "ko"],
} };

test("root identity, upload preview and existing language names are explicit", async t => {
  const { document } = await setup(t, graveyard);
  assert.equal(document.querySelector("#project-name").textContent, "graveyard-shift");
  assert.equal(document.querySelector("#current-path").textContent, "graveyard-shift");
  assert.match(document.querySelector("#title-source").textContent, /project.godot/);
  assert.match(document.querySelector("#supported-languages").textContent, /6 种语言/);
  assert.equal(document.querySelector("#advanced").open, false);
  assert.equal(document.querySelector("#name-ja").value, "墓地の夜勤");
  assert.equal(document.querySelector("#name-es").value, "GRAVEYARD SHIFT");
  assert.match(document.querySelector("#upload-preview").textContent, /先构建 Web，再上传源码与私有试玩/);
  assert.equal(document.querySelector("#cancel").hidden, true);
});

test("saving retains the complete edited presentation and never translates", async t => {
  const { document, calls, state, view } = await setup(t, graveyard);
  const title = document.querySelector("#title");
  title.value = "NIGHT SHIFT"; title.dispatchEvent(new document.defaultView.Event("input"));
  document.querySelector("#name-ja").value = "夜勤";
  view.render(state, false);
  assert.equal(title.value, "NIGHT SHIFT", "polls preserve unsaved edits");
  assert.equal(document.querySelector("#upload").disabled, false);
  document.querySelector("#configure").click(); await tick();
  const saved = calls.find(c => c.method === "project.configure").params.presentation;
  assert.equal(saved.title, "NIGHT SHIFT");
  assert.equal(saved.description, "Guard the graveyard.");
  assert.equal(saved.language, "en");
  assert.equal(saved.localizedTitles.es, "NIGHT SHIFT");
  assert.equal(saved.localizedTitles.ja, "夜勤");
  assert.equal(Object.keys(saved.localizedTitles).length, 6);
  assert.equal(calls.some(c => c.method === "presentation.localize"), false);
});

test("missing name uses the folder as a hint and failed inspection blocks confirmation", async t => {
  const { document } = await setup(t, { title: "", titleHint: "unnamed-game", configured: false }, 0,
    method => method === "project.inspect" ? { ok: false, error: { message: "cannot inspect" } } : undefined);
  assert.equal(document.querySelector("#title").value, "");
  assert.equal(document.querySelector("#title").placeholder, "unnamed-game");
  assert.equal(document.querySelector("#configure").disabled, true);
  assert.equal(document.querySelector("#upload").disabled, true);
});


test("existing target requires explicit selection and binding before source upload", async t => {
  const games = [{ gameId: "cloud-existing", title: "Cloud Original", engine: "godot", hasSource: true, busy: false }];
  const { document, calls, state } = await setup(t, graveyard, 0, (method, params) => {
    if (method === "games.list") return { ok: true, value: { items: games, accountId: "owner", server: "https://zero-staging.alayalab.ai" } };
    if (method === "project.bind") { state.binding = { gameId: params.gameId, title: "Cloud Original", roomPath: "/coop/existing" }; return { ok: true, value: { state: structuredClone(state) } }; }
  });
  const radio = document.querySelector("#mode-existing"); radio.checked = true; radio.dispatchEvent(new document.defaultView.Event("change")); await tick();
  assert.equal(document.querySelector("#upload").disabled, true);
  assert.equal(document.querySelector("#configure").disabled, true, "no implicit first game selection");
  const select = document.querySelector("#existing-game"); select.value = "cloud-existing"; select.dispatchEvent(new document.defaultView.Event("change"));
  assert.match(document.querySelector("#preview-target").textContent, /Cloud Original · cloud-existing · Staging/);
  document.querySelector("#configure").click(); await tick();
  assert.equal(calls.some(c => c.method === "project.bind" && c.params.gameId === "cloud-existing"), true);
  assert.equal(document.querySelector("#upload").disabled, false);
  document.querySelector("#upload").click(); await tick();
  assert.match(document.querySelector("#overwrite-scope").textContent, /完整替换/);
  document.querySelector("#overwrite-cancel").click(); await tick();
  assert.equal(calls.some(c => c.method === "task.start"), false);
});

test("pull confirmation identifies the folder and sends the cloud to local direction", async t => {
  const { document, calls } = await setup(t, { ...graveyard, binding: { gameId: "cloud-game", title: "Cloud Name", roomPath: "/coop/game" } });
  document.querySelector("#pull").click(); await tick();
  assert.match(document.querySelector("#overwrite-title").textContent, /云端 → 本地/);
  assert.match(document.querySelector("#overwrite-target").textContent, /graveyard-shift.*Cloud Name.*cloud-game/);
  assert.equal(document.querySelector("#title").disabled, true);
  document.querySelector("#overwrite-confirm").click(); await tick();
  assert.equal(calls.find(c => c.method === "task.start").params.overwriteDirection, "cloud_to_local");
});

test("logged out controls share the same account requirement", async t => {
  const { document } = await setup(t, graveyard, 0, method => method === "status" ? { ok: true, value: { connected: false, server: "https://zero-staging.alayalab.ai" } } : undefined);
  assert.equal(document.querySelector("#upload").disabled, true);
  assert.equal(document.querySelector("#pull").disabled, true);
  assert.match(document.querySelector("#upload-hint").textContent, /连接 Gear Zero 账号/);
  assert.match(document.querySelector("#pull-hint").textContent, /连接 Gear Zero 账号/);
});

test("cloud changes cancel an open confirmation rather than applying it to another revision", async t => {
  const { document, calls, state, view } = await setup(t, { ...graveyard, binding: { gameId: "game", title: "Original", roomPath: "/coop/game" }, head: "old" });
  document.querySelector("#upload").click(); await tick();
  state.head = "changed"; view.render(state, false); await tick();
  assert.equal(document.querySelector("#overwrite-review").hidden, true);
  assert.equal(calls.some(c => c.method === "task.start"), false);
});

test("late detection fills presentation before an ordinary save", async t => {
  const { document, calls } = await setup(t, { presentation: null }, 0, method => method === "project.inspect"
    ? { ok: true, value: { state: { projectId: "project", title: "Little Forest", configured: true, build: { kind: "static", outputDir: "." }, server: "https://zero-staging.alayalab.ai", phase: "idle", log: [], conflicts: [],
      presentation: { title: "Little Forest", language: "en", description: "Original description.", localizedTitles: { ja: "既存の日本語名" } } }, files: [{ path: "index.html", size: 100 }] } } : undefined);
  assert.equal(document.querySelector("#description").value, "Original description.");
  assert.equal(document.querySelector("#name-ja").value, "既存の日本語名");
  document.querySelector("#configure").click(); await tick();
  const saved = calls.find(c => c.method === "project.configure").params.presentation;
  assert.equal(saved.description, "Original description.");
  assert.equal(saved.localizedTitles.ja, "既存の日本語名");
});


test("post-download detection locks edits until metadata and manifest arrive together", async t => {
  let finishInspect, polls = 0;
  const pending = new Promise(resolve => { finishInspect = resolve; });
  const state = { projectId: "downloaded", title: "Downloaded", configured: false, presentation: null, build: { kind: "static", outputDir: "." }, server: "https://zero-staging.alayalab.ai", phase: "downloading", action: "download", log: [], conflicts: [], binding: { gameId: "cloud", roomPath: "/coop/cloud" } };
  const { document } = await setup(t, state, 0, method => {
    if (method === "task.poll") {
      if (++polls > 1) { state.phase = "ready"; state.head = "download-head"; }
      return { ok: true, value: { state: structuredClone(state), active: polls === 1 } };
    }
    if (method === "project.inspect") return pending;
  });
  await new Promise(resolve => setTimeout(resolve, 1600));
  assert.equal(document.querySelector("#title").disabled, true);
  assert.equal(document.querySelector("#configure").disabled, true);
  finishInspect({ ok: true, value: { state: { ...state, presentation: { title: "Downloaded", language: "en", description: "Original description.", localizedTitles: { ja: "既存の日本語名" } } }, files: [{ path: "index.html", size: 100 }] } });
  await tick();
  assert.equal(document.querySelector("#title").disabled, false);
  assert.equal(document.querySelector("#description").value, "Original description.");
  assert.equal(document.querySelector("#name-ja").value, "既存の日本語名");
});

test("unreadable exclusions show a lower bound without blocking source upload", async t => {
  const { document } = await setup(t, graveyard, 0, method => method === "project.excludedStats" ? { ok: true, value: { excludedFiles: 3, bytes: 100, truncated: true, unreadable: true } } : undefined);
  assert.match(document.querySelector("#preview-excluded").textContent, /至少 3/);
  assert.match(document.querySelector("#excluded-size").textContent, /部分排除内容无法读取/);
  assert.equal(document.querySelector("#upload").disabled, false);
});


test("sync requires a daemon that builds Web before uploading", async t => {
  const { document, calls } = await setup(t, {}, 0, method => method === "status" ? { ok: true, value: { connected: true, sourcePush: true, server: "https://zero-staging.alayalab.ai" } } : undefined);
  assert.equal(document.querySelector("#upload").disabled, true);
  assert.match(document.querySelector("#upload-hint").textContent, /Web 构建.*更新 Gear Cadre/);
  document.querySelector("#upload").click(); await tick();
  assert.equal(calls.some(c => c.method === "task.start"), false);
});

test("Web build shows progress without claiming any upload has happened", async t => {
  const { document, view, state } = await setup(t, { action: "push", phase: "building", phaseStartedAt: Date.now() - 65000 });
  view.render(state, true);
  assert.equal(document.querySelector("#progress-card").hidden, false);
  assert.match(document.querySelector("#phase").textContent, /构建/);
  assert.match(document.querySelector("#progress-timing").textContent, /已用时 1 分/);
  assert.match(document.querySelector("#upload-summary").textContent, /构建和实机截图通过后才会上传/);
  assert.equal(document.querySelector("#sync-progress").hasAttribute("value"), false);
  assert.equal(document.querySelector("#cancel").hidden, false);
  assert.equal(document.querySelector("#open-result").hidden, true);
});

test("playable upload success identifies a playable version, while old source receipts stay distinct", async t => {
  const { document, view, state } = await setup(t, { action: "push", phase: "ready", serverStatus: "ready", binding: { gameId: "g", roomPath: "/coop/g", versionId: "v1" } });
  assert.match(document.querySelector("#phase").textContent, /私有试玩已就绪/);
  assert.match(document.querySelector("#version").textContent, /私有试玩版本 v1/);
  assert.equal(document.querySelector("#open-result").hidden, false);
  state.operation = "legacy-source"; state.lastPush = { operationId: "legacy-source", versionId: null }; view.render(state, false);
  assert.match(document.querySelector("#phase").textContent, /源码已同步.*未构建试玩/);
});

for (const delivery of [false, true]) test(`English sync keeps names literal and confirms overwrite direction (delivery=${delivery})`, async t => {
  const { document, view, state, calls } = await setup(t, { title: "工作区根目录 {0}", binding: { gameId: "game", title: "云端游戏", roomPath: "/coop/game" } }, 0, () => undefined, delivery, "en-US");
  assert.equal(document.documentElement.lang, "en");
  assert.equal(document.querySelector("#title").value, delivery ? "工作区根目录 {0}" : "云端游戏");
  assert.equal(document.querySelector("#binding-name").textContent, "云端游戏");
  assert.match(document.querySelector("#upload").textContent, delivery ? /Deliver source/ : /Review and upload/);
  assert.equal(document.querySelector("#environment-select").getAttribute("aria-label"), "Sync environment");
  assert.match(document.querySelector("#preview-kind").textContent, /Static HTML/);
  await tick(); document.querySelector("#pull").click(); await tick();
  assert.equal(document.querySelector("#overwrite-title").textContent, "Confirm cloud → local");
  assert.match(document.querySelector("#overwrite-scope").textContent, /overwritten or deleted/);
  assert.match(document.querySelector("#overwrite-exclusions").textContent, /credentials and recovery folders stay local/);
  assert.equal(calls.some(c => c.method === "task.start"), false);
  document.querySelector("#overwrite-confirm").click(); await tick();
  assert.equal(calls.find(c => c.method === "task.start").params.overwriteDirection, "cloud_to_local");
  state.phase = "downloading"; state.action = "pull";
  state.sourceRequest = { stage: "snapshot", startedAt: Date.now() - 35000, elapsedMs: null };
  view.render(state, true);
  assert.equal(document.querySelector("#phase").textContent, "Preparing cloud source");
  assert.match(document.querySelector("#progress-timing").textContent, /Elapsed:/);
  state.build.kind = "future-web";
  view.render(state, true);
  assert.match(document.querySelector("#preview-kind").textContent, /future-web/);
});

test("locale fallback and catalog interpolation preserve literal values", () => {
  const dom = new JSDOM("<html><body></body></html>");
  try {
    assert.equal(viewLocale(dom.window.document.body, "zh-Hant"), "zh-CN");
    assert.equal(viewLocale(dom.window.document.body, "en-GB"), "en");
    assert.equal(viewLocale(dom.window.document.body, "ja"), "en");
    assert.equal(translator("zh-Hans")("关闭"), "关闭");
    assert.equal(translator("zh-TW")("关闭"), "关闭");
    const t = translator("en");
    assert.equal(t("已连接：{0}", "<img>{0}$&"), "Connected: <img>{0}$&");
    assert.equal(t("__proto__"), "__proto__");
    assert.equal(t("Unknown backend detail"), "Unknown backend detail");
    for (const [source, translated] of Object.entries(en)) {
      assert.deepEqual(translated.match(/\{\d+\}/g)?.sort() ?? [], source.match(/\{\d+\}/g)?.sort() ?? [], source);
    }
  } finally { dom.window.close(); }
});


test("shows connection status while awaiting the host and respects disposal", async () => {
  const dom = new JSDOM("<html lang='en'><body></body></html>");
  let connected;
  const view = new SyncView(dom.window.document.body, {
    connect: () => new Promise(resolve => { connected = resolve; }),
    dispose() {}, async call() { throw new Error("disposed view must not call the host"); },
  });
  try {
    const starting = view.start();
    assert.equal(dom.window.document.querySelector('[role="status"]').textContent, "Connecting…");
    view.dispose(); connected(); await starting;
    assert.equal(dom.window.document.querySelector("main"), null);
  } finally { view.dispose(); dom.window.close(); }
});

test("personal cloud names are read-only after binding and refresh independently of local titles", async t => {
  const { document, state, calls } = await setup(t, { title: "Local draft", binding: { gameId: "game_original", title: "Cloud original", roomPath: "/coop/original" } });
  const title = document.querySelector("#title");
  assert.equal(title.readOnly, true);
  assert.equal(title.value, "Cloud original");
  assert.equal(document.querySelector("#side-project-name").textContent, "Cloud original");
  assert.equal(document.querySelector("#advanced").hidden, true);
  document.querySelector("#configure").click(); await tick();
  const params = calls.find(c => c.method === "project.configure").params;
  assert.equal(params.title, "Local draft");
  assert.equal(params.presentation, undefined);
  state.binding.title = "Cloud renamed";
  document.querySelector("#inspect").click(); await tick();
  assert.equal(title.value, "Cloud renamed");
  delete state.binding.title;
  document.querySelector("#inspect").click(); await tick();
  assert.equal(title.placeholder, "名称待刷新");
  assert.equal(title.value, "");
  document.querySelector("#unbind").click(); await tick();
  assert.equal(title.readOnly, false);
  assert.match(document.querySelector("#title-source").textContent, /仅用于首次上传/);
});

test("upload confirms once, then saves the target and starts a new playable version", async t => {
  const { document, calls } = await setup(t, { configured: false });
  document.querySelector("#upload").click(); await tick();
  assert.equal(document.querySelector("#overwrite-review").hidden, false);
  assert.equal(calls.some(c => ["project.configure", "task.start"].includes(c.method)), false);
  document.querySelector("#overwrite-cancel").click(); await tick();
  assert.equal(calls.some(c => ["project.configure", "task.start"].includes(c.method)), false);
  document.querySelector("#upload").click(); await tick();
  document.querySelector("#overwrite-confirm").click(); await tick();
  assert.deepEqual(calls.filter(c => ["project.configure", "task.start"].includes(c.method)).map(c => c.method), ["project.configure", "task.start"]);
  assert.equal(calls.find(c => c.method === "task.start").params.action, "upload");
});


test("an unnamed local project can upload a new version of a selected game", async t => {
  const game = { gameId: "existing", title: "Cloud original", engine: "threejs", hasSource: true, busy: false };
  const { document, calls } = await setup(t, { title: "", configured: false }, 0, method => method === "games.list" ? { ok: true, value: { items: [game], accountId: "owner", server: "https://zero-staging.alayalab.ai" } } : undefined);
  const radio = document.querySelector("#mode-existing"); radio.checked = true; radio.dispatchEvent(new document.defaultView.Event("change")); await tick();
  const select = document.querySelector("#existing-game"); select.value = game.gameId; select.dispatchEvent(new document.defaultView.Event("change"));
  assert.equal(document.querySelector("#game-title-label").hidden, true);
  assert.equal(document.querySelector("#upload").disabled, false);
  document.querySelector("#upload").click(); await tick();
  document.querySelector("#overwrite-confirm").click(); await tick();
  assert.equal(calls.find(c => c.method === "project.configure").params.title, game.title);
  assert.equal(calls.some(c => c.method === "task.start"), true);
});

test("a blocker discovered during configure stops the confirmed upload before binding", async t => {
  const { document, calls } = await setup(t, {}, 0, method => method === "project.configure" ? { ok: true, value: { files: [], uploadBlocker: { code: "invalid", message: "New build error" } } } : undefined);
  document.querySelector("#upload").click(); await tick();
  document.querySelector("#overwrite-confirm").click(); await tick();
  assert.equal(calls.some(c => ["project.bind", "task.start"].includes(c.method)), false);
  assert.match(document.querySelector("#notice").textContent, /New build error/);
});

test("cloud commit controls remain hidden across flow and elapsed-time renders", async t => {
  const { document, view, state } = await setup(t);
  Object.assign(state, { action: "push", phase: "finalizing", serverJob: "job", serverStatus: "committing" });
  view.render(state, true);
  assert.equal(document.querySelector("#cancel").hidden, true);
  view.renderFlow(); view.renderProgress();
  assert.equal(document.querySelector("#cancel").hidden, true);
});


test("folder flow handoffs wait for confirmation and survive unrelated status reads", async t => {
  let selection;
  const { document, view, calls } = await setup(t, {}, 0, method => method === "status" && selection ? { ok: true, value: { server: "https://zero-staging.alayalab.ai", connected: true, playableUpload: true, accountId: "owner", ...selection } } : undefined);
  document.querySelector("#upload").click(); await tick();
  selection = { selectedProject: "games/pond", selectedFlow: "download", flowRequest: 1 };
  await view.checkCloudIdentity();
  assert.equal(document.querySelector("#overwrite-review").hidden, false);
  assert.equal(document.querySelector("#project").value, ".");
  document.querySelector("#overwrite-cancel").click(); await tick();
  await view.call("status");
  await view.checkCloudIdentity();
  assert.equal(document.querySelector("#project").value, "games/pond");
  assert.match(document.querySelector("#cloud-target").textContent, /games\/pond/);
  assert.equal(document.querySelector(".app-shell").dataset.flow, "download");
  assert.equal(calls.some(c => c.method === "task.start"), false);
  document.querySelector("#upload-open").click(); await tick();
  await view.checkCloudIdentity();
  assert.equal(document.querySelector(".app-shell").dataset.flow, "upload", "the same request is applied only once");
});


test("custom cover rejects invalid files and clears drafts when version, game or account changes", async t => {
  let accountId = "owner";
  let publication = { uploadedVersion: { id: "v1", number: 1 }, cover: {assetId: "old"} };
  const { document, view, state, calls } = await setup(t, {phase:"ready", binding:{gameId:"game"}, publication}, 0, method => {
    if (method === "status") return {ok:true,value:{connected:true,accountId,server:"https://zero-staging.alayalab.ai",capabilities:{publicationChoices:1,customCoverUpload:1}}};
    if (method === "games.get") return {ok:true,value:{publication}};
  });
  const input = document.querySelector("#custom-cover-file");
  async function choose(file) {
    Object.defineProperty(input, "files", {configurable:true,value:[file]});
    input.dispatchEvent(new document.defaultView.Event("change")); await tick(); await tick();
  }
  for (const file of [new document.defaultView.File(["svg"], "cover.svg", {type:"image/svg+xml"}), new document.defaultView.File([new Uint8Array(8*1024*1024+1)], "big.png", {type:"image/png"})]) {
    await choose(file);
    assert.equal(document.querySelector("#custom-cover-save").disabled, true);
    assert.match(document.querySelector("#notice").textContent, /8 MiB/);
  }
  const valid = () => new document.defaultView.File(["picture"], "cover.png", {type:"image/png"});
  for (const change of ["version", "game", "account"]) {
    await choose(valid()); assert.equal(document.querySelector("#custom-cover-save").disabled, false);
    if (change === "version") publication = {...publication, uploadedVersion:{id:"v2",number:2}};
    if (change === "game") state.binding = {gameId:"other"};
    if (change === "account") { accountId = "other"; await view.call("status"); }
    view.render({...state, publication}, false);
    assert.equal(document.querySelector("#custom-cover-save").disabled, true, change);
    assert.equal(document.querySelector("#custom-cover-preview").hidden, true, change);
    await tick();
  }
  assert.equal(calls.some(c => c.method === "cover.upload"), false);
});


test("current and legacy production environments remain distinct", async t => {
  const { document } = await setup(t);
  const options = Array.from(document.querySelectorAll("#environment-select option"));
  assert.equal(options.find(o => o.value === "https://gearzero.ai")?.textContent, "Prod");
  assert.equal(options.find(o => o.value === "https://zero.alayalab.ai")?.textContent, "Legacy production");
});
