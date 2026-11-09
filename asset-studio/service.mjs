import { CatalogueStore } from '../game-design/catalogue.mjs';
import { inspectImage, decodeDocument, previewImage, encodeDocument } from './images.mjs';
import { cleanupStaged, historyPage, assembleStaged, listResources, boundedRead, workspacePath, resourceState, resourceFacts, resourceDownload, documentFacts, documentDownload, saveDocument, saveResource, readStaged } from './workspace.mjs';
/**
 * The Node half of the 2D Asset Studio plugin: one long-lived child the daemon drives over the
 * `cadre-plugin-ipc` frame on stdin/stdout (`serve` in `./cadre-ipc.mjs` is the JS half of that
 * crate). It calls the versioned upstream package's `core` directly; the daemon has already
 * authorised every request and hands over the workspace, a write bit and, for provider calls, the
 * credential. stdout is the protocol, so anything else goes to stderr.
 */
import { createHash, randomUUID } from "node:crypto";
import { open, readFile, realpath, stat, unlink } from "node:fs/promises";
import { extname, isAbsolute, relative, resolve, sep } from "node:path";
import {
  AssetStudioError, DeterministicAnimationProvider, OpenAICompatibleAnimationProvider,
  ProjectRepository, compileAnimationPrompt, compileCreatePrompt, compileEditPrompt, exportAnimation,
  exportGodotPack, pixelateImage, removeFlatBackground, splitSpritesheet, validateAndNormalizeImage,
  validateAnimationSpec, validateCreateSpec, validateEditSpec,
} from "dsh-game-asset-studio/core";
import { STORAGE_DIR, migrateLegacyStore } from "./storage.mjs";
import { serve, serviceActivity } from "./cadre-ipc.mjs";

// Three helpers the upstream `core` entry point uses but does not export, transcribed from it.
const sha256 = (value) => createHash("sha256").update(value).digest("hex");
const animationDirection = (spec) => spec.direction ?? "front";
async function fencedWorkspacePath(workspace, input) {
  if (!input || input.includes("\0")) throw new AssetStudioError("INVALID_PATH", "A local image path is required.");
  const root = await realpath(workspace);
  const candidate = isAbsolute(input) ? resolve(input) : resolve(root, input);
  let target;
  try { target = await realpath(candidate); } catch { throw new AssetStudioError("FILE_NOT_FOUND", "The source image does not exist."); }
  const rel = relative(root, target);
  if (rel === ".." || rel.startsWith(`..${sep}`) || isAbsolute(rel)) {
    throw new AssetStudioError("PATH_OUTSIDE_WORKSPACE", "Import is restricted to images inside the current workspace.");
  }
  if (!(await stat(target)).isFile()) throw new AssetStudioError("FILE_NOT_FOUND", "The source image does not exist.");
  return target;
}

const repos = new Map();
const controllers = new Map();
const pending = [];
let running = 0;

