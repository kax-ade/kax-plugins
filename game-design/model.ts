export type Image = { id: string; path: string; mime?: string; caption?: string; size?: number };
export type Board = { id: string; names: Record<string,string>; order: 'higher'|'lower'; aggregation: 'run'|'total'; min: number; max: number };
export type Design = { version?: number; genre?: string; artStyle?: string; languages?: string[]; leaderboards?: Board[] };
export type Snapshot = {
 game: string; manifestVersion: string; metadataError?:string|null;
 manifest: { id: string; title: string; names?: Record<string,string>; design?: Design; cover?: Image; references: Image[] };
 notes: { path: string; text: string; version: string|null; sections: { title:string; text:string; duplicate:boolean }[]; suggested: string[] };
 values: { path:string; text:string; version:string|null; error?:string|null };
 uploads: Image[]; uploadsError?:string|null;
};
export interface DesignBridge { connect(): Promise<void>; call(method:string,params?:unknown):Promise<unknown> }
export function namesText(names?: Record<string,string>):string{return Object.entries(names??{}).map(([tag,name])=>`${tag} = ${name}`).join('\n');}
export function parseNames(text:string):Record<string,string>{
 const result:Record<string,string>=Object.create(null) as Record<string,string>;
 for(const line of text.split('\n').filter(line=>line.trim())){const index=line.indexOf('=');if(index<1)throw new Error('Write each localized name as en = Game name.');const tag=line.slice(0,index).trim(),name=line.slice(index+1).trim();if(Object.hasOwn(result,tag))throw new Error('Use each language once.');result[tag]=name;}
 return result;
}
