// Provider setup through the real service process: the key check, the models a key can call, and
// the per-generation estimate. A local HTTP server stands in for the provider's `/models`.
import test from 'node:test';
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { createServer } from 'node:http';
import { mkdtemp, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import sharp from 'sharp';

const LISTS = {
  'sk-good': ['gpt-4o', 'gpt-image-1-mini', 'gpt-image-2-2026-04-21', 'gpt-image-2.5-sunburst', 'whisper-1', 'dall-e-3', 'some-image-model', 'gpt-image-2-pro', '@cf/gpt-image-x'],
  'sk-text': ['gpt-4o', 'whisper-1'],
};

async function provider(t, { delayMs = 0, status = 200 } = {}) {
  const seen = [];
  const server = createServer((req, res) => {
    const key = (req.headers.authorization ?? '').replace(/^Bearer /, '');
    if (req.method === 'POST' && req.url === '/v1/images/generations') {
      let raw = ''; req.on('data', (chunk) => { raw += chunk; });
      req.on('end', async () => {
        seen.push({ url: req.url, key, model: JSON.parse(raw).model });
        if (delayMs) await new Promise(resolve => setTimeout(resolve, delayMs));
        if (status !== 200) { res.writeHead(status).end(JSON.stringify({error:{message:'fake provider failure'}})); return; }
        const png = await sharp({ create: { width: 8, height: 8, channels: 4, background: '#336699' } }).png().toBuffer();
        res.writeHead(200, { 'content-type': 'application/json' }).end(JSON.stringify({ data: [{ b64_json: png.toString('base64') }] }));
      });
      return;
    }
    seen.push({ url: req.url, key });
    if (req.url !== '/v1/models') { res.writeHead(404).end('{}'); return; }
    if (LISTS[key]) { res.writeHead(200, { 'content-type': 'application/json' }).end(JSON.stringify({ data: LISTS[key].map((id) => ({ id })) })); return; }
    if (key === 'sk-broke') { res.writeHead(429).end(JSON.stringify({ error: { message: 'You exceeded your current quota.', code: 'insufficient_quota' } })); return; }
    res.writeHead(401).end(JSON.stringify({ error: { message: `Incorrect API key provided: ${key}.` } }));
  });
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
  t.after(() => server.close());
  return { baseUrl: `http://127.0.0.1:${server.address().port}/v1`, seen };
}

// Preloaded into the service: every outbound fetch is refused and reported on stderr, so a test can
// prove no request (and so no key) left the process.
const NO_NETWORK = `data:text/javascript,globalThis.fetch=async(url)=>{process.stderr.write("FETCH "+url+"\\n");throw new TypeError("network disabled in this test");};`;

async function service(t, { offline = false, stderr = [], activity } = {}) {
  const workspace = await mkdtemp(join(tmpdir(), 'cadre-2d-provider-'));
  const child = spawn(process.execPath, [...(offline ? ['--import', NO_NETWORK] : []), 'service.mjs'], { cwd: import.meta.dirname, stdio: ['pipe', 'pipe', 'pipe'] });
  child.stderr.on('data', (chunk) => stderr.push(String(chunk)));
  let incoming = Buffer.alloc(0), id = 0; const pending = new Map();
  child.stdout.on('data', (chunk) => {
    incoming = Buffer.concat([incoming, chunk]);
    while (incoming.length >= 8) {
      const json = incoming.readUInt32BE(0), blob = incoming.readUInt32BE(4), total = 8 + json + blob;
      if (incoming.length < total) return;
      const head = JSON.parse(incoming.subarray(8, 8 + json)); incoming = incoming.subarray(total);
      if (head.activity && activity) activity.push(head.activity);
      pending.get(head.id)?.(head); pending.delete(head.id);
    }
  });
  t.after(async () => { child.kill(); await rm(workspace, { recursive: true, force: true }); });
  return (op, { params = {}, config = {}, secret = null, can_write = true } = {}) => new Promise((resolve, reject) => {
    const n = ++id, timer = setTimeout(() => reject(new Error('service timed out')), 10000);
    pending.set(n, (head) => { clearTimeout(timer); resolve(head); });
    const body = Buffer.from(JSON.stringify({ id: n, op, workspace, can_write, secret, ...(activity ? {activityProtocol:1} : {}), body: { params, config } }));
    const header = Buffer.alloc(8); header.writeUInt32BE(body.length); child.stdin.write(Buffer.concat([header, body]));
  });
}

test('a good key lists only the image models the provider confirms, best first, with version, positioning and price', async (t) => {
  const { baseUrl, seen } = await provider(t); const call = await service(t);
  const answer = (await call('providerModels', { config: { baseUrl, model: 'gpt-image-2' }, secret: 'sk-good' })).ok.value;
  assert.equal(answer.valid, true);
  // DALL·E and other image families are left out: the request this plugin sends does not work on them.
  assert.deepEqual(answer.models.map((model) => model.id), ['gpt-image-2.5-sunburst', 'gpt-image-2-2026-04-21', 'gpt-image-1-mini', 'gpt-image-2-pro']);
  const [top, snapshot, mini, unknown] = answer.models;
  assert.equal(top.version, '2.5'); assert.match(top.positioning, /highest quality/); assert.equal(top.usd.high, 0.0527);
  assert.equal(snapshot.name, 'GPT Image 2'); assert.equal(snapshot.version, '2 (snapshot 2026-04-21)');
  assert.equal(mini.retires, '2026-12-01');
  assert.equal(unknown.usd, null); assert.match(unknown.positioning, /price table/);
  assert.equal(answer.prices.checked, '2026-10-22');
  // The configured model is not offered under that exact id, and the answer says so.
  assert.equal(answer.configuredAvailable, false);
  assert.deepEqual(seen, [{ url: '/v1/models', key: 'sk-good' }]);
});

test('a refused, out-of-credit, missing or OpenRouter key answers what is wrong and what to do, never the key', async (t) => {
  const { baseUrl, seen } = await provider(t); const call = await service(t);
  const revoked = (await call('providerModels', { config: { baseUrl }, secret: 'sk-revoked' })).ok.value;
  assert.equal(revoked.valid, false); assert.equal(revoked.reason, 'invalid-key');
  assert.match(revoked.message, /401.*Incorrect API key provided: \[your key\]/); assert.ok(revoked.guidance.some((line) => /new key/.test(line)));
  assert.ok(!JSON.stringify(revoked).includes('sk-revoked'));
  const broke = (await call('providerModels', { config: { baseUrl }, secret: 'sk-broke' })).ok.value;
  assert.equal(broke.reason, 'no-credit'); assert.ok(broke.guidance.some((line) => /Billing/.test(line)));
  const text = (await call('providerModels', { config: { baseUrl }, secret: 'sk-text' })).ok.value;
  assert.equal(text.valid, true); assert.equal(text.reason, 'no-image-models'); assert.deepEqual(text.models, []);
  const missing = (await call('providerModels', { config: { baseUrl } })).ok.value;
  assert.equal(missing.reason, 'missing-key'); assert.ok(missing.guidance.some((line) => /platform\.openai\.com/.test(line)));
  const before = seen.length;
  const router = (await call('providerModels', { config: { baseUrl: 'https://openrouter.ai/api/v1' }, secret: 'sk-or-1' })).ok.value;
  assert.equal(router.reason, 'unsupported-provider'); assert.ok(router.guidance.some((line) => /resells/.test(line)));
  assert.equal(seen.length, before, 'OpenRouter is answered without sending the key anywhere');
  // A key pasted with a trailing newline is still the key.
  const pasted = (await call('providerModels', { config: { baseUrl }, secret: 'sk-good\n' })).ok.value;
  assert.equal(pasted.valid, true); assert.equal(seen.at(-1).key, 'sk-good');
  const wrong = (await call('providerModels', { config: { baseUrl: `${baseUrl}/nowhere` }, secret: 'sk-good' })).ok.value;
  assert.equal(wrong.reason, 'wrong-url');
  // Checking a key spends nothing but still uses it, so a read-only caller may not.
  assert.equal((await call('providerModels', { config: { baseUrl }, secret: 'sk-good', can_write: false })).err.code, 'FORBIDDEN');
});

test('an estimate prices the request the provider will send and asks unless it is known and within the threshold', async (t) => {
  const call = await service(t);
  const estimate = async (config, params) => (await call('estimate', { config, params, can_write: false })).ok.value;
  const create = await estimate({ model: 'gpt-image-2.5-sunburst' }, { kind: 'create', spec: { style: 'hd' } });
  assert.deepEqual([create.paid, create.quality, create.usd, create.confirm, create.confirmAboveUsd], [true, 'high', 0.0527, true, 0]);
  const fastEdit = await estimate({ confirmAboveUsd: '0.01' }, { kind: 'edit', model: 'gpt-image-2-2026-04-21', spec: { speed: 'fast' } });
  // Edits and animations send no size, so they are priced at the larger 1536×1024 (1.5×).
  assert.deepEqual([fastEdit.model, fastEdit.quality, fastEdit.usd, fastEdit.confirm], ['gpt-image-2-2026-04-21', 'low', 0.009, false]);
  assert.match(fastEdit.note, /1536×1024/);
  const animation = await estimate({ confirmAboveUsd: '0.06' }, { kind: 'animation', model: 'gpt-image-2', spec: { backgroundRemoval: 'none' } });
  assert.deepEqual([animation.quality, animation.usd, animation.confirm], ['medium', 0.0795, true]);
  // Only a dated snapshot borrows its family's price; any other suffix is unknown and asks.
  const pro = await estimate({ confirmAboveUsd: '100' }, { kind: 'create', model: 'gpt-image-2-pro' });
  assert.deepEqual([pro.known, pro.confirm], [false, true]);
  // The default model, a malformed threshold (always ask) and an unpriced model (always ask).
  const fallback = await estimate({ confirmAboveUsd: 'lots' }, { kind: 'edit', spec: { speed: 'standard' } });
  assert.deepEqual([fallback.model, fallback.usd, fallback.confirmAboveUsd, fallback.confirm], ['gpt-image-2', 0.3165, 0, true]);
  const unknown = await estimate({ confirmAboveUsd: '100' }, { kind: 'create', model: 'some-image-model' });
  assert.deepEqual([unknown.known, unknown.usd, unknown.confirm], [false, null, true]);
  const offline = await estimate({ provider: 'deterministic' }, { kind: 'create' });
  assert.deepEqual([offline.paid, offline.confirm], [false, false]);
  assert.equal((await call('estimate', { params: { kind: 'create', model: 'bad model; rm' } })).err.code, 'INVALID_MODEL');
});

test('readiness reports the model, base URL and threshold the frame needs, and setup guidance without a key', async (t) => {
  const call = await service(t);
  const ready = (await call('readiness', { config: { credentialPresent: true, confirmAboveUsd: '0.25' }, can_write: false })).ok.value;
  assert.deepEqual([ready.ready, ready.model, ready.baseUrl, ready.confirmAboveUsd], [true, 'gpt-image-2', 'https://api.openai.com/v1', 0.25]);
  // A read-only viewer is not shown a credential carried in the base URL.
  const proxied = (await call('readiness', { config: { credentialPresent: true, baseUrl: 'https://user:pw@proxy.example/v1?api-key=secret' }, can_write: false })).ok.value;
  assert.equal(proxied.baseUrl, 'https://proxy.example/v1');
  const unset = (await call('readiness', { config: {}, can_write: false })).ok.value;
  assert.equal(unset.reason, 'missing-credential'); assert.ok(unset.guidance.length > 0);
});

test('readiness lists every provider with how it signs in and whether it is set up, and 即梦 is never a website login', async (t) => {
  const call = await service(t);
  const rows = async (config) => Object.fromEntries((await call('readiness', { config, can_write: false })).ok.value.providers.map((row) => [row.id, row]));
  const keyed = await rows({ credentialPresent: true });
  assert.deepEqual(Object.keys(keyed), ['openai-compatible', 'deterministic', 'jimeng']);
  assert.deepEqual([keyed['openai-compatible'].signIn, keyed['openai-compatible'].selected, keyed['openai-compatible'].configured], ['api-key', true, true]);
  assert.deepEqual([keyed.deterministic.signIn, keyed.deterministic.selected], ['none', false]);
  assert.deepEqual([keyed.jimeng.supported, keyed.jimeng.configured, keyed.jimeng.signIn], [false, false, 'api-key']);
  assert.match(keyed.jimeng.message, /website login cannot be used/);
  assert.ok(keyed.jimeng.guidance.some((line) => /never reads browser cookies/.test(line)));
  assert.ok(keyed.jimeng.guidance.some((line) => /Volcengine.*API Key/.test(line)));
  const none = await rows({});
  assert.equal(none['openai-compatible'].configured, false);
  // The placeholder selected: its row is the one in use, and a saved key is still reported as saved.
  const offline = await rows({ provider: 'deterministic', credentialPresent: true });
  assert.deepEqual([offline.deterministic.selected, offline['openai-compatible'].selected, offline['openai-compatible'].configured], [true, false, true]);
});

test('a key pointed at 即梦 / Volcengine is answered with the official route, without sending the key', async (t) => {
  const stderr = []; const call = await service(t, { offline: true, stderr });
  // The interceptor is live: an ordinary host does reach fetch.
  assert.equal((await call('providerModels', { config: { baseUrl: 'https://api.example.test/v1' }, secret: 'k' })).ok.value.reason, 'unreachable');
  assert.match(stderr.join(''), /FETCH https:\/\/api\.example\.test\/v1\/models/); stderr.length = 0;
  for (const baseUrl of ['https://ark.cn-beijing.volces.com/api/v3', 'https://ark.cn-beijing.volces.com./api/v3', 'https://visual.volcengineapi.com', 'https://jimeng.jianying.com/ai-tool']) {
    const answer = (await call('providerModels', { config: { baseUrl }, secret: 'ark-key' })).ok.value;
    assert.deepEqual([answer.valid, answer.reason], [false, 'unsupported-provider'], baseUrl);
    assert.match(answer.message, /即梦/);
    assert.ok(answer.guidance.some((line) => /website login is not an API sign-in/.test(line)));
  }
  assert.doesNotMatch(stderr.join(''), /FETCH/);
});

test('a generation runs on the model the person picked, and the operation records it', async (t) => {
  const { baseUrl, seen } = await provider(t); const call = await service(t);
  const config = { baseUrl, model: 'gpt-image-2' };
  const project = (await call('createProject', { params: { name: 'p' }, config })).ok.value;
  const params = { projectId: project.id, prompt: 'a knight', model: 'gpt-image-2.5-flare', spec: { style: 'hd', assetType: 'character', transparent: false } };
  const operation = (await call('createAsset', { params, config, secret: 'sk-good' })).ok.value;
  assert.equal(operation.model, 'gpt-image-2.5-flare');
  let status = operation.status;
  for (let i = 0; i < 100 && ['queued', 'running'].includes(status); i++) {
    await new Promise((resolve) => setTimeout(resolve, 50));
    status = (await call('getOperation', { params: { projectId: project.id, operationId: operation.id }, config })).ok.value.status;
  }
  assert.equal(status, 'completed');
  assert.deepEqual(seen.filter((hit) => hit.url === '/v1/images/generations'), [{ url: '/v1/images/generations', key: 'sk-good', model: 'gpt-image-2.5-flare' }]);
  assert.equal((await call('createAsset', { params: { ...params, model: '../../etc' }, config, secret: 'sk-good' })).err.code, 'INVALID_MODEL');
});


test('actual queued image work reports activity through success, provider failure and cancellation without status polling', async t => {
  for (const mode of ['success','failure','cancel']) {
    const {baseUrl,seen} = await provider(t,{delayMs:200,status:mode==='failure'?500:200});
    const activity=[]; const call=await service(t,{activity}); const config={baseUrl,model:'gpt-image-2'};
    const project=(await call('createProject',{params:{name:mode},config})).ok.value;
    const result=await call('createAsset',{config,secret:'sk-good',params:{projectId:project.id,prompt:'fake knight',spec:{style:'hd',assetType:'character',transparent:false}}});
    assert.ok(result.ok,result.err?.message);
    assert.equal(activity.at(-1).busy,true,'the host request returned while image work remains live');
    if(mode==='cancel') await call('cancelOperation',{config,params:{projectId:project.id,operationId:result.ok.value.id}});
    const until=Date.now()+5000;
    while(activity.at(-1)?.busy && Date.now()<until) await new Promise(resolve=>setTimeout(resolve,10));
    assert.equal(activity.at(-1).busy,false,mode+' settles its scope without a caller polling');
    assert.deepEqual(activity.map(item=>item.busy),[false,true,false]);
    assert.ok(seen.every(hit=>hit.url==='/v1/images/generations'),'no status polling or extra paid submission');
    assert.ok(seen.length<=1,'only the explicit fake purchase-generation request is sent');
  }
});
