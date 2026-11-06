import assert from "node:assert/strict";
import { test } from "node:test";
import { JSDOM } from "jsdom";
import { HelpView } from "./help-view.ts";

const tick = () => new Promise(resolve => setTimeout(resolve, 25));
async function setup(t, overrides = {}, locale = "zh-CN") {
  const dom = new JSDOM("<html lang='zh-CN'><body></body></html>");
  const row = { id: "help_1", gameId: "game_1", title: "Game", roomName: "Side room", description: "<img src=x onerror=alert(1)>", status: "claimed", helperId: "helper", summary: "", busy: false, createdAt: "2026-09-10T00:00:00Z" };
  const values = { status: { connected: true, server: "http://127.0.0.1:8082", accountId: "helper", canAssistRooms: true, capabilities: { roomAssistance: true } },
    "help.list": { items: [row] }, "help.detail": row, "help.messages": { items: [], cursor: 0 }, "help.roots": { items: ["/games"] },
    "help.project": { state: { phase: "ready", action: "download" }, path: "/games/fix", active: false }, ...overrides };
  const calls = [];
  const view = new HelpView(dom.window.document.body, { locale, connect: async () => {}, dispose: () => {}, call: async (method, params) => {
    calls.push({ method, params }); const value = values[method]; if (value instanceof Error) return { ok: false, error: { message: value.message, code: value.code } };
    return { ok: true, value: typeof value === "function" ? await value(params) : value ?? {} };
  } });
  t.after(() => { view.dispose(); dom.window.close(); });
  await view.start();
  return { view, values, calls, document: dom.window.document };
}
async function select(document) { document.querySelector("#requests button").click(); await tick(); }

test("returning from a task restores focus to the search field", async t => {
  const { document } = await setup(t);
  await select(document);
  document.querySelector("#detail-back").click(); await tick();
  assert.equal(document.querySelector("#detail").hidden, true);
  assert.equal(document.querySelector("#search").disabled, false);
  assert.equal(document.activeElement, document.querySelector("#search"));
});

for (const [value, notice] of [
  [{ saved: true, confirmed: true }, "Attachment saved."],
  [{ saved: false, confirmed: false }, "Attachment save cancelled."],
  [{ saved: true, confirmed: false }, "Download requested. Check your browser downloads."],
]) test(`attachment save uses the host and reports ${notice}`, async t => {
  let finish;
  const saving = new Promise(resolve => { finish = resolve; });
  const { document, calls } = await setup(t, {
    "help.messages": { items: [{ id: "message_1", content: "Reference", attachments: [{ id: "image_1", fileName: "basket.webp", sizeBytes: 2 }] }], cursor: 1 },
    "help.attachment.save": () => saving,
  }, "en");
  await select(document);
  document.querySelector("#messages button").click(); await tick();
  assert.equal(document.querySelector("#notice").textContent, "Downloading attachment. Choose a save location when prompted.");
  assert.equal(document.querySelector("#search").disabled, true);
  assert.equal(document.querySelector("#status-filter").disabled, true);
  document.querySelector("#detail-back").click();
  assert.equal(document.querySelector("#detail").hidden, false);
  finish(value); await tick();
  assert.equal(document.querySelector("#search").disabled, false);
  assert.equal(document.querySelector("#notice").textContent, notice);
  assert.equal(document.querySelector("#detail").hidden, false);
  assert.equal(document.querySelectorAll("a[download]").length, 0);
  assert.equal(calls.filter(c => c.method === "help.attachment").length, 0);
  assert.deepEqual(calls.find(c => c.method === "help.attachment.save").params, {
    server: "http://127.0.0.1:8082", accountId: "helper", environment: "http://127.0.0.1:8082", requestId: "help_1", attachmentId: "image_1", fileName: "basket.webp", sizeBytes: 2,
  });
});

