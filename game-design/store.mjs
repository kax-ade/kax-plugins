import { constants as C, realpathSync, lstatSync, openSync, closeSync, fstatSync, readSync, writeFileSync, fsyncSync, renameSync, unlinkSync, linkSync, mkdirSync, readdirSync } from 'node:fs';
import { join, dirname, basename, isAbsolute } from 'node:path';
import { createHash, randomUUID } from 'node:crypto';
import { hostname } from 'node:os';
import { TextDecoder } from 'node:util';
import { chapters, replaceChapter, SUGGESTED_CHAPTERS } from './notes.mjs';
import { imageInfo, MAX_UPLOAD, MAX_IMAGE } from './images.mjs';
import { object, parseJSON } from './json.mjs';
const hash=bytes=>createHash('sha256').update(bytes).digest('hex');
const MANIFEST='.cadre-game.json', LOCK='.cadre-design.lock', UPLOADS='references/cadre-design';
const decoder=new TextDecoder('utf-8',{fatal:true});
const json=value=>`${JSON.stringify(value,null,2)}\n`;
function fail(message){throw new Error(message);}
function relative(path,empty=false){
  if(typeof path!=='string' || path.length>512 || (!empty && !path) || /[\\\0:]/.test(path) || isAbsolute(path) || path.split('/').some(part=>part==='..' || part==='.' || !part && path!==''))fail('Choose a safe relative game or file path.');
  return path;
}
function text(value,label,max=160,empty=true){if(typeof value!=='string' || (!empty && !value.trim()) || value.length>max || /\0/.test(value))fail(`Enter a valid ${label}.`);return value;}
const language=/^[A-Za-z]{2,3}(?:-[A-Za-z0-9]{2,8})*$/;
function names(value){if(!object(value) || Object.keys(value).length>32)fail('Use a language-to-name object (up to 32 languages).');for(const [key,name] of Object.entries(value)){if(!language.test(key))fail('Use valid language tags such as en or zh-CN.');text(name,'localized name',160,false);}}
function validatePatch(patch,current){
  if(!object(patch) || Object.keys(patch).some(key=>!['title','names','design'].includes(key)))fail('Only game title, localized names and design metadata can be changed here.');
  if('title' in patch)text(patch.title,'game name',160,false);
  if('names' in patch)names(patch.names);
  if('design' in patch){
    if(current.design && current.design.version!==1)fail('This design version is not supported. Keep its data and use a newer editor.');
    const d=patch.design;
    if(!object(d) || Object.keys(d).some(key=>!['genre','artStyle','languages','leaderboards'].includes(key)))fail('Invalid design fields.');
    for(const key of ['genre','artStyle'])if(key in d)text(d[key],key,2000);
    if('languages' in d && (!Array.isArray(d.languages) || d.languages.length>32 || d.languages.some(tag=>typeof tag!=='string'||!language.test(tag)) || new Set(d.languages.map(tag=>tag.toLowerCase())).size!==d.languages.length))fail('Choose up to 32 unique language tags.');
    if('leaderboards' in d){
      if(!Array.isArray(d.leaderboards) || d.leaderboards.length>24)fail('Use up to 24 leaderboard plans.');
      const ids=new Set();
      for(const board of d.leaderboards){
        if(!object(board) || typeof board.id!=='string' || !/^[a-z][a-z0-9_-]{0,63}$/.test(board.id) || ids.has(board.id))fail('Leaderboard IDs must be unique lower-case names.');ids.add(board.id);names(board.names);
        if(!Object.keys(board.names).length || !['higher','lower'].includes(board.order) || !['run','total'].includes(board.aggregation) || !Number.isFinite(board.min) || !Number.isFinite(board.max) || board.min>board.max)fail('Each leaderboard needs a name, order, run/total mode, and finite minimum no greater than maximum.');
      }
    }
  }
}
/** Bounded file-backed design edits. Node path APIs cannot fence a malicious concurrent directory swap. */
export class DesignStore {
  constructor(workspace){if(typeof workspace!=='string'||!workspace)fail('The daemon must authorize a workspace.');this.workspace=realpathSync(workspace);}
  root(game=''){relative(game,true);this.path(this.workspace,game,true);return join(this.workspace,game);}
  path(root,path,directory=false){
    relative(path,true);let current=root;
    for(const [index,part] of path.split('/').filter(Boolean).entries()){
      current=join(current,part);let stat;try{stat=lstatSync(current);}catch(error){if(error.code==='ENOENT')return join(root,path);throw error;}
      if(stat.isSymbolicLink())fail('Linked paths are not supported. Use regular project files.');
      const final=index===path.split('/').filter(Boolean).length-1;
      if(!final || directory){if(!stat.isDirectory())fail('Expected a regular project directory.');}else if(!stat.isFile())fail('Expected a regular file.');
    }
    return join(root,path);
  }
  file(root,path,max=256*1024){
    const absolute=this.path(root,path);let fd;
    try{fd=openSync(absolute,C.O_RDONLY|(C.O_NOFOLLOW??0));}catch(error){if(error.code==='ENOENT')return {path,version:null,text:null,bytes:null,stat:null};throw error;}
    try{
      const stat=fstatSync(fd);if(!stat.isFile())fail('Expected a regular file.');if(stat.size>max)fail(`${path} exceeds its read limit.`);
      const buffers=[];let size=0;
      for(;;){const buffer=Buffer.alloc(Math.min(65536,max+1-size));const count=readSync(fd,buffer,0,buffer.length,null);if(!count)break;size+=count;if(size>max)fail(`${path} exceeds its read limit.`);buffers.push(buffer.subarray(0,count));}
      const end=fstatSync(fd);if(stat.size!==end.size||stat.mtimeMs!==end.mtimeMs||stat.ctimeMs!==end.ctimeMs)fail(`${path} changed while reading. Refresh and try again.`);
      const bytes=Buffer.concat(buffers);return {path,version:hash(bytes),bytes,text:null,stat};
    }finally{closeSync(fd);}
  }
  utf8(root,path,max){const file=this.file(root,path,max);if(file.bytes)file.text=decoder.decode(file.bytes);return file;}
  manifest(root){
    const file=this.utf8(root,MANIFEST,128*1024);if(!file.bytes)fail('This folder has no .cadre-game.json. Add or adopt a game in Game Library first.');
    const manifest=parseJSON(file.text);
    if(!object(manifest)||manifest.version!==1||typeof manifest.id!=='string'||!manifest.id||typeof manifest.title!=='string'||typeof manifest.engine!=='string'||typeof manifest.notes!=='string'||!Array.isArray(manifest.references))fail('This game manifest is invalid or unsupported. No files were changed.');
    relative(manifest.notes);if(basename(manifest.notes)!=='NOTES.md')fail('The game notes must be a relative NOTES.md file; project instructions are not editable here.');
    const ids=new Set();for(const ref of manifest.references){if(!object(ref)||typeof ref.id!=='string'||!ref.id||ids.has(ref.id)||typeof ref.caption!=='string')fail('Invalid or duplicate game references.');relative(ref.path);ids.add(ref.id);}
    if(manifest.cover){if(!object(manifest.cover)||typeof manifest.cover.id!=='string'||!manifest.cover.id)fail('Invalid project cover.');relative(manifest.cover.path);}
    if(manifest.design && !object(manifest.design))fail('Invalid design metadata.');
    return {file,manifest};
  }
  read(game=''){
    const root=this.root(game),{file,manifest}=this.manifest(root),notes=this.utf8(root,manifest.notes,512*1024),values=this.utf8(root,'data/values.json');
    let valuesError=null;try{if(values.text!==null)parseJSON(values.text);}catch(error){valuesError=error.message;}
    let metadataError=null;try{if('names' in manifest)names(manifest.names);if('design' in manifest){if(!object(manifest.design)||manifest.design.version!==1)fail('This design version is invalid or unsupported.');validatePatch({design:Object.fromEntries(Object.entries(manifest.design).filter(([key])=>['genre','artStyle','languages','leaderboards'].includes(key)))},manifest);}}catch(error){metadataError=error.message;}
    let uploads=[],uploadsError=null;try{uploads=this.uploads(root);}catch(error){uploadsError=error.message;}
    return {game,manifest,manifestVersion:file.version,metadataError,notes:{path:manifest.notes,text:notes.text??'',version:notes.version,sections:chapters(notes.text??''),suggested:SUGGESTED_CHAPTERS},values:{path:'data/values.json',text:values.text??'',version:values.version,error:valuesError},uploads,uploadsError,consistency:'Each source is read separately; this is not a transaction across files.'};
  }
  readSaved(game){
    try{return this.read(game);}catch(error){
      const result=new Error('The edit was saved, but refreshing project files failed. Refresh before another save. '+error.message);
      result.code='EDIT_SAVED_REFRESH_FAILED';throw result;
    }
  }
  ensureDirectory(root,path){if(path==='')return;relative(path);let next=root;for(const part of path.split('/')){next=join(next,part);try{mkdirSync(next);}catch(error){if(error.code!=='EEXIST')throw error;}const stat=lstatSync(next);if(!stat.isDirectory()||stat.isSymbolicLink())fail('Linked or non-directory paths cannot be written.');}}
  check(root,before){
    const now=this.file(root,before.path,before.bytes?Math.max(before.bytes.length,512*1024):512*1024);
    if(now.version!==before.version || (before.stat && (now.stat?.dev!==before.stat.dev || now.stat?.ino!==before.stat.ino)))fail(`${before.path} changed on disk. Keep your draft and refresh.`);
    if(now.stat?.nlink>1)fail('Hardlinked write targets are not supported.');
  }
  replace(root,before,bytes,beforeCommit=()=>{}){
    if(before.stat?.nlink>1)fail('Hardlinked write targets are not supported.');
    const limit=before.path===MANIFEST?128*1024:before.path==='data/values.json'?256*1024:before.path.startsWith(UPLOADS+'/')?MAX_UPLOAD:(before.path.startsWith('assets/imported/')||before.path.startsWith('references/imported/')||/^\.cadre\/toolbox\/results\/[a-f0-9-]{36}\.[a-z0-9]+$/.test(before.path))?4*1024*1024:512*1024;
    if(bytes.length>limit)fail('The saved file exceeds its size limit.');
    const path=this.path(root,before.path),temp=join(dirname(path),`.cadre-design-${randomUUID()}.tmp`);let fd;
    try{
      fd=openSync(temp,C.O_WRONLY|C.O_CREAT|C.O_EXCL|(C.O_NOFOLLOW??0),before.stat?(before.stat.mode&0o777):0o600);writeFileSync(fd,bytes);fsyncSync(fd);closeSync(fd);fd=undefined;
      this.check(root,before);
      beforeCommit();
      if(before.version===null){linkSync(temp,path);unlinkSync(temp);}else renameSync(temp,path);
    }finally{if(fd!==undefined)closeSync(fd);try{unlinkSync(temp);}catch { /* A failed cleanup retains only this operation's exclusive temporary file. */ }}
  }
  checkCustody(input){
    const expected=input.expectedToolboxCustody;if(expected===undefined)return;const game=input.game??'',root=this.root(game),identity=path=>{const stat=lstatSync(path,{bigint:true});if(!stat.isDirectory()||stat.isSymbolicLink())fail('The physical game root changed.');return {dev:String(stat.dev),ino:String(stat.ino)};};
    if(!object(expected)||expected.game!==game||expected.workspace!==this.workspace||JSON.stringify(identity(this.workspace))!==JSON.stringify(expected.workspaceIdentity)||JSON.stringify(identity(root))!==JSON.stringify(expected.gameIdentity)||this.manifest(root).file.version!==expected.manifestSha256)fail('The reviewed physical game or manifest changed. Review it again.');
  }
  write(input,canWrite,operation){
    if(canWrite!==true)fail('This workspace is read-only. Write permission is required.');
    if(!object(input))fail('Expected design edit parameters.');this.checkCustody(input);
    const root=this.root(input.game??''),owner={pid:process.pid,host:hostname(),token:randomUUID()},lock=this.path(root,LOCK);let fd,identity;
    try{fd=openSync(lock,C.O_WRONLY|C.O_CREAT|C.O_EXCL|(C.O_NOFOLLOW??0),0o600);}catch(error){if(error.code==='EEXIST')fail(`Another design edit or an abandoned lock exists at ${LOCK}. Close that operation; recover only a verified stopped owner.`);throw error;}
    try{writeFileSync(fd,json(owner));identity=fstatSync(fd);closeSync(fd);fd=undefined;return operation(root);}finally{
      if(fd!==undefined)closeSync(fd);
      const current=this.utf8(root,LOCK,2048);if(identity&&current.stat?.ino===identity.ino&&current.stat?.dev===identity.dev&&current.text===json(owner))unlinkSync(lock);
    }
  }
  notes(input,canWrite){return this.write(input,canWrite,root=>{const {manifest}=this.manifest(root);if(manifest.id!==input.expectedGameId||manifest.notes!==input.expectedPath)fail('The game identity or notes target changed. Keep your draft, refresh and review the new target.');const file=this.utf8(root,manifest.notes,512*1024);const result=replaceChapter(file.text??'',input);if(Buffer.byteLength(result)>512*1024)fail('The notes exceed the 512 KiB document limit.');this.ensureDirectory(root,dirname(manifest.notes)==='.'?'':dirname(manifest.notes));this.replace(root,file,Buffer.from(result));return this.readSaved(input.game);});}
  metadata(input,canWrite){return this.write(input,canWrite,root=>{const {file,manifest}=this.manifest(root);if(file.version!==input.expectedVersion)fail('The game manifest changed on disk. Keep your draft and refresh.');validatePatch(input.patch,manifest);const next={...manifest,...input.patch};if(input.patch.design){next.design={...manifest.design,version:1,...input.patch.design};if(input.patch.design.leaderboards)next.design.leaderboards=input.patch.design.leaderboards.map(board=>({...manifest.design?.leaderboards?.find(saved=>saved.id===board.id),...board}));}parseJSON(json(next),128*1024);this.replace(root,file,Buffer.from(json(next)));return this.readSaved(input.game);});}
  values(input,canWrite){return this.write(input,canWrite,root=>{const {manifest}=this.manifest(root);if(manifest.id!==input.expectedGameId)fail('The game identity changed. Keep your draft and refresh.');parseJSON(input.text);const file=this.utf8(root,'data/values.json');if(file.version!==input.expectedVersion)fail('Values changed on disk. Keep your draft and refresh.');this.ensureDirectory(root,'data');this.replace(root,file,Buffer.from(input.text));return this.readSaved(input.game);});}
  uploadEntries(root){
    const dir=this.path(root,UPLOADS,true);let entries;try{entries=readdirSync(dir,{withFileTypes:true});}catch(error){if(error.code==='ENOENT')return [];throw error;}
    if(entries.length>96)fail('The design upload directory has more than 96 files. Manage retained files outside the editor before adding more.');
    return entries;
  }
  uploads(root){
    const entries=this.uploadEntries(root);
    let total=0;return entries.filter(entry=>/^[a-f0-9]{64}\.(png|jpg|webp)$/.test(entry.name)).map(entry=>{const file=this.file(root,`${UPLOADS}/${entry.name}`,MAX_IMAGE);total+=file.bytes?.length??0;if(total>32*1024*1024)fail('Retained design uploads exceed 32 MiB. Manage files outside the editor.');const info=imageInfo(file.bytes,MAX_IMAGE);return {id:entry.name.split('.')[0],path:file.path,mime:info.mime,size:file.bytes.length};});
  }
  image(input,canWrite){return this.write(input,canWrite,root=>{
    const {file,manifest}=this.manifest(root);if(file.version!==input.expectedVersion)fail('The game manifest changed on disk. Keep your draft and refresh.');
    if(!['cover','reference'].includes(input.kind))fail('Choose cover or reference.');
    const existing=this.uploads(root);let upload;
    if(input.reuse){relative(input.reuse);upload=existing.find(item=>item.path===input.reuse);if(!upload)fail('Choose an existing retained design upload.');}
    else{
      if(typeof input.base64!=='string'||input.base64.length>Math.ceil(MAX_UPLOAD/3)*4||input.base64.length%4!==0||!/^[A-Za-z0-9+/]*={0,2}$/.test(input.base64))fail('Choose a bounded base64 PNG, JPEG or WebP image.');
      const bytes=Buffer.from(input.base64,'base64'),info=imageInfo(bytes),id=hash(bytes),path=`${UPLOADS}/${id}.${info.extension}`;
      upload={id,path,mime:info.mime,size:bytes.length};
      if(!existing.some(item=>item.path===path)){
        if(this.uploadEntries(root).length>=96||existing.reduce((sum,item)=>sum+item.size,0)+bytes.length>32*1024*1024)fail('The retained upload limit is 96 files and 32 MiB. Reuse an image or manage files outside the editor.');
      }
      upload.bytes=bytes;
    }
    const caption=text(input.caption??'','reference caption',2000);
    if(input.kind==='reference'&&(manifest.references.length>=24||manifest.references.some(ref=>ref.id===upload.id)))fail('Use up to 24 distinct references. This image may already be on the board.');
    this.check(root,file);
    if(upload.bytes){this.ensureDirectory(root,UPLOADS);const image=this.file(root,upload.path,MAX_IMAGE);if(image.version===null)this.replace(root,image,upload.bytes);else if(image.version!==upload.id)fail('An existing upload has unexpected content.');}
    const attachment={id:upload.id,path:upload.path,mime:upload.mime};const next=input.kind==='cover'?{...manifest,cover:attachment}:{...manifest,references:[...manifest.references,{...attachment,caption}]};
    this.replace(root,file,Buffer.from(json(next)));return this.readSaved(input.game);
  });}
  references(input,canWrite){return this.write(input,canWrite,root=>{
    const {file,manifest}=this.manifest(root);if(file.version!==input.expectedVersion)fail('The game manifest changed on disk. Keep your draft and refresh.');let references=manifest.references;
    if(input.action==='order'){if(!Array.isArray(input.ids)||input.ids.length!==references.length||new Set(input.ids).size!==references.length||input.ids.some(id=>!references.some(ref=>ref.id===id)))fail('Reference order must include every existing reference exactly once.');references=input.ids.map(id=>references.find(ref=>ref.id===id));}
    else{if(!references.some(ref=>ref.id===input.id))fail('This reference no longer exists.');if(input.action==='remove')references=references.filter(ref=>ref.id!==input.id);else if(input.action==='caption')references=references.map(ref=>ref.id===input.id?{...ref,caption:text(input.caption,'caption',2000)}:ref);else fail('Choose caption, remove or order.');}
    this.replace(root,file,Buffer.from(json({...manifest,references})));return this.readSaved(input.game);
  });}
  imageRead(input){
    if(!object(input))fail('Expected image parameters.');const root=this.root(input.game??''),{manifest}=this.manifest(root);
    const attached=[manifest.cover,...manifest.references].filter(Boolean),image=attached.find(item=>item.path===input.path)??this.uploads(root).find(item=>item.path===input.path);if(!image)fail('This image is not part of the game design.');
    const file=this.file(root,relative(image.path),MAX_IMAGE),info=imageInfo(file.bytes,MAX_IMAGE),offset=input.offset??0;
    if(!Number.isSafeInteger(offset)||offset<0||offset>file.bytes.length)fail('Invalid image chunk offset.');
    if(input.expectedVersion && input.expectedVersion!==file.version)fail('The image changed while reading.');
    return {base64:file.bytes.subarray(offset,offset+65536).toString('base64'),offset,total:file.bytes.length,version:file.version,mime:info.mime};
  }
  recoverLock(input,canWrite){
    if(canWrite!==true)fail('Write permission is required.');const root=this.root(input?.game??''),file=this.utf8(root,LOCK,2048);if(!file.bytes)return {recovered:false};
    let owner;try{owner=parseJSON(file.text);}catch{fail('This lock has no verifiable owner. Inspect it outside the editor; it was retained.');}
    if(!object(owner)||owner.host!==hostname()||!Number.isSafeInteger(owner.pid)||owner.pid<=0||typeof owner.token!=='string')fail('This lock has no verifiable local owner. It was retained.');
    try{process.kill(owner.pid,0);fail('The lock owner is still running. Close its operation before recovery.');}catch(error){if(error.code!=='ESRCH')throw error;}
    this.check(root,file);unlinkSync(this.path(root,LOCK));return {recovered:true};
  }
}
