export function imageDocument(bytes: Uint8Array, mime: string): Promise<Uint8Array>;
export function isAnimated(bytes: Uint8Array, mime: string): boolean;
export function imagePixels(bytes: Uint8Array, mime?: string, maxSide?: number, size?: { width: number; height: number }): Promise<{width:number;height:number;data:Uint8ClampedArray}>;
