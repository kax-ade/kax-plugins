import test from "node:test";
import assert from "node:assert/strict";
import {createLiveRuntime, createSeededRandom} from "./skills/live-controls/assets/live-runtime.mjs";

let sequence = 0;
const scope = {id: "sample-saves", revision: "scope-1", label: "Temporary sample saves"};
const command = (kind, fields = {}) => ({kind, commandId: `command-${++sequence}`, sequence, schemaRevision: "schema-1", ...fields});
function fixture(extra = {}) {
  const state = {steps: 0, position: 0, mode: "normal", resets: 0};
  const runtime = createLiveRuntime({schemaRevision: "schema-1", seed: 1, saveScope: scope,
    reset(context) {state.steps = 0; state.position = context.random(); state.resets++;},
    onStep(seconds) {state.steps++; state.position += seconds;},
    starts: [{id: "late", label: "Later level", reset(context) {state.steps = 0; state.position = 100 + context.random(); state.resets++;}}],
    values: [{id: "enabled", label: "Enabled", kind: "boolean", value: true},
      {id: "speed", label: "Speed", kind: "number", value: 1, min: 0, max: 10, step: 0.1},
      {id: "mode", label: "Mode", kind: "enum", value: "normal", options: ["normal", "hard"]}],
    applyValues(values) {state.mode = values.mode;}, moments: [{id: "door", label: "First door", targetMs: 2000}], ...extra});
  return {runtime, state};
}

test("failed steps do not publish moment observations beyond completed simulation time", () => {
  for (const asynchronous of [false, true]) {
    const {runtime} = fixture({onStep() {
      runtime.mark("door");
      if (asynchronous) return Promise.reject(Error("step failed"));
      throw Error("step failed");
    }});
    runtime.advance(0);
    assert.throws(() => runtime.advance(17));
    const descriptor = runtime.describe();
    assert.equal(descriptor.simulation.tick, 0);
    assert.equal(descriptor.simulation.faulted, true);
    assert.equal(descriptor.moments[0].observedMs, null);
  }
});

test("non-enumerable array data is refused in schemas, saves and commands", () => {
  const hidden = value => Object.defineProperty([value], "0", {enumerable: false});
  assert.throws(() => fixture({moments: hidden({id: "door", label: "Door", targetMs: 1})}));
  const {runtime} = fixture();
  assert.throws(() => runtime.save("hidden", hidden(1)));
  assert.throws(() => runtime.apply(command("setValues", {changes: hidden({id: "speed", value: 2})})));
});

test("xorshift32-v1 matches independent integer golden vectors", () => {
  const random = createSeededRandom(1);
  assert.deepEqual(Array.from({length: 5}, () => random() * 0x100000000), [270369, 67634689, 2647435461, 307599695, 2398689233]);
  assert.equal(createSeededRandom(2)() * 0x100000000, 540738);
  const zero = createSeededRandom(0);
  assert.notEqual(zero(), 0);
  for (const value of [-1, 2 ** 32, 0.5, NaN, Infinity, "1"]) assert.throws(() => createSeededRandom(value), /seed/);
});

test("pause holds the cooperative simulation and resume does not catch up", () => {
  const {runtime, state} = fixture();
  runtime.advance(0); runtime.advance(1000);
  assert.equal(state.steps, 60);
  runtime.apply(command("pause", {paused: true}));
  const before = runtime.describe().simulation;
  runtime.advance(2000); runtime.advance(10000);
  assert.equal(state.steps, 60);
  assert.equal(runtime.describe().simulation.timeMs, before.timeMs);
  runtime.apply(command("pause", {paused: false}));
  runtime.advance(11000); runtime.advance(12000);
  assert.equal(state.steps, 120);
});

test("1x/2x/4x use exact fixed steps rather than scaling the render count", () => {
  for (const rate of [1, 2, 4]) {
    const {runtime, state} = fixture();
    runtime.apply(command("rate", {rate}));
    runtime.advance(0);
    for (let frame = 1; frame <= 60; frame++) runtime.advance(frame * 1000 / 60);
    assert.equal(state.steps, 60 * rate);
    assert.equal(runtime.describe().simulation.tick, 60 * rate);
    assert.ok(Math.abs(runtime.describe().simulation.timeMs - 1000 * rate) < 1e-9);
  }
});

