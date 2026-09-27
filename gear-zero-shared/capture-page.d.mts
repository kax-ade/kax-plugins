export function captureGamePage(page: object, url: string, target: string, PNG: unknown, options?: { kind?: string; timeoutMs?: number; settleMs?: number }): Promise<void>;
export function validateFrame(bytes: Buffer, PNG: unknown): { width: number; height: number; data: Buffer };
export function observeGame(): void;
export function inspectGame(kind: string): { error?: string; waiting?: string; start?: boolean; ready?: boolean };
