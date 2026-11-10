import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';
import { JSDOM } from 'jsdom';
import { GodotPlayView } from './view.ts';
import { GODOT_PLAY_PLUGIN_ID, GODOT_PLAY_EDITOR_CONTRIBUTION, GODOT_PLAY_SERVICE_CONTRIBUTION, GODOT_PLAY_METHODS, GODOT_PLAY_WRITE_METHODS } from './contract.ts';

const tick = () => new Promise(resolve => setTimeout(resolve, 35));
const deferred = () => { let resolve; const promise = new Promise(done => { resolve = done; }); return { promise, resolve }; };
const ok = value => ({ ok: true, value });
const project = { id: '.', name: 'Little Forest', relativePath: '.', mainScene: 'Scenes/Main.tscn' };
const scenes = [{ path: 'Scenes/Main.tscn', name: 'Main', isMain: true }, { path: 'Scenes/Level2.tscn', name: 'Level2', isMain: false }];

function setup(t, overrides = {}) {
  const dom = new JSDOM('<!doctype html><html><body></body></html>', { pretendToBeVisual: true });
  dom.window.ResizeObserver = class { observe() {} disconnect() {} };
  const calls = [];
  let counter = 0;
  let run;
  const handlers = {
    status: () => ok({ available: true, version: '4.7.stable', executable: '/Applications/Godot.app/Contents/MacOS/Godot' }),
    'host.capabilities': () => ({ native: true, canWrite: true }),
    'project.list': () => ok({ projects: [project] }),
    'scene.list': () => ok({ scenes }),
    'values.read': () => ok({ file: 'data/values.json', version: 'fixture', groups: [{ id: 'economy', name: 'Economy', values: [{ path: 'economy.speed', key: 'speed', name: 'Speed', value: 2, unit: 'x', note: null, when: 'live' }, { path: 'economy.start_cash', key: 'start_cash', name: 'Start cash', value: 100, unit: null, note: null, when: 'restart' }] }], problem: null }),
    'run.start': params => { run = { id: `run-${++counter}`, state: 'starting', projectId: params.projectId, ...('scenePath' in params ? { scenePath: params.scenePath } : {}) }; return ok({ run }); },
    'run.stop': () => { run = { ...run, state: 'stopped' }; return ok({ run }); },
    'run.poll': (_params) => ok({ run: { ...run, state: run.state === 'starting' ? 'running' : run.state }, logs: [], cursor: 0 }),
    'host.viewport': () => ({ accepted: true }),
    ...overrides,
  };
  const bridge = {
    async connect() {},
    async call(method, params = {}) {
      calls.push({ method, params });
      assert.equal(Object.hasOwn(params, 'instanceId'), false, 'identity must come from the trusted bridge');
      assert.equal(Object.hasOwn(params, 'workspace'), false, 'the frame cannot choose a filesystem root');
      const handler = handlers[method];
      assert.ok(handler, `Unexpected method ${method}`);
      return handler(params);
    },
    dispose() { calls.push({ method: 'dispose' }); },
  };
  const view = new GodotPlayView(dom.window.document.body, bridge);
  const stage = dom.window.document.querySelector('[data-testid=godot-viewport]');
  stage.getBoundingClientRect = () => ({ x: 12, y: 141, width: 640, height: 360, top: 141, left: 12, right: 652, bottom: 501 });
  t.after(() => { view.dispose(); dom.window.close(); });
  const get = selector => dom.window.document.querySelector(selector);
  return { view, dom, calls, handlers, get, stage };
}

test('discovers a project and runs the main scene with trusted host viewport hints', async t => {
  const { view, calls, get, stage } = setup(t);
  await view.start();
  assert.equal(get('[aria-label="Godot 项目"]').value, '.');
  assert.equal(get('[data-action=start]').disabled, false);
  await view.startGame();
  await tick();
  assert.deepEqual(calls.find(call => call.method === 'run.start').params, { projectId: '.' });
  assert.equal(get('[data-action=stop]').disabled, false);
  assert.equal(get('[aria-label="Godot 项目"]').disabled, true);
  assert.equal(get('[data-action=refresh]').disabled, true);
  assert.equal(get('main').dataset.state, 'running');
  assert.deepEqual(calls.filter(call => call.method === 'host.viewport').at(-1).params,
    { runId: 'run-1', viewport: { x: 12, y: 141, width: 640, height: 360, visible: true } });
  stage.getBoundingClientRect = () => ({ x: 12, y: 141, width: 480, height: 210 });
  get('.play-logs').dispatchEvent(new (get('.play-logs').ownerDocument.defaultView.Event)('toggle'));
  await tick();
  assert.equal(calls.filter(call => call.method === 'host.viewport').at(-1).params.viewport.height, 210);
  await view.stopGame();
  await tick();
  const cleared = calls.filter(call => call.method === 'host.viewport').at(-1).params;
  assert.equal(cleared.runId, undefined);
  assert.equal(cleared.viewport.visible, false);
  assert.equal(get('main').dataset.state, 'stopped');
});