test("a long frame bounds catch-up and records discarded simulation debt", () => {
  const {runtime, state} = fixture(); runtime.advance(0);
  assert.equal(runtime.advance(60000), 240);
  assert.equal(state.steps, 240);
  assert.ok(Math.abs(runtime.describe().simulation.droppedMs - 56000) < 0.01);
  assert.throws(() => runtime.advance(59999), /monotonic/);
  assert.throws(() => runtime.advance(Infinity), /timestamp/);
  assert.throws(() => runtime.advance(1e308), /timestamp/);
});

test("seeded named starts reproduce explicit sample state and reset moment observations", () => {
  const {runtime, state} = fixture();
  runtime.apply(command("start", {startId: "late", seed: 123}));
  const first = state.position;
  assert.equal(first, 100 + 31682556 / 0x100000000);
  runtime.advance(0); runtime.advance(500); runtime.mark("door");
  assert.ok(Math.abs(runtime.describe().moments[0].observedMs - 500) < 1e-9);
  runtime.apply(command("start", {startId: "late", seed: 123}));
  assert.equal(state.position, first);
  assert.equal(runtime.describe().simulation.tick, 0);
  assert.equal(runtime.describe().moments[0].observedMs, null);
  assert.equal(runtime.describe().moments[0].targetMs, 2000);
  assert.equal(runtime.describe().moments[0].source, "game-reported");
  runtime.apply(command("reset", {seed: 123, clearRuntimeSaves: false}));
  assert.ok(state.position < 1);
});

test("all typed changes validate before an application callback and no stale edit applies", () => {
  let applications = 0;
  const {runtime} = fixture({applyValues() {applications++;}});
  const changes = [{id: "mode", value: "hard"}, {id: "speed", value: 0.3}];
  const receipt = runtime.apply(command("setValues", {changes}));
  assert.equal(receipt.accepted, true); assert.equal(receipt.source, "game-reported");
  assert.equal(applications, 1);
  for (const bad of [
    command("setValues", {schemaRevision: "old", changes}),
    command("setValues", {changes: [{id: "enabled", value: false}, {id: "speed", value: 0.31}]}),
    command("setValues", {changes: [{id: "enabled", value: 1}]}),
    command("setValues", {changes: [{id: "mode", value: "unknown"}]}),
    command("setValues", {changes: [{id: "speed", value: 11}]}),
    command("setValues", {changes: [{id: "unknown", value: 1}]}),
    command("setValues", {changes: [{id: "enabled", value: false}, {id: "enabled", value: true}]}),
    command("pause", {paused: true, script: "attack()"}),
    command("rate", {rate: 8}), command("start", {startId: "unknown", seed: 1}),
  ]) assert.throws(() => runtime.apply(bad));
  assert.equal(applications, 1);
  assert.equal(runtime.describe().values.find(item => item.id === "enabled").value, true);
});

test("normal reset preserves saves; destructive reset requires the exact confirmed scope", () => {
  const {runtime} = fixture(); runtime.save("progress", {level: 3});
  runtime.apply(command("reset", {seed: 2, clearRuntimeSaves: false}));
  assert.deepEqual(runtime.getSave("progress"), {level: 3});
  for (const saveScope of [undefined, {id: "other", revision: scope.revision}, {id: scope.id, revision: "scope-2"}]) {
    assert.throws(() => runtime.apply(command("reset", {seed: 2, clearRuntimeSaves: true, ...(saveScope ? {saveScope} : {})})));
    assert.deepEqual(runtime.getSave("progress"), {level: 3});
  }
  runtime.apply(command("reset", {seed: 2, clearRuntimeSaves: true, saveScope: {id: scope.id, revision: scope.revision}}));
  assert.equal(runtime.getSave("progress"), null);
  assert.equal(runtime.describe().saveScope.id, scope.id);
});

test("save copies, namespaces and quotas cannot clear unrelated browser storage", () => {
  const {runtime} = fixture(); const value = {level: 2}; runtime.save("first", value); value.level = 4;
  const read = runtime.getSave("first"); read.level = 9;
  assert.equal(runtime.getSave("first").level, 2);
  const cyclic = {}; cyclic.self = cyclic;
  const hole = Array(1); hole.extra = 2;
  for (const invalid of [undefined, Infinity, cyclic, {function: () => {}}, new Date(), hole]) assert.throws(() => runtime.save("bad", invalid));
  for (let index = 0; index < 63; index++) runtime.save(`save-${index}`, null);
  assert.throws(() => runtime.save("overflow", null), /count/);
  runtime.save("first", {level: 3});
  assert.throws(() => runtime.save("first", "x".repeat(4097)), /JSON/);
});