test("bounty cards show public identity and disable self-claim", async t => {
  const row = { id: "help_1", status: "open", requesterId: "helper", requester: { displayName: "小林", avatarSeed: "lin" }, bountyCoins: 350, settlementStatus: "held", title: "Game", roomName: "Main", description: "Fix jump", createdAt: "2026-09-10T00:00:00Z" };
  const { document, calls } = await setup(t, { "help.list": { items: [row] }, "help.detail": row });
  assert.match(document.querySelector("#requests").textContent, /小林/);
  assert.match(document.querySelector("#requests").textContent, /350 金币/);
  await select(document);
  assert.equal(document.querySelector("#claim").disabled, true);
  assert.match(document.querySelector("#claim-reason").textContent, /不能接管自己/);
  document.querySelector("#profile").click(); await tick();
  assert.equal(calls.find(c => c.method === "help.profile").params.requestId, "help_1");
});

test("claim failures use understandable Chinese", async t => {
  const row = { id: "help_1", status: "open", requesterId: "owner", title: "Game", roomName: "Main", description: "Fix jump", createdAt: "2026-09-10T00:00:00Z" };
  const { document } = await setup(t, { "help.list": { items: [row] }, "help.detail": row, "help.claim": Object.assign(new Error("Another helper must take this request"), { code: "help_self_claim" }) });
  await select(document);
  assert.equal(document.querySelector("#claim").hidden, false);
  assert.equal(document.querySelector("#claim").disabled, false);
  document.querySelector("#claim").click(); await tick();
  assert.match(document.querySelector("#notice").textContent, /不能接管自己/);
});

test("lifecycle messages show Chinese actions, summary and settlement", async t => {
  const events = ["claimed", "complete", "reclaim"].map((action, index) => ({
    id: `event_${index}`, role: "system", content: "Room assistance: raw", attachments: [],
    assistanceEvent: { action, actorName: "小林", summary: action === "complete" ? "修好了跳跃" : "", bountyCoins: 350, settlementStatus: action === "complete" ? "paid" : action === "reclaim" ? "refunded" : "held" },
  }));
  const { document } = await setup(t, { "help.messages": { items: events, cursor: 3 } });
  await select(document);
  const text = document.querySelector("#messages").textContent;
  assert.match(text, /小林已接管房间/);
  assert.match(text, /修好了跳跃/);
  assert.match(text, /350 金币已奖励协助者/);
  assert.match(text, /350 金币已全额退还求助者/);
  assert.doesNotMatch(text, /Room assistance: raw/);
});

test("device approval uses the real daemon identity response and stops polling the consumed code", async t => {
  const { document, values, calls, view } = await setup(t, { "auth.start": { userCode: "ABCD" }, "auth.poll": { id: "helper", name: "Helper" } });
  document.querySelector("#connect").click(); await tick();
  assert.equal(calls.filter(c => c.method === "auth.poll").length, 1);
  values["auth.poll"] = Object.assign(new Error("Device code consumed"), { code: "LOGIN_REQUIRED" });
  await view.refresh();
  assert.equal(calls.filter(c => c.method === "auth.poll").length, 1);
  assert.equal(document.querySelector("#connection").textContent, "");
  assert.equal(document.querySelector("#code").textContent, "");
});

for (const permissionLoss of [false, true]) for (const empty of [false, true]) test(`same-account ${permissionLoss ? "permission recovery" : "reconnection"} restores the ${empty ? "empty status" : "task cards"}`, async t => {
  const { document, values, view } = await setup(t, empty ? { "help.list": { items: [] } } : {});
  const connected = values.status;
  const expected = document.querySelector("#list-status").textContent;
  values.status = permissionLoss ? { ...connected, canAssistRooms: false } : { ...connected, connected: false };
  await view.refresh();
  assert.equal(document.querySelector("#requests").children.length, 0);
  assert.match(document.querySelector("#list-status").textContent, permissionLoss ? /没有房间协助权限/ : /连接后/);
  values.status = connected;
  await view.refresh();
  assert.equal(document.querySelector("#requests").children.length, empty ? 0 : 1);
  assert.equal(document.querySelector("#list-status").textContent, expected);
});

test("machine lobby needs no selected project; downloaded source alone cannot complete", async t => {
  const { document, calls } = await setup(t);
  await select(document);
  assert.equal(calls.find(c => c.method === "status").params.project, undefined);
  assert.equal(document.querySelector("#complete").disabled, true);
  assert.equal(document.querySelector("#project-open").hidden, false);
  assert.match(document.querySelector("#description").textContent, /<img/);
  assert.equal(document.querySelector("#description img"), null);
});