test('renders bounded read-only game values from the selected project', async t => {
  const { view, get } = setup(t);
  await view.start();
  await tick();
  assert.equal(get('[data-values-group="economy"] h3').textContent, 'Economy');
  assert.equal(get('[data-value-path="economy.speed"] code').textContent, '2');
  assert.equal(get('[data-value-path="economy.speed"] small').textContent, 'x');
  assert.equal(get('[data-value-path="economy.start_cash"] [data-value-when="restart"]').textContent, '重启生效');
});

test('values are read independently when scene discovery fails', async t => {
  const { view, get } = setup(t, {
    'scene.list': () => { throw new Error('scene scan failed'); },
  });
  await view.start();
  await tick();
  assert.equal(get('[data-values-group="economy"] h3').textContent, 'Economy');
  assert.match(get('[role=alert]').textContent, /scene scan failed/);
});

test('late poll cannot resurrect a game after stop', async t => {
  const pending = deferred();
  const { view, get } = setup(t, { 'run.poll': () => pending.promise });
  await view.start();
  await view.startGame();
  await view.stopGame();
  assert.equal(get('main').dataset.state, 'stopped');
  pending.resolve(ok({ run: { id: 'run-1', state: 'running', projectId: '.' }, logs: [], cursor: 0 }));
  await tick();
  assert.equal(get('main').dataset.state, 'stopped');
  assert.equal(get('[data-action=stop]').disabled, true);
});

test('restart waits for confirmed stop before launching the selected scene again', async t => {
  const stopping = deferred();
  const { view, handlers, calls, get } = setup(t);
  await view.start();
  get('[aria-label="运行场景"]').value = 'Scenes/Level2.tscn';
  await view.startGame();
  await tick();
  handlers['run.stop'] = () => stopping.promise;
  const restarting = view.restartGame();
  await tick();
  assert.equal(calls.filter(call => call.method === 'run.start').length, 1);
  assert.equal(get('[data-action=restart]').disabled, true);
  stopping.resolve(ok({ run: { id: 'run-1', projectId: '.', scenePath: 'Scenes/Level2.tscn', state: 'stopped' } }));
  await restarting;
  assert.deepEqual(calls.filter(call => call.method === 'run.start').map(call => call.params), [
    { projectId: '.', scenePath: 'Scenes/Level2.tscn' }, { projectId: '.', scenePath: 'Scenes/Level2.tscn' },
  ]);
  assert.deepEqual(calls.filter(call => ['run.start', 'run.stop'].includes(call.method)).map(call => call.method), ['run.start', 'run.stop', 'run.start']);
});

test('read-only and browser-only hosts refuse to run', async t => {
  for (const capabilities of [{ native: true, canWrite: false, reason: '只读角色' }, { native: false, canWrite: true, reason: '请在 Mac 桌面端打开' }]) {
    await t.test(capabilities.reason, async t => {
      const { view, calls, get } = setup(t, { 'host.capabilities': () => capabilities });
      await view.start();
      await view.startGame();
      assert.equal(get('[data-action=start]').disabled, true);
      assert.equal(get('[data-action=directory]').disabled, true);
      assert.match(get('.play-placeholder p').textContent, new RegExp(capabilities.reason));
      assert.equal(calls.some(call => call.method === 'run.start'), false);
    });
  }
});

test('chooses a directory through the host even with no detected project, and cancellation keeps the tab usable', async t => {
  const chosen = deferred();
  const { view, get, calls } = setup(t, {
    'project.list': () => ok({ projects: [] }),
    'host.chooseDirectory': () => chosen.promise,
  });
  await view.start();
  const button = get('[data-action=directory]');
  assert.ok(button);
  assert.equal(button.disabled, false);
  button.click();
  await tick();
  assert.deepEqual(calls.find(call => call.method === 'host.chooseDirectory').params, {});
  assert.equal(button.disabled, true);
  chosen.resolve({ ok: true });
  await tick();
  assert.equal(button.disabled, false);
  assert.equal(get('[role=alert]').hidden, true);
  assert.equal(calls.some(call => call.method === 'run.start'), false);
});

test('shows the host directory as plain text with the full path in its tooltip', async t => {
  const workspacePath = '/Users/player/游戏/<forest & pond>';
  const { view, get } = setup(t, { 'host.capabilities': () => ({ native: true, canWrite: true, workspacePath }) });
  await view.start();
  const path = get('.play-directory-path');
  assert.equal(path?.textContent, workspacePath);
  assert.equal(path.title, workspacePath);
  assert.equal(path.children.length, 0);
});

