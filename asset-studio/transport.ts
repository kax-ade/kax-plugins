import { CadreBridge, randomId } from '@cadre/plugin-frame-runtime';
export function checked(raw: unknown): any {
  const result = raw as any;
  if (result?.ok === false) throw Object.assign(new Error(`${result.error?.message ?? 'Operation failed'} (${result.error?.code ?? 'ERROR'})`), { code: result.error?.code });
  if (result?.error) throw new Error(typeof result.error === 'string' ? result.error : result.error.message ?? 'Operation failed');
  return result?.ok === true ? result.value : result;
}
export const call = async (bridge: CadreBridge, method: string, params: unknown = {}): Promise<any> => checked(await bridge.call(method, params));
/** Post every segment synchronously, before a layout reload can tear down the sending document. */
export function put(bridge: CadreBridge, bytes: Uint8Array, meta: Record<string, unknown>, signal?: AbortSignal): Promise<any> {
  if (!bytes.length || bytes.length > 160 * 1024 * 1024) return Promise.reject(new Error('Document exceeds the 160 MiB transfer limit.'));
  if (signal?.aborted) return Promise.reject(new Error('Transfer cancelled.'));
  const id = randomId(), pending: Promise<any>[] = [];
  const abort = () => { void call(bridge, 'host.bytes.cancel', { id }).catch(() => {}); };
  signal?.addEventListener('abort', abort, { once: true });
  for (let offset = 0; offset < bytes.length; offset += 8 * 1024 * 1024) pending.push(bridge.callBinary('host.bytes.put', bytes.subarray(offset, offset + 8 * 1024 * 1024), { ...meta, id, offset, total: bytes.length }).then(checked));
  return Promise.all(pending).then(results => { if (signal?.aborted) throw new Error('Transfer cancelled.'); return results.at(-1); }).finally(() => signal?.removeEventListener('abort', abort));
}
export async function get(bridge: CadreBridge, params: Record<string, unknown>): Promise<any> {
  const opened = await call(bridge, 'host.bytes.open', params); if (opened.empty) return opened;
  try {
    if (!Number.isSafeInteger(opened.size) || opened.size < 1 || opened.size > 160 * 1024 * 1024) throw new Error('Invalid document length.');
    const bytes = new Uint8Array(opened.size);
    for (let offset = 0; offset < bytes.length; offset += 8 * 1024 * 1024) {
      const response = await call(bridge, 'host.bytes.read', { id: opened.id, offset }), part = new Uint8Array(response.bytes);
      if (part.length !== Math.min(8 * 1024 * 1024, bytes.length - offset)) throw new Error('Incomplete document transfer.'); bytes.set(part, offset);
    }
    return { ...opened, bytes };
  } finally { await call(bridge, 'host.bytes.close', { id: opened.id }).catch(() => {}); }
}
export async function download(bridge: CadreBridge, token: unknown): Promise<Uint8Array> { return (await get(bridge, { token })).bytes; }
export async function source(bridge: CadreBridge, path: string): Promise<any> {
  const state = await call(bridge, 'resource.state', { path });
  const token = await call(bridge, 'resource.download', { path, fingerprint: state.fingerprint });
  return { ...state, bytes: await download(bridge, token) };
}
