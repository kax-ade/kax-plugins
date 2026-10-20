/**
 * The handler table every Unreal service hands to `serve` (`cadre-ipc.mjs`).
 *
 * `serve` sends an array answer back as `[value, blob]`, so each handler's value is wrapped in a
 * one-element array: an answer that happens to be an array is then never mistaken for that tuple.
 * The table is a plain object, so an op that is not one of its own keys -- `toString`, `__proto__`
 * -- is `UNKNOWN_METHOD` in `serve` rather than a call to something inherited.
 */
export function handlerTable(handlers) {
  return Object.fromEntries(Object.entries(handlers).map(([op, handle]) => [op, async (request) => [await handle(request)]]));
}
