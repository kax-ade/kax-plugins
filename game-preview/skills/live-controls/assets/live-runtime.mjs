/** Original, opt-in simulation runtime. It does not suspend arbitrary page code. */
const ID = /^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$/;
const STEP_MS = 1000 / 60;
const MAX_STEPS = 240;
const fail = message => { throw new Error(message); };
const record = value => value !== null && typeof value === "object" && !Array.isArray(value);
const keys = (value, allowed, required = allowed) => {
  if (!record(value) || Object.keys(value).some(key => !allowed.includes(key)) || required.some(key => !Object.hasOwn(value, key))) fail("Invalid control fields");
};
const id = value => { if (typeof value !== "string" || !ID.test(value)) fail("Invalid control identifier"); return value; };
const label = value => { if (typeof value !== "string" || !value.trim() || value.length > 160 || value.includes("\0")) fail("Invalid control label"); return value; };
const seed = value => { if (!Number.isInteger(value) || value < 0 || value > 0xffffffff) fail("Invalid unsigned seed"); return value; };
const sync = result => {
  if (result && typeof result.then === "function") {
    // A rejected thenable must not become an unhandled rejection. This cannot
    // cancel arbitrary work the game has already scheduled outside our clock.
    Promise.resolve(result).catch(() => {});
    fail("Live callbacks must be synchronous");
  }
};
const synchronousCallback = callback => typeof callback === "function"
  && Object.getPrototypeOf(callback) === Function.prototype;
const unique = list => { if (new Set(list.map(item => item.id)).size !== list.length) fail("Duplicate control identifier"); return list; };

function dataRecord(value) {
  if (!record(value) || ![null, Object.prototype].includes(Object.getPrototypeOf(value))) fail("Live data requires plain JSON objects");
  const descriptors = Object.getOwnPropertyDescriptors(value), result = Object.create(null);
  for (const name of Reflect.ownKeys(descriptors)) {
    if (typeof name !== "string" || !Object.hasOwn(descriptors[name], "value")) fail("Live data cannot contain accessors or symbols");
    if (!descriptors[name].enumerable) fail("Live data requires enumerable fields; hidden properties are refused");
    result[name] = descriptors[name].value;
  }
  return result;
}
function dataArray(value, limit) {
  if (!Array.isArray(value)) fail("Live data requires a dense array");
  const descriptors = Object.getOwnPropertyDescriptors(value), count = descriptors.length?.value;
  if (!Number.isInteger(count) || count < 0 || count > limit || Reflect.ownKeys(descriptors).length !== count + 1) fail("Live array exceeds its structure limit");
  const result = [];
  for (let index = 0; index < count; index++) {
    if (!descriptors[index] || !Object.hasOwn(descriptors[index], "value") || !descriptors[index].enumerable) fail("Live arrays require enumerable data without holes or accessors");
    result.push(descriptors[index].value);
  }
  return result;
}

function valueSchema(value) {
  value = dataRecord(value);
  const common = ["id", "label", "kind", "value"];
  const extra = value?.kind === "number" ? ["min", "max", "step"] : value?.kind === "enum" ? ["options"] : [];
  keys(value, [...common, ...extra]); id(value.id); label(value.label);
  if (value.kind === "number") {
    if (![value.min, value.max, value.step].every(Number.isFinite) || value.min < -1e9 || value.max > 1e9
      || value.max < value.min || value.step < 1e-6 || (value.max - value.min) / value.step > 1e9) fail("Invalid numeric schema");
  } else if (value.kind === "enum") {
    value.options = dataArray(value.options, 32);
    if (!Array.isArray(value.options) || !value.options.length || value.options.length > 32
      || Array.from(value.options).some(option => typeof option !== "string" || !option.length || option.length > 160 || option.includes("\0"))
      || new Set(value.options).size !== value.options.length) fail("Invalid enum schema");
  } else if (value.kind !== "boolean") fail("Unsupported live value kind");
  checkedValue(value, value.value);
  return structuredClone(value);
}