test('logs advance the cursor, deduplicate old lines, and render project text without HTML', async t => {
  let polls = 0;
  const { view, calls, get } = setup(t, {
    'run.poll': () => ok({ run: { id: 'run-1', state: 'running', projectId: '.' },
      ...(polls++ === 0 ? { logs: [{ cursor: 1, stream: 'stdout', text: '<img src=x onerror=alert(1)>' }], cursor: 1 }
        : { logs: [{ cursor: 1, stream: 'stdout', text: 'duplicate' }, { cursor: 2, stream: 'stderr', text: 'Parse error' }], cursor: 2, truncated: true }) }),
  });
  await view.start();
  await view.startGame();
  await tick();
  await view.poll();
  assert.deepEqual(calls.filter(call => call.method === 'run.poll').map(call => call.params.cursor), [0, 1]);
  assert.equal(get('.play-log-count').textContent, '2');
  assert.equal(get('.play-log-output img'), null);
  assert.match(get('.play-log-output').textContent, /<img src=x onerror=alert\(1\)>/);
  assert.match(get('.play-log-output').textContent, /\[stderr\] Parse error/);
  assert.doesNotMatch(get('.play-log-output').textContent, /duplicate/);
  assert.equal(get('.play-log-note').hidden, false);
});

test('a late scene list does not replace the newly selected project', async t => {
  const otherScenes = deferred();
  const { view, handlers, get, dom } = setup(t, {
    'project.list': () => ok({ projects: [project, { id: 'other', name: 'Other', relativePath: 'other' }] }),
  });
  await view.start();
  handlers['scene.list'] = params => params.projectId === 'other' ? otherScenes.promise : ok({ scenes });
  const select = get('[aria-label="Godot 项目"]');
  select.value = 'other'; select.dispatchEvent(new dom.window.Event('change'));
  select.value = '.'; select.dispatchEvent(new dom.window.Event('change'));
  await tick();
  otherScenes.resolve(ok({ scenes: [{ path: 'Wrong.tscn', name: 'Wrong', isMain: true }] }));
  await tick();
  assert.equal(get('[aria-label="运行场景"] option[value="Wrong.tscn"]'), null);
  assert.ok(get('[aria-label="运行场景"] option[value="Scenes/Main.tscn"]'));
});

test('startup failure is visible and releases the game surface', async t => {
  const { view, calls, get } = setup(t, {
    'run.poll': () => ok({ run: { id: 'run-1', state: 'failed', projectId: '.', error: 'Main.tscn:3 parse error', exitCode: 1 }, logs: [], cursor: 0 }),
  });
  await view.start();
  await view.startGame();
  await tick();
  assert.equal(get('[role=alert]').hidden, false);
  assert.match(get('[role=alert]').textContent, /Main.tscn:3 parse error/);
  assert.equal(get('[data-action=start]').disabled, false);
  assert.equal(calls.filter(call => call.method === 'host.viewport').at(-1).params.runId, undefined);
});

test('missing Godot and invalid service replies leave a recoverable UI', async t => {
  const { view, get, handlers } = setup(t, { status: () => ok({ available: false, error: '找不到 Godot 4.7' }) });
  await view.start();
  assert.equal(get('[data-action=start]').disabled, true);
  assert.match(get('.play-placeholder p').textContent, /找不到 Godot 4.7/);
  handlers.status = () => ({ unexpected: true });
  await view.refresh();
  assert.match(get('.play-placeholder p').textContent, /无法识别的响应/);
  assert.equal(get('[data-action=refresh]').disabled, false);
});

test('dispose stops this run and clears the viewport before closing the bridge', async t => {
  const { view, calls } = setup(t);
  await view.start();
  await view.startGame();
  await tick();
  const before = calls.length;
  view.dispose();
  assert.deepEqual(calls.slice(before).map(call => call.method), ['run.stop', 'host.viewport', 'dispose']);
  assert.deepEqual(calls[before].params, { runId: 'run-1' });
  assert.equal(calls[before + 1].params.viewport.visible, false);
});

test('manifest contributions and write gate match the public contract', async () => {
  const manifest = JSON.parse(await readFile(new URL('./manifest.json', import.meta.url), 'utf8'));
  assert.equal(manifest.id, GODOT_PLAY_PLUGIN_ID);
  assert.deepEqual(manifest.contributions.map(value => value.id), [GODOT_PLAY_EDITOR_CONTRIBUTION, GODOT_PLAY_SERVICE_CONTRIBUTION]);
  assert.equal(manifest.contributions[0].entry, 'frame/godot-play.editor.html');
  assert.deepEqual([...GODOT_PLAY_WRITE_METHODS], ['run.start', 'run.stop', 'run.poll']);
  for (const method of GODOT_PLAY_WRITE_METHODS) assert.ok(GODOT_PLAY_METHODS.includes(method));
});
