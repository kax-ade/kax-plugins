import { RigStore, replaceNumbers } from './rig-store.mjs';
import { parseJSON, object } from './json.mjs';
import { posix } from 'node:path';
const fail=message=>{throw new Error(message);};
/** Numeric-literal-only save for a thing's explicitly declared code-move value groups. */
export class FilmStore extends RigStore {
  saveFilmValues(input,canWrite){return this.write(input,canWrite,root=>{
    const {manifest,file}=this.manifest(root),things=this.things(root),thing=things.rows.find(row=>row.id===input.thing);
    if(manifest.id!==input.expectedGameId||file.version!==input.manifestVersion||things.file.version!==input.thingsVersion)fail('The game or thing changed. Keep your draft and reload explicitly.');
    if(!thing||thing.final===true||thing.state==='final')fail('Choose a non-Final thing before saving move values.');
    const rows=Array.isArray(thing.moves)?thing.moves:object(thing.moves)?Object.values(thing.moves):[];
    const groups=new Set(rows.filter(object).map(m=>m.values).filter(g=>typeof g==='string'&&/^[A-Za-z0-9][A-Za-z0-9_-]{0,79}$/.test(g)));
    const values=this.utf8(root,`${posix.dirname(things.file.path)}/values.json`,256*1024);
    if(!values.bytes||values.version!==input.valuesVersion)fail('Move values changed. Keep your draft and reload explicitly.');
    const raw=parseJSON(values.text),edits=[];
    if(!object(input.changes)||Object.keys(input.changes).length<1||Object.keys(input.changes).length>24)fail('Save one to 24 declared numeric move values.');
    for(const [path,value]of Object.entries(input.changes)){
      const [group,key,...extra]=path.split('.');if(extra.length||typeof key!=='string'||!/^[A-Za-z0-9][A-Za-z0-9_-]{0,79}$/.test(key)||!groups.has(group)||!Object.hasOwn(raw,group))fail('This value group is not declared by the chosen thing.');
      const values=raw[group],entries=object(values?.values)?values.values:values,entry=object(entries)&&Object.hasOwn(entries,key)?entries[key]:undefined;
      const previous=object(entry)?entry.value:entry,min=object(entry)&&typeof entry.min==='number'?entry.min:-10,max=object(entry)&&typeof entry.max==='number'?entry.max:10;
      if(typeof previous!=='number'||!Number.isFinite(previous)||![value,min,max].every(n=>typeof n==='number'&&Number.isFinite(n)&&Math.abs(n)<=1000)||value<min||value>max||previous<min||previous>max)fail('Choose an existing numeric move value inside its declared range.');
      edits.push({path:[group,...(object(values.values)?['values']:[]),key,...(object(entry)?['value']:[])],value});
    }
    this.check(root,file);this.check(root,things.file);this.replace(root,values,replaceNumbers(values.text,edits));
    return {gameId:manifest.id,valuesVersion:this.file(root,values.path).version};
  });}
}