function checkedValue(schema, value) {
  if (schema.kind === "boolean" && typeof value === "boolean") return value;
  if (schema.kind === "enum" && schema.options.includes(value)) return value;
  if (schema.kind === "number" && Number.isFinite(value) && value >= schema.min && value <= schema.max) {
    const count = (value - schema.min) / schema.step;
    if (Math.abs(count - Math.round(count)) <= 1e-7) return value;
  }
  fail("Value does not match its live schema");
}

function savedJSON(value) {
  let nodes = 0;
  const seen = new Set();
  const copy = (item, depth) => {
    if (++nodes > 1024 || depth > 8) fail("Runtime save exceeds its structure limit");
    if (item === null || typeof item === "boolean" || (typeof item === "number" && Number.isFinite(item))) return item;
    if (typeof item === "string" && item.length <= 4096) return item;
    if (!record(item) && !Array.isArray(item)) fail("Runtime saves require JSON");
    if (seen.has(item)) fail("Runtime saves cannot contain cycles");
    seen.add(item);
    const data = Array.isArray(item) ? dataArray(item, 128) : dataRecord(item);
    const names = Object.keys(data);
    if (names.length > 128) fail("Runtime save exceeds its structure limit");
    const result = Array.isArray(data) ? [] : Object.create(null);
    for (const name of names) {
      if (name.length > 256) fail("Runtime save key exceeds its limit");
      result[name] = copy(data[name], depth + 1);
    }
    seen.delete(item);
    return result;
  };
  const json = JSON.stringify(copy(value, 0));
  if (new TextEncoder().encode(json).byteLength > 65536) fail("Runtime save exceeds its byte limit");
  return json;
}
const commandJSON = value => JSON.parse(savedJSON(value));

/** xorshift32-v1: integer operations are specified by ECMAScript, including zero-seed mapping. */
export function createSeededRandom(initialSeed) {
  let state = seed(initialSeed) || 0x6d2b79f5;
  return () => {
    state ^= state << 13; state ^= state >>> 17; state ^= state << 5;
    return (state >>> 0) / 0x100000000;
  };
}