test("callback failure faults progression until an explicit successful reset", () => {
  let broken = true;
  const {runtime, state} = fixture({onStep() {if (broken) throw new Error("sample fault");}});
  runtime.advance(0);
  assert.throws(() => runtime.advance(100), /sample fault/);
  assert.equal(runtime.describe().simulation.faulted, true);
  assert.equal(runtime.advance(200), 0);
  assert.throws(() => runtime.apply(command("pause", {paused: false})), /faulted/);
  broken = false; runtime.apply(command("reset", {seed: 1, clearRuntimeSaves: false}));
  assert.equal(runtime.describe().simulation.faulted, false);
  runtime.advance(300); runtime.advance(400); assert.equal(runtime.describe().simulation.tick, 6);
  assert.equal(state.steps, 0);
});

test("descriptors are independent snapshots and callbacks/options cannot be replaced later", () => {
  const options = {schemaRevision: "schema-1", seed: 1, saveScope: {...scope}, reset() {}, onStep() {}};
  const runtime = createLiveRuntime(options);
  options.onStep = () => {throw new Error("replaced callback");};
  options.saveScope.id = "different";
  const descriptor = runtime.describe(); descriptor.saveScope.id = "edited"; descriptor.simulation.rate = 100;
  assert.equal(runtime.describe().saveScope.id, scope.id); assert.equal(runtime.describe().simulation.rate, 1);
  runtime.advance(0); assert.doesNotThrow(() => runtime.advance(100));
});

test("accepted command identifiers are not silently replayed", () => {
  const {runtime} = fixture(); const pause = command("pause", {paused: true});
  runtime.apply(pause); assert.throws(() => runtime.apply(pause), /sequence/);
  for (let index = 0; index < 65; index++) runtime.apply(command("pause", {paused: false}));
  assert.throws(() => runtime.apply(pause), /sequence/);
  assert.throws(() => runtime.apply({...pause, commandId: "x');eval("}));
});

test("step callbacks cannot re-enter progression or control", () => {
  for (const reenter of [runtime => runtime.advance(200), runtime => runtime.apply(command("pause", {paused: true}))]) {
    const {runtime} = fixture({onStep() {reenter(runtime);}});
    runtime.advance(0);
    assert.throws(() => runtime.advance(100), /re-enter/);
    assert.equal(runtime.describe().simulation.faulted, true);
  }
});

test("declared schemas must fit within the native descriptor budget", () => {
  const values = Array.from({length: 64}, (_, index) => ({id: `value-${index}`, label: "Value", kind: "enum", value: "a".repeat(160),
    options: Array.from({length: 32}, (_, option) => option === 0 ? "a".repeat(160) : `${option}-${"x".repeat(150)}`)}));
  assert.throws(() => fixture({values}), /descriptor budget/);
});

test("accessor commands cannot change a validated save-clearing choice", () => {
  const {runtime} = fixture(); runtime.save("progress", 3);
  const reset = command("reset", {seed: 1, clearRuntimeSaves: false}); let reads = 0;
  Object.defineProperty(reset, "clearRuntimeSaves", {enumerable: true, get() {return ++reads > 2;}});
  assert.throws(() => runtime.apply(reset), /accessors/);
  assert.equal(reads, 0); assert.equal(runtime.getSave("progress"), 3);
});

test("sparse enums and accessors in save data are rejected without invoking them", () => {
  assert.throws(() => fixture({values: [{id: "mode", label: "Mode", kind: "enum", value: undefined, options: Array(1)}]}), /array/);
  const {runtime} = fixture(); let getterRan = false;
  assert.throws(() => runtime.save("bad", {get value() {getterRan = true; return 1;}}), /accessors/);
  assert.equal(getterRan, false);
  runtime.save("progress", 4);
  const proxy = new Proxy({value: 1}, {ownKeys() {
    runtime.apply(command("reset", {seed: 1, clearRuntimeSaves: true, saveScope: {id: scope.id, revision: scope.revision}}));
    return ["value"];
  }});
  assert.throws(() => runtime.save("bad", proxy), /re-enter/);
  assert.equal(runtime.getSave("progress"), 4);
});