test("an interrupted initial writeback exposes recovery before the project was imported", async t => {
  const { document, calls, values, view } = await setup(t, { "help.project": { state: { phase: "interrupted", recoveryRequired: true }, active: false } });
  await select(document);
  assert.equal(document.querySelector("#project-open").hidden, true);
  assert.equal(document.querySelector("#recover").hidden, false);
  document.querySelector("#recover").click(); await tick();
  assert.equal(calls.filter(c => c.method === "help.recover").length, 1);
  values["help.project"] = { state: { phase: "interrupted", recoveryRequired: false }, active: false };
  await view.refresh(); assert.equal(document.querySelector("#resume").hidden, false);
  assert.equal(document.querySelector("#complete").disabled, true);
  values["help.project"] = { state: { phase: "interrupted", head: "previous-upload", recoveryRequired: true }, active: false };
  await view.refresh(); assert.equal(document.querySelector("#project-open").hidden, false);
});

test("only finished playable delivery enables completion; server summary is sent with grant identity", async t => {
  const { document, values, calls, view } = await setup(t, { "help.project": { state: { phase: "ready", helpImportId: "import_1" } } });
  await select(document);
  assert.equal(document.querySelector("#complete").disabled, false);
  document.querySelector("#summary").value = "Fixed jump; verified gameplay";
  document.querySelector("#complete").click(); await tick();
  assert.deepEqual(calls.find(c => c.method === "help.complete").params, { server: "http://127.0.0.1:8082", accountId: "helper", requestId: "help_1", summary: "Fixed jump; verified gameplay", environment: "http://127.0.0.1:8082" });
  values["help.project"] = { state: { phase: "interrupted", helpImportId: "import_1", recoveryRequired: true } };
  await view.refresh(); assert.equal(document.querySelector("#complete").disabled, true);
});

test("account change and owner reclaim erase cached conversation", async t => {
  const { document, values, view } = await setup(t, { "help.messages": { items: [{ id: "msg_1", content: "private conversation", author: { displayName: "Owner" }, attachments: [] }], cursor: 1 } });
  await select(document); assert.match(document.querySelector("#messages").textContent, /private conversation/);
  values["help.detail"] = { ...values["help.detail"], status: "revoked" };
  await view.refresh(); assert.equal(document.querySelector("#messages").textContent, ""); assert.equal(document.querySelector("#work").hidden, true);
  values.status = { ...values.status, accountId: "other", canAssistRooms: false };
  await view.refresh(); assert.equal(document.querySelector("#requests").textContent, ""); assert.equal(document.querySelector("#detail").hidden, true);
});

test("lost message reply retries the same key and does not run AI", async t => {
  const error = Object.assign(new Error("Connection lost"), { code: "NETWORK" });
  const { document, calls } = await setup(t, { "help.message": error });
  await select(document); document.querySelector("#message").value = "@Gear fixing now";
  document.querySelector("#send").click(); await tick(); document.querySelector("#send").click(); await tick();
  const messages = calls.filter(c => c.method === "help.message");
  assert.equal(messages.length, 2); assert.equal(messages[0].params.clientMessageId, messages[1].params.clientMessageId);
  assert.equal(calls.some(c => c.method.includes("task.start")), false);
});

test("download completion imports once and opens the project without marking assistance complete", async t => {
  const { document, values, calls, view } = await setup(t, { "help.project": Object.assign(new Error("Download first"), { code: "HELP_NOT_DOWNLOADED" }) });
  await select(document); document.querySelector("#download").click(); await tick();
  assert.equal(calls.find(c => c.method === "help.download").params.parent, "/games");
  values["help.project"] = { state: { phase: "ready" }, path: "/games/fix" };
  await view.refresh(); await view.refresh();
  assert.equal(calls.filter(c => c.method === "help.open").length, 1);
  assert.equal(calls.some(c => c.method === "help.complete"), false);
});