export function createLiveRuntime(options) {
  options = dataRecord(options);
  keys(options, ["schemaRevision", "seed", "reset", "onStep", "applyValues", "starts", "values", "moments", "saveScope", "sourceValues"], ["schemaRevision", "seed", "reset", "onStep", "saveScope"]);
  const revision = id(options.schemaRevision);
  let sourceValues;
  if (options.sourceValues !== undefined) {
    const binding = dataRecord(options.sourceValues);
    keys(binding, ["path", "version"]);
    if (!["data/values.json", "public/data/values.json"].includes(binding.path) || typeof binding.version !== "string" || !/^[a-f0-9]{64}$/.test(binding.version)) fail("Invalid source values binding");
    sourceValues = Object.freeze({...binding});
  }
  if (!synchronousCallback(options.reset) || !synchronousCallback(options.onStep) || (options.applyValues !== undefined && !synchronousCallback(options.applyValues))) fail("Live runtime requires synchronous callbacks");
  const {reset: resetGame, onStep, applyValues} = options;
  options.saveScope = dataRecord(options.saveScope);
  keys(options.saveScope, ["id", "revision", "label"]);
  const scope = Object.freeze({id: id(options.saveScope.id), revision: id(options.saveScope.revision), label: label(options.saveScope.label)});
  const values = new Map();
  for (const item of unique(dataArray(options.values ?? [], 64).map(valueSchema))) values.set(item.id, item);
  if (values.size && !options.applyValues) fail("Live values require an application callback");
  const starts = new Map(unique(dataArray(options.starts ?? [], 32).map(item => {
    item = dataRecord(item);
    keys(item, ["id", "label", "reset"]); id(item.id); label(item.label);
    if (!synchronousCallback(item.reset)) fail("Named starts require a synchronous reset callback");
    return {...item};
  })).map(item => [item.id, item]));
  const moments = unique(dataArray(options.moments ?? [], 64).map(item => {
    item = dataRecord(item);
    keys(item, ["id", "label", "targetMs"]); id(item.id); label(item.label);
    if (!Number.isFinite(item.targetMs) || item.targetMs < 0 || item.targetMs > 86400000) fail("Invalid moment target");
    return {...item, origin: "start", observedMs: null};
  }));
  if (new TextEncoder().encode(JSON.stringify({values: [...values.values()], starts: [...starts.values()].map(({id, label}) => ({id, label})), moments, scope})).byteLength > 49152) fail("Live schema exceeds its descriptor budget");
  const saves = new Map();
  let currentSeed = seed(options.seed), random = createSeededRandom(currentSeed);
  let tick = 0, last = null, debt = 0, droppedMs = 0, paused = false, rate = 1, faulted = false, startId = null, busy = false, serializing = false, lastSequence = 0, pendingMarks = null;
  const exclusive = callback => {
    if (busy || serializing) fail("Live simulation callbacks cannot re-enter control or advance");
    busy = true;
    try {return callback();} finally {busy = false;}
  };
  const valueMap = () => Object.fromEntries([...values].map(([name, item]) => [name, item.value]));
  const context = () => ({seed: currentSeed, random, values: valueMap(), tick, timeMs: tick * STEP_MS});
  const invoke = callback => {
    try { sync(callback()); } catch (error) { faulted = true; throw error; }
  };
  const reset = (nextSeed, callback, nextStart) => {
    currentSeed = nextSeed; random = createSeededRandom(nextSeed);
    tick = 0; last = null; debt = 0; droppedMs = 0; startId = nextStart;
    for (const moment of moments) moment.observedMs = null;
    invoke(() => callback(context()));
    faulted = false;
  };
  reset(currentSeed, resetGame, null);

  return Object.freeze({
    version: 1,
    describe() {
      return structuredClone({version: 1, schemaRevision: revision, lastSequence, ...(sourceValues ? {sourceValues: {...sourceValues}} : {}),
        capabilities: {pause: true, rates: [1, 2, 4], starts: starts.size > 0, values: values.size > 0, reset: true, clearRuntimeSaves: true},
        saveScope: scope, simulation: {paused, rate, tick, timeMs: tick * STEP_MS, seed: currentSeed, startId, faulted, droppedMs},
        starts: [...starts.values()].map(({id, label}) => ({id, label})), values: [...values.values()],
        moments: moments.map(item => ({...item, source: "game-reported", seed: currentSeed, startId}))});
    },
    apply(command) {
      return exclusive(() => {
      // Copy data properties only. Never execute a field that has been validated
      // through an earlier getter; accessors are refused without invoking them.
      serializing = true;
      try {command = commandJSON(command);} finally {serializing = false;}
      const common = ["kind", "commandId", "sequence", "schemaRevision"];
      const fields = {pause: ["paused"], rate: ["rate"], start: ["startId", "seed"], reset: ["seed", "clearRuntimeSaves", "saveScope"], setValues: ["changes"]};
      if (!record(command) || !Object.hasOwn(fields, command.kind)) fail("Unsupported live command");
      const allowed = [...common, ...fields[command.kind]];
      keys(command, allowed, allowed.filter(key => key !== "saveScope"));
      id(command.commandId);
      if (command.schemaRevision !== revision) fail("The live schema changed");
      if (!Number.isSafeInteger(command.sequence) || command.sequence <= lastSequence || command.sequence > 0x7fffffff) fail("This live command has a stale or invalid sequence");
      if (faulted && !["reset", "start"].includes(command.kind)) fail("Reset the faulted runtime before continuing");
      let apply;
      if (command.kind === "pause") {
        if (typeof command.paused !== "boolean") fail("Invalid pause value");
        apply = () => { paused = command.paused; last = null; debt = 0; };
      } else if (command.kind === "rate") {
        if (![1, 2, 4].includes(command.rate)) fail("Unsupported simulation rate");
        apply = () => { rate = command.rate; last = null; debt = 0; };
      } else if (command.kind === "start") {
        const chosen = starts.get(command.startId); if (!chosen) fail("Unknown named start");
        seed(command.seed); apply = () => reset(command.seed, chosen.reset, chosen.id);
      } else if (command.kind === "reset") {
        seed(command.seed);
        if (typeof command.clearRuntimeSaves !== "boolean") fail("Invalid save clearing choice");
        if (command.clearRuntimeSaves) {
          keys(command.saveScope, ["id", "revision"]);
          if (command.saveScope.id !== scope.id || command.saveScope.revision !== scope.revision) fail("The confirmed save scope changed");
        } else if (command.saveScope !== undefined) fail("Unexpected save clearing scope");
        apply = () => { if (command.clearRuntimeSaves) saves.clear(); reset(command.seed, resetGame, null); };
      } else {
        if (!Array.isArray(command.changes) || !command.changes.length || command.changes.length > 32) fail("Invalid live changes");
        const changes = unique(command.changes.map(item => {
          keys(item, ["id", "value"]); const schema = values.get(item.id); if (!schema) fail("Unknown live value");
          return {id: item.id, value: checkedValue(schema, item.value)};
        }));
        apply = () => {
          const next = {...valueMap(), ...Object.fromEntries(changes.map(item => [item.id, item.value]))};
          invoke(() => applyValues(Object.freeze(next)));
          for (const item of changes) values.get(item.id).value = item.value;
        };
      }
      lastSequence = command.sequence;
      apply();
      return {version: 1, commandId: command.commandId, sequence: command.sequence, schemaRevision: revision, accepted: true, source: "game-reported"};
      });
    },
    advance(timestampMs) {
      return exclusive(() => {
      if (!Number.isFinite(timestampMs) || timestampMs < 0 || timestampMs > Number.MAX_SAFE_INTEGER / 4) fail("Invalid frame timestamp");
      if (last !== null && timestampMs < last) fail("Frame timestamps must be monotonic");
      if (last === null || paused || faulted) { last = timestampMs; return 0; }
      debt += (timestampMs - last) * rate; last = timestampMs;
      const requested = Math.floor((debt + 1e-8) / STEP_MS), count = Math.min(MAX_STEPS, requested);
      if (requested > count) droppedMs = Math.min(Number.MAX_SAFE_INTEGER, droppedMs + (requested - count) * STEP_MS);
      debt -= requested * STEP_MS;
      for (let index = 0; index < count; index++) {
        pendingMarks = new Set();
        try {
          invoke(() => onStep(STEP_MS / 1000, {...context(), tick: tick + 1, timeMs: (tick + 1) * STEP_MS}));
          tick++;
          for (const moment of pendingMarks) moment.observedMs = tick * STEP_MS;
        } finally {pendingMarks = null;}
      }
      return count;
      });
    },
    suspend() { return exclusive(() => { last = null; debt = 0; }); },
    random: () => {if (serializing) fail("Serialization cannot advance the random stream"); return random();},
    mark(momentId) {
      if (serializing) fail("Serialization cannot mark simulation progress");
      const moment = moments.find(item => item.id === momentId); if (!moment) fail("Unknown key moment");
      if (moment.observedMs === null) {
        if (pendingMarks) pendingMarks.add(moment);
        else moment.observedMs = tick * STEP_MS;
      }
    },
    save(name, value) {
      if (serializing) fail("Runtime save serialization cannot re-enter itself");
      serializing = true;
      try {
      id(name); const json = savedJSON(value);
      if (!saves.has(name) && saves.size >= 64) fail("Runtime save count exceeded");
      const total = [...saves].reduce((size, [key, item]) => size + (key === name ? 0 : new TextEncoder().encode(item).byteLength), 0);
      if (total + new TextEncoder().encode(json).byteLength > 262144) fail("Runtime save total exceeded");
      saves.set(name, json);
      } finally {serializing = false;}
    },
    getSave(name) { id(name); return saves.has(name) ? JSON.parse(saves.get(name)) : null; },
  });
}