test("async callbacks are refused and returned rejected promises are consumed", async () => {
  assert.throws(() => fixture({onStep: async () => {}}), /synchronous/);
  const {runtime} = fixture({onStep() {return Promise.reject(new Error("late callback error"));}});
  runtime.advance(0); assert.throws(() => runtime.advance(100), /synchronous/);
  assert.equal(runtime.describe().simulation.faulted, true);
  await new Promise(resolve => setImmediate(resolve));
});

test("replay equivalence also depends on preserved values and saves", () => {
  const resetValues = [];
  const {runtime} = fixture({reset(context) {resetValues.push(context.values.speed);}});
  runtime.apply(command("reset", {seed: 123, clearRuntimeSaves: false}));
  runtime.apply(command("setValues", {changes: [{id: "speed", value: 2}]}));
  runtime.apply(command("reset", {seed: 123, clearRuntimeSaves: false}));
  assert.deepEqual(resetValues, [1, 1, 2]);
});

test("live schemas reject accessors before validating or capturing their values", () => {
  let reads = 0;
  const value = {id: "speed", label: "Speed", kind: "number", min: 0, max: 10, step: 1,
    get value() {return ++reads === 1 ? 1 : 1e20;}};
  assert.throws(() => fixture({values: [value]}), /accessors/);
  assert.equal(reads, 0);
});

test("callback accessors cannot select async functions after synchronous validation", () => {
  let reads = 0;
  const options = {schemaRevision: "schema-1", seed: 1, saveScope: scope, reset() {},
    get onStep() {return ++reads === 1 ? () => {} : async () => {};}};
  assert.throws(() => createLiveRuntime(options), /accessors/); assert.equal(reads, 0);
  const start = {id: "late", label: "Later", get reset() {return ++reads === 1 ? () => {} : async () => {};}};
  assert.throws(() => fixture({starts: [start]}), /accessors/); assert.equal(reads, 0);
});

test("a moment reached during the first step reports the completed step time", () => {
  const times = [];
  const {runtime} = fixture({onStep(_seconds, context) {times.push(context.timeMs); runtime.mark("door");}});
  runtime.advance(0); runtime.advance(1000 / 60);
  assert.equal(times[0], 1000 / 60);
  assert.equal(runtime.describe().moments[0].observedMs, 1000 / 60);
  assert.equal(runtime.describe().simulation.tick, 1);
});

test("symbol accessors are rejected without disturbing the seeded random stream", () => {
  const {runtime} = fixture(); let calls = 0;
  const value = {get [Symbol.toStringTag]() {calls++; runtime.random(); return "Object";}};
  assert.throws(() => runtime.save("bad", value), /accessors or symbols/);
  assert.equal(calls, 0); assert.equal(runtime.random() * 0x100000000, 67634689);
});
test('visibility suspension discards the old real-time anchor without altering pause or simulation time',()=>{
  const live=createLiveRuntime({schemaRevision:'v1',seed:1,saveScope:{id:'s',revision:'v1',label:'Sample'},reset(){},onStep(){}});
  live.advance(0);live.advance(100);const before=live.describe().simulation;
  live.suspend();assert.equal(live.advance(100000),0);assert.equal(live.describe().simulation.tick,before.tick);
  assert.equal(live.describe().simulation.paused,false);assert.equal(live.advance(100100),6);
});
test('closed runtime records reject hidden unknown fields rather than silently dropping them',()=>{
  const options={schemaRevision:'v1',seed:1,saveScope:{id:'s',revision:'v1',label:'Sample'},reset(){},onStep(){}};
  Object.defineProperty(options,'hiddenExtra',{value:true});
  assert.throws(()=>createLiveRuntime(options),/enumerable|plain|hidden/i);
  const live=createLiveRuntime({schemaRevision:'v1',seed:1,saveScope:{id:'s',revision:'v1',label:'Sample'},reset(){},onStep(){}});
  const command={kind:'pause',commandId:'test-hidden',sequence:1,schemaRevision:'v1',paused:true};
  Object.defineProperty(command,'hiddenExtra',{value:true});
  assert.throws(()=>live.apply(command),/enumerable|plain|hidden/i);
  assert.equal(live.describe().simulation.paused,false);
});
