import type {SpriteFrame,SpriteSheet} from './sprite-pixels.mjs';
export function decodeGrid(blob:Blob,spec:{columns:number;rows:number;count:number},signal?:AbortSignal,split?:(image:SpriteFrame,spec:{columns:number;rows:number;count:number})=>Promise<SpriteFrame[]>|SpriteFrame[]):Promise<SpriteFrame[]>;
export function decodeVideo(blob:Blob,spec:{start:number;end:number;count:number},signal?:AbortSignal):Promise<SpriteFrame[]>;
export function spriteDocument(frames:SpriteFrame[],fps:number,loop:boolean):Uint8Array;
export function sheetPNG(sheet:SpriteSheet):Promise<Uint8Array>;
export function gridDimensions(blob:Blob):Promise<{width:number;height:number}>;
