export const NATIVE_USAGE = 'Uses your native Codex ChatGPT sign-in and included Codex limits. Image generations use included limits 3–5× faster on average. No API fallback. Cancelling cannot refund usage already consumed.';
export type NativeJob = { id: string; prompt: string; status: string; createdAt: number; code?: string; error?: string; result?: {bytes: number; sha256: string; width: number; height: number} };
/** Resumable pages have a fixed byte ceiling and the same immutable result identity. */
export async function readNative(readPage: (offset: number) => Promise<{offset: number; total: number; sha256: string; base64: string}>, job: NativeJob): Promise<Uint8Array> {
  if (job.status !== 'completed' || !job.result || !Number.isSafeInteger(job.result.bytes) || job.result.bytes < 1 || job.result.bytes > 32 * 1024 * 1024 || !/^[a-f0-9]{64}$/.test(job.result.sha256)) throw new Error('This request has no bounded completed image.');
  const bytes = new Uint8Array(job.result.bytes); let offset = 0;
  while (offset < bytes.length) {
    const page = await readPage(offset);
    if (page.offset !== offset || page.total !== bytes.length || page.sha256 !== job.result.sha256 || typeof page.base64 !== 'string' || page.base64.length > 32768) throw new Error('The native image result changed while downloading.');
    const part = Uint8Array.from(atob(page.base64), c => c.charCodeAt(0));
    if (part.length !== Math.min(24576, bytes.length - offset)) throw new Error('The native image download made invalid progress.');
    bytes.set(part, offset); offset += part.length;
  }
  const hash = Array.from(new Uint8Array(await crypto.subtle.digest('SHA-256', bytes)), n => n.toString(16).padStart(2, '0')).join('');
  if (hash !== job.result.sha256) throw new Error('The native image fingerprint changed.');
  return bytes;
}