const now = () => new Date().toISOString();
const versionId = () => `ver-${Date.now().toString(36)}-${randomUUID().slice(0, 8)}`;
const operationId = () => `op-${Date.now().toString(36)}-${randomUUID().slice(0, 8)}`;
const cleanName = (value) => value.replace(/[\r\n"\\/]/g, "-").replace(/[^\p{L}\p{N}._ -]/gu, "").slice(0, 120) || "asset-download";

function studioError(error) {
  return error instanceof AssetStudioError
    ? { code: error.code, message: error.message, recoverable: error.recoverable }
    : { code: error?.code ?? "INTERNAL_ERROR", message: error instanceof Error ? error.message : String(error), recoverable: false };
}

// One repository per workspace, opened once. Opening moves a store an earlier build left under
// the upstream default (`.dsh/asset-studio`) into CADRE's own directory first; a failed move is
// reported on stderr and the new location is used regardless, so a permissions problem on the
// old directory cannot take the plugin down.
function repository(workspace) {
  // Keyed by the resolved path, so two spellings of one directory share one migration and one repository.
  const key = resolve(workspace);
  let repo = repos.get(key);
  if (!repo) {
    repo = migrateLegacyStore(key)
      .catch((error) => { process.stderr.write(`asset-studio: legacy store not migrated: ${error?.message ?? error}\n`); })
      .then(() => new ProjectRepository(key, { storageDir: STORAGE_DIR }));
    repos.set(key, repo);
  }
  return repo;
}

function provider(config, secret, model) {
  if (config.provider === "deterministic") return new DeterministicAnimationProvider();
  return new OpenAICompatibleAnimationProvider({
    baseUrl: baseUrlOf(config),
    model: model ?? configuredModel(config),
    maxBytes: config.maxBytes ?? 20 * 1024 * 1024,
    getApiKey: async () => secret,
  });
}

// ---- Provider setup: key check, the models a key can call, and what a generation costs ----------

const DEFAULT_BASE_URL = "https://api.openai.com/v1";
// gpt-image-1, the old default, is listed as retiring on 2026-10-23; gpt-image-2 has no date.
const DEFAULT_MODEL = "gpt-image-2";
const baseUrlOf = (config) => (config.baseUrl || DEFAULT_BASE_URL).replace(/\/+$/, "");
const configuredModel = (config) => config.model || DEFAULT_MODEL;
// A base URL as shown to a frame: no query or user info, which can carry a credential.
const shownUrl = (url) => { try { const u = new URL(url); return `${u.origin}${u.pathname}`; } catch { return ""; } };
const SETTINGS_PATH = "Plugin Store → 2D Asset Studio → Settings";

/**
 * What one image costs, by model. **Static and dated**: no provider's models endpoint reports a
 * price, so this is a hand-kept table. Each row is USD for one 1024×1024 output image at the
 * standard (non-Batch) rate, excluding the prompt and reference-image input tokens. Checked on
 * 2026-10-22 against third-party summaries of OpenAI's published rates (OpenAI's own pricing page
 * was not reachable from where it was written); the 2.5 rows are OpenAI's $30 per 1M image output
 * tokens times the published per-quality token counts. A model not in this table is still listed
 * when the key can call it, with its price shown as unknown.
 */
export const PRICES = {
  checked: "2026-10-22",
  currency: "USD",
  basis: "one 1024×1024 image, output only, standard rate",
  source: "third-party summaries of OpenAI's published image rates, checked 2026-10-22",
  models: [
    { id: "gpt-image-2.5-sunburst", name: "GPT Image 2.5 Sunburst", version: "2.5", positioning: "Newest, highest quality: precise generation and editing.", usd: { low: 0.0059, medium: 0.0132, high: 0.0527 } },
    { id: "gpt-image-2.5-flare", name: "GPT Image 2.5 Flare", version: "2.5", positioning: "Newest, fast everyday generation; priced like Sunburst.", usd: { low: 0.0059, medium: 0.0132, high: 0.0527 } },
    { id: "gpt-image-2", name: "GPT Image 2", version: "2", positioning: "Previous generation, high fidelity; its high quality costs more than 2.5's.", usd: { low: 0.006, medium: 0.053, high: 0.211 } },
    { id: "gpt-image-1.5", name: "GPT Image 1.5", version: "1.5", positioning: "Older generation.", usd: { low: 0.009, medium: 0.034, high: 0.133 }, retires: "2026-12-01" },
    { id: "chatgpt-image-latest", name: "ChatGPT Image (latest)", version: "alias", positioning: "Whatever ChatGPT currently uses; priced like GPT Image 1.5.", usd: { low: 0.009, medium: 0.034, high: 0.133 }, retires: "2026-12-01" },
    { id: "gpt-image-1", name: "GPT Image 1", version: "1", positioning: "Oldest generation.", usd: { low: 0.011, medium: 0.042, high: 0.167 }, retires: "2026-10-23" },
    { id: "gpt-image-1-mini", name: "GPT Image 1 mini", version: "1 mini", positioning: "Cheapest, lower quality.", usd: { low: 0.005, medium: 0.011, high: 0.036 }, retires: "2026-12-01" },
  ],
};

/** The table row for `id`, matching a dated snapshot (`gpt-image-2-2026-04-21`) to its family. */
function priceRow(id) {
  let best;
  for (const row of PRICES.models) {
    // The family itself, or a dated snapshot of it -- never any other suffix: `gpt-image-2-pro`
    // priced as `gpt-image-2` would under-price and could skip the question.
    if ((id === row.id || new RegExp(`^${row.id.replace(/\./g, "\\.")}-\\d{4}-\\d{2}-\\d{2}$`).test(id)) && (!best || row.id.length > best.id.length)) best = row;
  }
  return best;
}

// Only the families the upstream request shape works with: it always sends `output_format` and
// `background` and edits through `/images/edits`, which DALL·E and most other image models refuse.
const IMAGE_MODEL = /^(gpt-image|chatgpt-image)/i;

/** One model the key can call, described for the picker. Unknown models keep `usd: null`. */
function describeModel(id, today = new Date().toISOString().slice(0, 10)) {
  const row = priceRow(id);
  const rank = row ? PRICES.models.indexOf(row) : PRICES.models.length;
  return {
    id,
    name: row?.name ?? id,
    version: row ? (row.id === id ? row.version : `${row.version} (snapshot ${id.slice(row.id.length + 1)})`) : null,
    positioning: row?.positioning ?? "Not in CADRE's price table; check your provider's price list.",
    usd: row?.usd ?? null,
    ...(row?.retires ? { retires: row.retires, retired: row.retires <= today } : {}),
    rank,
  };
}

const GUIDANCE = {
  setup: [
    "2D Asset Studio sends image requests to OpenAI's Images API, or to another service that offers the same API. The service bills you per image; CADRE does not.",
    "For OpenAI: sign in at platform.openai.com, open API keys, create a secret key and add some billing credit. OpenAI can ask you to verify your organization before its GPT Image models appear.",
    `Paste the key into ${SETTINGS_PATH} → API key, and save. It is kept only on this machine and is never shown again.`,
    "Then press Check key here.",
  ],
  openrouter: [
    "OpenRouter is a separate service that resells many companies' AI models under one key and one bill.",
    "Its image endpoint is not the OpenAI Images API that 2D Asset Studio speaks, so an OpenRouter key and address do not work here yet.",
    `Use an OpenAI key instead: clear the API base URL in ${SETTINGS_PATH} (empty means OpenAI) and paste an OpenAI key.`,
  ],
  invalid: [
    "The key may be mistyped, revoked or expired, or it may belong to a different service than the API base URL points at.",
    "Create a new key with your provider (for OpenAI: platform.openai.com → API keys), then paste it over the old one in " + SETTINGS_PATH + " and save.",
  ],
  forbidden: [
    "The key works but is not allowed to do this: its project may restrict which models it can use, or the service may not be available in your region.",
    "Check the key's project permissions with your provider, or create a key without restrictions.",
  ],
  credit: [
    "The account has run out of credit or hit its spending limit.",
    "Add credit or raise the limit with your provider (for OpenAI: platform.openai.com → Settings → Billing), then try again.",
  ],
  rate: ["The provider is rate-limiting this key. Wait a minute and check again."],
  url: [`Check the API base URL in ${SETTINGS_PATH}. Leave it empty for OpenAI; another service's address usually ends in /v1.`],
  unreachable: [
    "Check this machine's internet connection, proxy and firewall.",
    `If you set an API base URL in ${SETTINGS_PATH}, check that it is right; leave it empty for OpenAI.`,
  ],
  down: ["The provider reported a fault of its own. Try again in a few minutes."],
  jimeng: [
    "即梦 (Jimeng) cannot use the account you are logged in to on its website. A website login is not an API sign-in: CADRE uses only a provider's official API key or official sign-in, and never reads browser cookies or website sessions.",
    "即梦's official API is Volcengine (火山引擎): sign up at volcengine.com and complete real-name verification (实名认证); then, in the console, open 火山方舟 (Ark) → API Key 管理 and create a key, and enable a Seedream image model under 开通管理. New accounts get a small free trial quota. Usage is billed to the Volcengine account, separately from 即梦 website points or membership.",
    "2D Asset Studio cannot use that key yet: Volcengine's image API generates images much like OpenAI's but has no image-edit endpoint and takes different options, and CADRE has not added or tested support for it.",
    `For now, use an OpenAI key: clear the API base URL in ${SETTINGS_PATH} (empty means OpenAI) and paste an OpenAI key.`,
  ],
  noImageModels: [
    "The key is accepted, but it cannot call any image model.",
    "With OpenAI, GPT Image models appear only after your organization is verified (platform.openai.com → Settings → Organization → Verify), and a project can be limited to certain models.",
  ],
};

// 即梦 (Jimeng)'s website and Volcengine's API hosts (Ark at ark.cn-beijing.volces.com, the visual
// API at visual.volcengineapi.com). The studio's requests (edits through `/images/edits`, the
// `background` and `output_format` options) are not what they take and support is not built or
// tested, so a key pointed at them is answered here without being sent.
const JIMENG_HOST = /(^|\.)(volces\.com|volcengineapi\.com|volcengine\.com|jianying\.com)$/i;

/**
 * Every image provider the studio knows, with how it signs in and whether it is set up, for the
 * panel's sign-in status. `configured` is presence only; whether the key works is the key check's
 * answer ({@link providerModels}), never guessed here. None offers an official OAuth sign-in for its
 * image API, so every paid one is an API key; a website login is never one of them.
 */
function providerList(config) {
  const selected = config.provider === "deterministic" ? "deterministic" : "openai-compatible";
  return [
    { id: "openai-compatible", name: "OpenAI image API", signIn: "api-key", supported: true, selected: selected === "openai-compatible", configured: Boolean(config.credentialPresent) },
    { id: "deterministic", name: "Built-in placeholder", signIn: "none", supported: true, selected: selected === "deterministic", configured: true },
    { id: "jimeng", name: "即梦 (Jimeng) / Volcengine", signIn: "api-key", supported: false, selected: false, configured: false, message: "Not supported yet. Your 即梦 website login cannot be used.", guidance: GUIDANCE.jimeng },
  ];
}

/** The provider's own error sentence, if its body carries one, shortened. Never the request. */
function providerSays(body) {
  try { const parsed = JSON.parse(body); const message = parsed?.error?.message ?? parsed?.message; if (typeof message === "string") return message.slice(0, 300); } catch { /* not JSON */ }
  return "";
}

function classifyFailure(status, body) {
  const said = providerSays(body);
  const tail = said ? ` The provider said: “${said}”` : "";
  if (status === 401) return { reason: "invalid-key", message: `The key was refused (401).${tail}`, guidance: GUIDANCE.invalid };
  if (status === 403) return { reason: "forbidden", message: `The key is not allowed to list models (403).${tail}`, guidance: GUIDANCE.forbidden };
  if (status === 429 && /insufficient_quota|quota|billing|credit/i.test(body)) return { reason: "no-credit", message: `The account has no credit left (429).${tail}`, guidance: GUIDANCE.credit };
  if (status === 429) return { reason: "rate-limited", message: `The provider is rate-limiting this key (429).${tail}`, guidance: GUIDANCE.rate };
  if (status === 404) return { reason: "wrong-url", message: "There is no models list at this API base URL (404).", guidance: GUIDANCE.url };
  if (status >= 500) return { reason: "provider-down", message: `The provider failed (${status}).${tail}`, guidance: GUIDANCE.down };
  return { reason: "provider-error", message: `The provider answered ${status}.${tail}`, guidance: GUIDANCE.url };
}

async function readBounded(response, limit) {
  const reader = response.body?.getReader(); if (!reader) return "";
  const chunks = []; let length = 0;
  for (;;) {
    const { done, value } = await reader.read(); if (done) break;
    length += value.length;
    if (length > limit) { await reader.cancel().catch(() => {}); throw new AssetStudioError("PROVIDER_RESPONSE_TOO_LARGE", "The provider's model list is too large to read."); }
    chunks.push(value);
  }
  return Buffer.concat(chunks.map((chunk) => Buffer.from(chunk))).toString("utf8");
}

/**
 * `providerModels`: check the key against the provider's own models endpoint and list the image
 * models **it** confirms this key can call, best first, each with its version, positioning and
 * price from {@link PRICES}. Never throws for a bad key: the answer says what is wrong and what to
 * do, because that is the useful result of a check.
 */
async function providerModels(config, secret) {
  const base = { provider: config.provider || "openai-compatible", configuredModel: configuredModel(config), prices: { checked: PRICES.checked, basis: PRICES.basis, source: PRICES.source, currency: PRICES.currency }, models: [] };
  if (config.provider === "deterministic") return { ...base, valid: true, reason: "offline", message: "The built-in placeholder needs no key and costs nothing.", guidance: [] };
  const baseUrl = baseUrlOf(config);
  // A trailing dot is the same host to DNS, so it must be the same host to these checks.
  let host; try { host = new URL(baseUrl).hostname.replace(/\.+$/, ""); } catch { return { ...base, valid: false, reason: "wrong-url", message: "The API base URL is not a web address.", guidance: GUIDANCE.url }; }
  if (/(^|\.)openrouter\.ai$/i.test(host)) return { ...base, valid: false, reason: "unsupported-provider", message: "OpenRouter is not supported by 2D Asset Studio yet.", guidance: GUIDANCE.openrouter };
  if (JIMENG_HOST.test(host)) return { ...base, valid: false, reason: "unsupported-provider", message: "即梦 (Jimeng) / Volcengine is not supported by 2D Asset Studio yet.", guidance: GUIDANCE.jimeng };
  if (!secret) return { ...base, valid: false, reason: "missing-key", message: "No API key is set.", guidance: GUIDANCE.setup };
  let response;
  try {
    response = await fetch(`${baseUrl}/models`, { headers: { Authorization: `Bearer ${secret}` }, redirect: "error", signal: AbortSignal.timeout(15_000) });
  } catch (error) {
    // A key with a stray character cannot even be put in a header: that is the key, not the network.
    if (error instanceof TypeError && /header/i.test(String(error.message))) return { ...base, valid: false, reason: "invalid-key", message: "The saved key contains characters a key cannot have; it was probably pasted with extra text.", guidance: GUIDANCE.invalid };
    return { ...base, valid: false, reason: "unreachable", message: `Could not reach ${host}: ${error?.cause?.code ?? error?.message ?? error}.`, guidance: GUIDANCE.unreachable };
  }
  let body;
  try { body = await readBounded(response, 8 * 1024 * 1024); }
  catch (error) { return { ...base, valid: false, reason: "unreachable", message: `The answer from ${host} could not be read: ${error?.message ?? error}.`, guidance: GUIDANCE.unreachable }; }
  // A provider that echoes the key back in its error must not have it repeated to the frame.
  if (!response.ok) return { ...base, valid: false, ...classifyFailure(response.status, body.split(secret).join("[your key]")) };
  let ids;
  try { ids = JSON.parse(body).data.map((model) => model?.id).filter((id) => typeof id === "string" && id.length <= 200); }
  catch { return { ...base, valid: false, reason: "wrong-url", message: "The answer at this API base URL is not a models list.", guidance: GUIDANCE.url }; }
  const models = [...new Set(ids)].filter((id) => IMAGE_MODEL.test(id) && MODEL_ID.test(id)).map((id) => describeModel(id))
    .sort((a, b) => a.rank - b.rank || a.id.localeCompare(b.id)).map(({ rank: _rank, ...model }) => model);
  if (!models.length) return { ...base, valid: true, reason: "no-image-models", message: "The key works, but it cannot call any image model.", guidance: GUIDANCE.noImageModels };
  return { ...base, valid: true, models, configuredAvailable: models.some((model) => model.id === base.configuredModel) };
}

/** The `quality` the upstream provider sends for each kind of request (see its `core.js`). */
// Edits and animations send no `size`, so the provider may answer at 1536×1024, which costs about
// 1.5× a square image (OpenAI's published GPT Image 1.5 high: $0.200 against $0.133). They are
// estimated at that larger size so the estimate is not below the bill.
const LARGE_SIZE = 1.5;
function requestQuality(kind, spec = {}) {
  if (kind === "create") return { quality: "high", scale: 1, note: "The provider picks the quality for a new asset; estimated at high." };
  const larger = "The provider picks the image size; estimated at the larger 1536×1024.";
  if (kind === "edit") return { quality: spec.speed === "fast" ? "low" : "high", scale: LARGE_SIZE, note: larger };
  if (kind === "animation") return { quality: spec.backgroundRemoval === "advanced" ? "high" : "medium", scale: LARGE_SIZE, note: larger };
  throw new AssetStudioError("INVALID_ESTIMATE", "Unknown generation kind.");
}

/** The configured no-confirm amount in USD. Empty, malformed or negative means 0: always ask. */
function confirmAbove(config) {
  const value = Number(String(config.confirmAboveUsd ?? "").trim() || "0");
  return Number.isFinite(value) && value >= 0 ? value : 0;
}

const MODEL_ID = /^[A-Za-z0-9][A-Za-z0-9._:/-]{0,127}$/;
/** A model the caller picked, or the configured one. Shape-checked; the provider decides the rest. */
function modelOf(config, params) {
  if (params.model === undefined || params.model === null || params.model === "") return configuredModel(config);
  if (typeof params.model !== "string" || !MODEL_ID.test(params.model)) throw new AssetStudioError("INVALID_MODEL", "That is not a model name.");
  return params.model;
}

/**
 * `estimate`: what one generation of `kind` with `spec` would cost on `model`, and whether the
 * person must confirm it. A paid generation asks unless its price is known and at or below the
 * configured `confirmAboveUsd`; an unknown price always asks.
 */
function estimate(config, params) {
  const threshold = confirmAbove(config);
  if (config.provider === "deterministic") return { paid: false, usd: 0, known: true, confirm: false, confirmAboveUsd: threshold };
  const model = modelOf(config, params);
  const { quality, scale, note } = requestQuality(params.kind, params.spec);
  const row = priceRow(model);
  const usd = row ? Math.round(row.usd[quality] * scale * 10000) / 10000 : null;
  return {
    paid: true, model, name: row?.name ?? model, quality, usd, known: usd !== null && usd !== undefined,
    confirm: !(usd !== null && usd !== undefined && usd <= threshold), confirmAboveUsd: threshold,
    note: [note, params.kind === "create" ? "The prompt adds a small input charge." : "The prompt and the images sent with it add an input charge on top."].filter(Boolean).join(" "),
    prices: { checked: PRICES.checked, basis: PRICES.basis, source: PRICES.source, currency: PRICES.currency },
  };
}

function requireWrite(request) {
  if (!request.can_write) throw new AssetStudioError("FORBIDDEN", "This call may not write here.");
}

async function importBuffer(repo, projectId, bytes, label, maxBytes) {
  const normalized = await validateAndNormalizeImage(bytes, maxBytes);
  const id = versionId(); const createdAt = now();
  return repo.addVersion(projectId, {
    id, assetId: `asset-${normalized.sha256.slice(0, 12)}`, kind: "source", file: `${id}.png`,
    mime: "image/png", width: normalized.width, height: normalized.height,
    sha256: normalized.sha256, createdAt,
  }, normalized.data, cleanName(label).replace(/\.[^.]+$/, ""), (project) => {
    project.operations.unshift({ id: operationId(), kind: "import", status: "completed", projectId,
      resultVersionId: id, createdAt, startedAt: createdAt, finishedAt: createdAt });
  });
}

function enqueue(task, maxConcurrent) {
  pending.push({ task, maxConcurrent });
  drain();
}

function drain() {
  const next = pending[0];
  if (!next || running >= next.maxConcurrent) return;
  pending.shift(); running += 1;
  void next.task().catch((error) => console.error("[asset-studio] job failed", studioError(error).code))
    .finally(() => { running -= 1; drain(); });
  drain();
}

async function beginJob(repo, projectId, operation) {
  // Admission precedes recording a queued operation, so the activity cap cannot strand it.
  const finish = serviceActivity.begin();
  const controller = new AbortController();
  controller.finishActivity = finish;
  controllers.set(operation.id, controller);
  try { await repo.mutate(projectId, (project) => { project.operations.unshift(structuredClone(operation)); }); }
  catch (error) { controllers.delete(operation.id); finish(); throw error; }
  return controller;
}

async function runJob(repo, projectId, id, controller, work) {
  try {
    const project = await repo.get(projectId);
    const queued = project.operations.find((item) => item.id === id);
    if (!queued || queued.status === "cancelled" || controller.signal.aborted) return;
    await repo.mutate(projectId, (current) => {
      const operation = current.operations.find((item) => item.id === id);
      operation.status = "running"; operation.startedAt = now();
    });
    await work(controller.signal);
  } catch (error) {
    try {
      await repo.mutate(projectId, (project) => {
        const operation = project.operations.find((item) => item.id === id);
        if (!operation || operation.status === "cancelled") return;
        operation.status = controller.signal.aborted ? "cancelled" : "failed";
        operation.error = controller.signal.aborted
          ? { code: "CANCELLED", message: "The operation was cancelled. Retry when ready.", recoverable: true }
          : studioError(error);
        operation.finishedAt = now();
      });
    } catch { /* the original failure is already the useful one */ }
  } finally { controllers.delete(id); controller.finishActivity(); }
}

async function createAsset(repo, request, config, secret) {
  const spec = validateCreateSpec(request.spec);
  const model = modelOf(config, request);
  await repo.get(request.projectId);
  const operation = { id: operationId(), kind: "create", status: "queued", projectId: request.projectId,
    prompt: request.prompt.trim(), createSpec: structuredClone(spec), model, createdAt: now() };
  const controller = await beginJob(repo, request.projectId, operation);
  enqueue(() => runJob(repo, request.projectId, operation.id, controller, async (signal) => {
    const compiledPrompt = compileCreatePrompt(request.prompt, spec);
    const generated = await provider(config, secret, model).createImage({ prompt: request.prompt, compiledPrompt, spec }, signal);
    let normalized = await validateAndNormalizeImage(generated.data, config.maxBytes);
    if (spec.style === "pixel" && spec.pixelGrid) {
      const scale = spec.pixelGrid / Math.max(normalized.width, normalized.height);
      normalized = await validateAndNormalizeImage(await pixelateImage(normalized.data,
        Math.max(1, Math.round(normalized.width * scale)), Math.max(1, Math.round(normalized.height * scale))), config.maxBytes);
    }
    const id = versionId();
    await repo.addVersion(request.projectId, {
      id, assetId: `asset-${normalized.sha256.slice(0, 12)}`, kind: "source", file: `${id}.png`, mime: "image/png",
      width: normalized.width, height: normalized.height, sha256: normalized.sha256,
      prompt: request.prompt, compiledPrompt, createdAt: now(),
    }, normalized.data, cleanName(request.prompt).slice(0, 42) || spec.assetType, (project) => {
      const op = project.operations.find((item) => item.id === operation.id);
      op.status = "completed"; op.resultVersionId = id; op.finishedAt = now();
    });
  }), config.maxConcurrent ?? 2);
  return operation;
}

async function editAsset(repo, request, config, secret) {
  const spec = validateEditSpec(request.spec);
  const model = modelOf(config, request);
  const project = await repo.get(request.projectId);
  const selected = project.versions[request.versionId];
  if (!selected) throw new AssetStudioError("VERSION_NOT_FOUND", "The source version does not exist.", true);
  if (selected.kind !== "source") throw new AssetStudioError("NOT_EDITABLE", "Only single images can be edited; revise animations instead.", true);
  const referenceIds = request.referenceVersionIds ?? [];
  if (referenceIds.length > 2) throw new AssetStudioError("TOO_MANY_REFERENCES", "At most 2 reference images are supported.");
  for (const id of referenceIds) if (!project.versions[id]) throw new AssetStudioError("VERSION_NOT_FOUND", "A reference version does not exist.", true);
  const operation = { id: operationId(), kind: "edit", status: "queued", projectId: request.projectId,
    sourceVersionId: request.versionId, prompt: request.prompt.trim(), editSpec: structuredClone(spec), model, createdAt: now() };
  const controller = await beginJob(repo, request.projectId, operation);
  enqueue(() => runJob(repo, request.projectId, operation.id, controller, async (signal) => {
    const current = await repo.get(request.projectId); const sourceVersion = current.versions[request.versionId];
    const [source, ...references] = await Promise.all([readFile(repo.versionPath(current, sourceVersion.id)),
      ...referenceIds.map((id) => readFile(repo.versionPath(current, id)))]);
    const compiledPrompt = compileEditPrompt(request.prompt, spec, references.length);
    const edited = await provider(config, secret, model).editImage({ source, sourceMime: sourceVersion.mime,
      references, prompt: request.prompt, compiledPrompt, spec }, signal);
    let data = edited.data;
    if (spec.backgroundRemoval !== "none") data = await removeFlatBackground(data);
    let normalized = await validateAndNormalizeImage(data, config.maxBytes);
    if (spec.style === "pixel" && spec.pixelGrid) {
      const scale = spec.pixelGrid / Math.max(normalized.width, normalized.height);
      data = await pixelateImage(normalized.data, Math.max(1, Math.round(normalized.width * scale)),
        Math.max(1, Math.round(normalized.height * scale)));
      normalized = await validateAndNormalizeImage(data, config.maxBytes);
    }
    const id = versionId();
    await repo.addVersion(request.projectId, { id, assetId: sourceVersion.assetId, parentVersionId: sourceVersion.id,
      kind: "source", file: `${id}.png`, mime: "image/png", width: normalized.width, height: normalized.height,
      sha256: normalized.sha256, ...(request.prompt.trim() ? { prompt: request.prompt.trim() } : {}), compiledPrompt,
      createdAt: now() }, normalized.data, cleanName(request.prompt).slice(0, 42) || "edited", (next) => {
      const op = next.operations.find((item) => item.id === operation.id);
      op.status = "completed"; op.resultVersionId = id; op.finishedAt = now();
    });
  }), config.maxConcurrent ?? 2);
  return operation;
}

async function startOperation(repo, request, config, secret) {
  const spec = validateAnimationSpec(request.spec);
  const model = modelOf(config, request);
  const project = await repo.get(request.projectId);
  if (!project.versions[request.sourceVersionId]) throw new AssetStudioError("VERSION_NOT_FOUND", "The source version does not exist.", true);
  const operation = { id: operationId(), kind: request.mode === "revise" ? "revise" : "generate", status: "queued",
    projectId: request.projectId, sourceVersionId: request.sourceVersionId, prompt: request.prompt.trim(),
    spec: structuredClone(spec), model, createdAt: now() };
  const controller = await beginJob(repo, request.projectId, operation);
  enqueue(() => runJob(repo, request.projectId, operation.id, controller, async (signal) => {
    const currentProject = await repo.get(request.projectId); const selected = currentProject.versions[request.sourceVersionId];
    let root = selected; const seen = new Set();
    while (root.parentVersionId && !seen.has(root.id)) { seen.add(root.id); root = currentProject.versions[root.parentVersionId] ?? root; }
    const [source, current] = await Promise.all([readFile(repo.versionPath(currentProject, root.id)),
      selected.kind === "spritesheet" ? readFile(repo.versionPath(currentProject, selected.id)) : Promise.resolve(undefined)]);
    const compiledPrompt = compileAnimationPrompt(request.prompt, spec);
    const generated = await provider(config, secret, model).generate({ source, ...(current ? { current } : {}),
      sourceMime: root.mime, prompt: request.prompt, compiledPrompt, spec }, signal);
    let normalized = await validateAndNormalizeImage(generated.data, config.maxBytes);
    if (spec.style === "pixel" && spec.pixelGrid) normalized = await validateAndNormalizeImage(
      await pixelateImage(normalized.data, spec.columns * spec.pixelGrid, spec.rows * spec.pixelGrid), config.maxBytes);
    const split = await splitSpritesheet(normalized.data, spec.columns, spec.rows, spec.frameCount);
    const id = versionId();
    await repo.addVersion(request.projectId, { id, assetId: selected.assetId, parentVersionId: selected.id,
      kind: "spritesheet", file: `${id}.png`, mime: "image/png", width: split.width, height: split.height,
      frameWidth: split.frameWidth, frameHeight: split.frameHeight, sha256: normalized.sha256,
      prompt: request.prompt, compiledPrompt, spec: structuredClone(spec), createdAt: now() }, normalized.data,
    `${animationDirection(spec)} · ${spec.action} · ${spec.frameCount} frames`, (next) => {
      const op = next.operations.find((item) => item.id === operation.id);
      op.status = "completed"; op.resultVersionId = id; op.finishedAt = now();
    });
  }), config.maxConcurrent ?? 2);
  return operation;
}

async function repairInterrupted(repo, project) {
  const stale = new Set(project.operations.filter((op) => ["queued", "running"].includes(op.status) && !controllers.has(op.id)).map((op) => op.id));
  if (!stale.size) return project;
  return repo.mutate(project.id, (next) => {
    for (const operation of next.operations) if (stale.has(operation.id) && ["queued", "running"].includes(operation.status)) {
      operation.status = "interrupted"; operation.finishedAt = now();
      operation.error = { code: "HOST_RESTARTED", message: "2D Asset Studio restarted before this operation finished.", recoverable: true };
    }
  });
}

async function fileFacts(target, path, filename, mime, versionId) {
  const canonical = await realpath(path); const info = await stat(canonical);
  if (!info.isFile()) throw new AssetStudioError("DOWNLOAD_INVALID", "Download is unavailable.");
  return { target, filename: cleanName(filename), mime, byteLength: info.size, ...(versionId ? { versionId } : {}) };
}

async function recordExport(repo, projectId, sourceVersionId, format) {
  const time = now();
  await repo.mutate(projectId, (project) => { project.operations.unshift({ id: operationId(), kind: "export",
    status: "completed", projectId, ...(sourceVersionId ? { sourceVersionId } : {}), exportFormat: format,
    createdAt: time, startedAt: time, finishedAt: time }); });
}

const renditions = new Map();
let renditionBytes = 0;
function cacheRendition(workspace, bytes, mime, filename) {
  if (bytes.length > 160 * 1024 * 1024) throw new AssetStudioError('TOO_LARGE', 'Converted resource exceeds the transfer limit.');
  for (const [key, entry] of renditions) {
    if (entry.expires < Date.now() || renditionBytes + bytes.length > 192 * 1024 * 1024) {
      renditions.delete(key); renditionBytes -= entry.bytes.length;
    }
  }
  const id = randomUUID(); renditions.set(id, { workspace, bytes, expires: Date.now() + 120000 }); renditionBytes += bytes.length;
  return { target: { kind: 'rendition', id }, filename, mime, byteLength: bytes.length };
}

async function dispatch(request, blob) {
  // A key pasted with a trailing newline or spaces is still the key.
  if (typeof request.secret === "string") request = { ...request, secret: request.secret.trim() || null };
  const { op, workspace } = request;
  const body = request.body ?? {}; const config = { maxBytes: 20 * 1024 * 1024, maxConcurrent: 2, ...body.config };
  const params = body.params ?? {};
  if (["resource.save", "document.save", "transfer.assemble"].includes(op)) requireWrite(request);
  if (op === 'sprite.targets') return [new CatalogueStore(workspace).spriteTargets(params)];
  if (op === 'sprite.import') {
    requireWrite(request); const staged = await readStaged(workspace, params.stagedPath);
    try {
      if (staged.bytes.length > 4 * 1024 * 1024) throw new Error('The sprite PNG exceeds 4 MiB.');
      const sharp = (await import('sharp')).default;
      const image = sharp(staged.bytes, { limitInputPixels: 4 * 1024 * 1024 });
      const info = await image.metadata(); if (info.format !== 'png' || (info.pages ?? 1) !== 1) throw new Error('Import one static PNG sprite sheet.');
      await image.raw().toBuffer();
      return [new CatalogueStore(workspace).spriteImport(params, staged.bytes, request.can_write)];
    } finally { await unlink(staged.path).catch(() => {}); }
  }
  if (op === "transfer.assemble") return [await assembleStaged(workspace, params.parts)];
  if (op === "resource.list") { if (request.can_write) await cleanupStaged(workspace); return [{ ...await listResources(workspace, params), canWrite: Boolean(request.can_write) }]; }
  if (op === 'resource.inspect') {
    const state = await resourceState(workspace, params.path);
    try { return [{ ...state, ...await inspectImage(await boundedRead(await workspacePath(workspace, params.path)), state.mime) }]; }
    catch (error) { return [{ ...state, editable: false, previewable: false, reason: error.message, code: error.code ?? 'UNSUPPORTED' }]; }
  }
  if (op === "resource.state") return [await resourceState(workspace, params.path)];
  if (op === 'resource.download' && params.rendition) {
    const state = await resourceState(workspace, params.path);
    if (state.fingerprint !== params.fingerprint) throw new AssetStudioError('CONFLICT', 'The source changed. Reload it before converting.');
    const bytes = await boundedRead(await resourceDownload(workspace, { path: params.path, fingerprint: state.fingerprint }));
    if (sha256(bytes) !== state.fingerprint) throw new AssetStudioError('CONFLICT', 'The source changed during conversion. Retry.');
    if (params.rendition === 'preview') {
      const preview = await previewImage(bytes, state.mime);
      return [cacheRendition(workspace, preview.bytes, preview.mime, cleanName(params.path))];
    }
    if (params.rendition !== 'document') throw new AssetStudioError('INVALID_RENDITION', 'Unknown resource rendition.');
    return [cacheRendition(workspace, await decodeDocument(bytes, state.mime, params.size), 'application/octet-stream', cleanName(params.path) + '.aseprite')];
  }
  if (op === "resource.download") return [await resourceFacts(workspace, params)];
  if (op === "document.history") return [await historyPage(workspace, params)];
  if (op === 'document.download' && params.format) {
    const facts = await documentFacts(workspace, { ...params, preview: false });
    const bytes = await boundedRead(await documentDownload(workspace, facts.target));
    return [cacheRendition(workspace, await encodeDocument(bytes, params.format, params.background), params.format, cleanName(params.path))];
  }
  if (op === "document.download") return [await documentFacts(workspace, params)];
  if (op === "document.save") return [await saveDocument(workspace, params, async document => {
    const [{ default: sharp }, { compositeFrame }] = await Promise.all([import('sharp'), import('./pixel/editor.js')]);
    const pixels = compositeFrame(document, 0, new Uint8ClampedArray(document.width * document.height * 4));
    return sharp(Buffer.from(pixels.buffer), { raw: { width: document.width, height: document.height, channels: 4 } }).resize(256, 256, { fit: 'inside', withoutEnlargement: true }).png().toBuffer();
  })];
  if (op === "resource.save") return [await saveResource(workspace, params, async (bytes, mime) => {
    const sharp = (await import("sharp")).default;
    const info = await sharp(bytes, { animated: true, limitInputPixels: 32 * 1024 * 1024 }).metadata();
    if (`image/${info.format}` !== mime || !info.width || !info.height || info.width > 4096 || (info.pageHeight ?? info.height) > 4096 || (info.pages ?? 1) > 256 || info.width * info.height > 32 * 1024 * 1024) throw new AssetStudioError("INVALID_IMAGE", "The bytes do not match the selected static image format.");
    await sharp(bytes, { animated: true, limitInputPixels: 32 * 1024 * 1024 }).raw().toBuffer();
  })];
  if (op === 'readDownload' && (params.target ?? params).kind === 'rendition') {
    const entry = renditions.get((params.target ?? params).id);
    if (!entry || entry.workspace !== workspace || entry.expires < Date.now()) throw new AssetStudioError('DOWNLOAD_EXPIRED', 'The preview expired. Open the resource again.');
    const offset = params.offset ?? 0, length = params.length ?? 4 * 1024 * 1024;
    if (![offset, length].every(Number.isSafeInteger) || offset < 0 || length < 0) throw new AssetStudioError('DOWNLOAD_INVALID', 'Invalid download range.');
    return [null, entry.bytes.subarray(offset, offset + Math.min(length, 4 * 1024 * 1024))];
  }
  const repo = await repository(workspace);
  const writes = new Set(["createProject", "renameProject", "archiveProject", "saveCanvas", "import", "importPath",
    "accept", "createAsset", "editAsset", "startOperation", "cancelOperation", "export", "exportPack", "providerModels"]);
  if (writes.has(op)) requireWrite(request);
  if (op === "serviceStatus") return [{ busy: running > 0 || pending.length > 0 }];
  if (op === "readiness") return [{ ...(config.provider === "deterministic"
    ? await new DeterministicAnimationProvider().readiness()
    : { ready: Boolean(config.credentialPresent), provider: "openai-compatible", model: configuredModel(config),
      baseUrl: shownUrl(baseUrlOf(config)), confirmAboveUsd: confirmAbove(config),
      ...(!config.credentialPresent ? { reason: "missing-credential", message: "No API key is set for the image provider.", guidance: GUIDANCE.setup } : {}) }),
    providerRevision: config.providerRevision, providers: providerList(config) }];
  if (op === "providerModels") return [await providerModels(config, request.secret)];
  if (op === "estimate") return [estimate(config, params)];
  if (op === "listProjects") return [await repo.list(params.includeArchived ?? false)];
  if (op === "createProject") return [await repo.create(params.name)];
  if (op === "renameProject") return [await repo.rename(params.projectId, params.name)];
  if (op === "archiveProject") return [await repo.archive(params.projectId, params.archived)];
  if (op === "saveCanvas") return [await repo.saveCanvas(params.projectId, params.canvas, params.expectedRevision)];
  if (op === "accept") return [await repo.accept(params.projectId, params.versionId)];
  if (op === "import") return [await importBuffer(repo, params.projectId, blob, params.fileName, config.maxBytes)];
  if (op === "importPath") {
    const path = await fencedWorkspacePath(workspace, params.path); const bytes = await readFile(path);
    if (bytes.length > config.maxBytes) throw new AssetStudioError("IMAGE_TOO_LARGE", "Import exceeds the configured image limit.");
    if(params.expectedFileSha256 && sha256(bytes)!==params.expectedFileSha256)throw new AssetStudioError("CONFLICT","The reviewed input changed before import.");
    const staged = relative(resolve(workspace, ".cadre", "asset-studio", ".import-tmp"), path);
    const disposable = staged !== "" && staged !== ".." && !staged.startsWith(`..${sep}`) && !isAbsolute(staged);
    try { return [await importBuffer(repo, params.projectId, bytes, params.label ?? path.split(/[\\/]/).pop(), config.maxBytes)]; }
    finally { if (disposable) await unlink(path).catch(() => {}); }
  }
  if (op === "createAsset") return [await createAsset(repo, params, config, request.secret)];
  if (op === "editAsset") return [await editAsset(repo, params, config, request.secret)];
  if (op === "startOperation") return [await startOperation(repo, params, config, request.secret)];
  if (op === "getProject") {
    const project = await repairInterrupted(repo, await repo.get(params.projectId)); const previews = [];
    for (const version of Object.values(project.versions)) previews.push(await fileFacts(
      { kind: "version", projectId: project.id, versionId: version.id }, repo.versionPath(project, version.id),
      `${version.id}${extname(version.file) || ".png"}`, version.mime, version.id));
    return [{ project, previews }];
  }
  if (op === "getOperation") {
    const project = await repairInterrupted(repo, await repo.get(params.projectId));
    const operation = project.operations.find((item) => item.id === params.operationId);
    if (!operation) throw new AssetStudioError("OPERATION_NOT_FOUND", "The operation does not exist.", true);
    return [operation];
  }
  if (op === "cancelOperation") {
    controllers.get(params.operationId)?.abort();
    await repo.mutate(params.projectId, (project) => {
      const operation = project.operations.find((item) => item.id === params.operationId);
      if (!operation) throw new AssetStudioError("OPERATION_NOT_FOUND", "The operation does not exist.", true);
      if (["queued", "running"].includes(operation.status)) { operation.status = "cancelled"; operation.finishedAt = now();
        operation.error = { code: "CANCELLED", message: "The operation was cancelled. Retry when ready.", recoverable: true }; }
    });
    return dispatch({ ...request, op: "getOperation", can_write: false }, blob);
  }
  if (op === "downloadToken") {
    const project = await repo.get(params.projectId); const version = project.versions[params.versionId];
    if (!version) throw new AssetStudioError("VERSION_NOT_FOUND", "The asset version does not exist.", true);
    return [await fileFacts({ kind: "version", projectId: project.id, versionId: version.id },
      repo.versionPath(project, version.id), `${version.id}${extname(version.file) || ".png"}`, version.mime)];
  }
  if (op === "export") {
    const project = await repo.get(params.projectId); const version = project.versions[params.versionId];
    if (!version) throw new AssetStudioError("VERSION_NOT_FOUND", "The asset version does not exist.", true);
    const exported = await exportAnimation(await readFile(repo.versionPath(project, version.id)), version, params.format);
    const key = sha256(`${version.sha256}:${params.format}`).slice(0, 24);
    const path = await repo.writeExport(project.id, key, exported.extension, exported.data);
    await recordExport(repo, project.id, version.id, params.format);
    return [await fileFacts({ kind: "export", projectId: project.id, key, extension: exported.extension }, path, exported.filename, exported.mime)];
  }
  if (op === "exportPack") {
    const project = await repo.get(params.projectId); const seen = new Set(); const entries = [];
    for (const node of project.canvas.nodes) { const version = project.versions[node.versionId];
      if (version?.kind === "spritesheet" && version.spec && !seen.has(version.id)) {
        seen.add(version.id); entries.push({ version, sheet: await readFile(repo.versionPath(project, version.id)) });
      } }
    const exported = await exportGodotPack(entries, project.name);
    const key = sha256(`${entries.map((entry) => entry.version.sha256).sort().join("|")}:godot-pack`).slice(0, 24);
    const path = await repo.writeExport(project.id, key, exported.extension, exported.data);
    await recordExport(repo, project.id, undefined, "godot-pack");
    return [await fileFacts({ kind: "export", projectId: project.id, key, extension: exported.extension }, path, exported.filename, exported.mime)];
  }
  if (op === "readDownload") {
    const target = params.target ?? params; let path;
    if (target.kind === "version") { const project = await repo.get(target.projectId); path = repo.versionPath(project, target.versionId); }
    else if (target.kind === "workspace") path = await resourceDownload(workspace, target);
    else if (target.kind === "document") path = await documentDownload(workspace, target);
    else if (target.kind === "export") path = repo.exportPath(target.projectId, target.key, target.extension);
    else throw new AssetStudioError("DOWNLOAD_INVALID", "Download is unavailable.", true);
    const file = await open(await realpath(path), "r");
    try {
      const requestedLength = Number(params.length ?? 4 * 1024 * 1024);
      const requestedOffset = Number(params.offset ?? 0);
      if (!Number.isSafeInteger(requestedLength) || requestedLength < 0 || !Number.isSafeInteger(requestedOffset) || requestedOffset < 0) {
        throw new AssetStudioError("DOWNLOAD_INVALID", "Download range is invalid.");
      }
      const length = Math.min(requestedLength, 4 * 1024 * 1024); const data = Buffer.alloc(length);
      const { bytesRead } = await file.read(data, 0, length, requestedOffset); return [null, data.subarray(0, bytesRead)];
    }
    finally { await file.close(); }
  }
  throw new AssetStudioError("UNKNOWN_METHOD", `2D Asset Studio does not implement ${op}.`);
}

// `dispatch` is one function over every op (its branches share a preamble and depend on their
// order), so `serve` gets a Proxy that routes any op to it. `dispatch` returns the `[value, blob?]`
// tuple `serve` expects and throws `AssetStudioError`s, whose `code`/`recoverable` become the
// reply's `err`; an op it does not know stays its own `UNKNOWN_METHOD` sentence above.
serve(new Proxy({}, { get: (_, op) => (request, blob) => dispatch({ ...request, op }, blob) }));