test("missing local project keeps the room and offers an explicit fresh download", async t => {
  const unavailable = Object.assign(new Error("本地目录已移动，原有文件不会被删除。"), { code: "HELP_LOCAL_UNAVAILABLE" });
  const { document, values, calls, view } = await setup(t, { "help.project": unavailable });
  await select(document);
  assert.equal(document.querySelector("#detail").hidden, false);
  assert.equal(document.querySelector("#forget").hidden, false);
  assert.equal(document.querySelector("#download-form").hidden, true);
  assert.equal(document.querySelector("#complete").disabled, true);
  assert.match(document.querySelector("#project-error").textContent, /原有文件不会被删除/);
  values["help.forget"] = () => { values["help.project"] = Object.assign(new Error("Download first"), { code: "HELP_NOT_DOWNLOADED" }); return {}; };
  document.querySelector("#forget").click(); await tick();
  assert.equal(calls.filter(c => c.method === "help.forget").length, 1);
  assert.equal(document.querySelector("#download-form").hidden, false);
  assert.equal(document.querySelector("#forget").hidden, true);
  values["help.project"] = unavailable;
  values["help.forget"] = Object.assign(new Error("旧项目还有待确认的上传"), { code: "TASK_PENDING" });
  await view.refresh(); document.querySelector("#forget").click(); await tick();
  assert.match(document.querySelector("#notice").textContent, /待确认的上传/);
  assert.equal(document.querySelector("#download-form").hidden, true);
});

for (const phase of ["scope", "conflicts"]) test(`initial download ${phase} opens delivery for review instead of blind resume`, async t => {
  const { document } = await setup(t, { "help.project": { state: { phase, action: "download" }, path: "/games/fix", active: false } });
  await select(document);
  assert.equal(document.querySelector("#project-open").hidden, false);
  assert.equal(document.querySelector("#resume").hidden, true);
  assert.match(document.querySelector("#project-status").textContent, /交付面板/);
  assert.equal(document.querySelector("#complete").disabled, true);
});

test("active initial scope preparation cannot open a not-yet-ready project", async t => {
  const { document } = await setup(t, { "help.project": { state: { phase: "scope", action: "download" }, path: "/games/fix", active: true } });
  await select(document);
  assert.equal(document.querySelector("#project-open").hidden, true);
  assert.equal(document.querySelector("#resume").hidden, true);
});

test("English assistant translates lifecycle and permission errors while preserving user text", async t => {
  const row = { id: "help_1", status: "claimed", requesterId: "owner", helperId: "helper", requester: { displayName: "小林 {0}" }, bountyCoins: 350, settlementStatus: "paid", title: "工作区根目录", roomName: "Main", description: "保留原文 {1}", createdAt: "2026-09-10T00:00:00Z" };
  const { document, values, view } = await setup(t, { "help.list": { items: [row] }, "help.detail": row,
    "help.messages": { items: [{ id: "event", role: "system", content: "raw", attachments: [], assistanceEvent: { action: "complete", actorName: "小林 {0}", summary: "修好了跳跃", bountyCoins: 350, settlementStatus: "paid" } }], cursor: 1 } }, "en");
  assert.equal(document.documentElement.lang, "en");
  assert.match(document.querySelector("#page-title").textContent, /Find games/);
  assert.match(document.querySelector("#requests").textContent, /350 coins/);
  assert.equal(document.querySelector("#search").getAttribute("aria-label"), "Search tasks");
  await select(document);
  assert.equal(document.querySelector("#description").textContent, "保留原文 {1}");
  assert.match(document.querySelector("#messages").textContent, /小林 \{0\} completed the changes/);
  assert.match(document.querySelector("#messages").textContent, /350 coins — Paid to the helper/);
  assert.match(document.querySelector("#messages").textContent, /修好了跳跃/);
  values["status"] = { connected: true, server: "http://127.0.0.1:8082", accountId: "helper", canAssistRooms: false, capabilities: { roomAssistance: true } };
  await view.refresh();
  assert.match(document.querySelector("#list-status").textContent, /does not have room assistance permission/);
});


test("shows connection status while awaiting the host and respects disposal", async () => {
  const dom = new JSDOM("<html lang='en'><body></body></html>");
  let connected;
  const view = new HelpView(dom.window.document.body, {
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


test("current and legacy production environments remain distinct", async t => {
  const { document } = await setup(t);
  const options = Array.from(document.querySelectorAll("#environment-select option"));
  assert.equal(options.find(o => o.value === "https://gearzero.ai")?.textContent, "Prod");
  assert.equal(options.find(o => o.value === "https://zero.alayalab.ai")?.textContent, "Legacy production");
});
