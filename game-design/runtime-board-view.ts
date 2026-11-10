import { BOARD_PATHS, BOARD_LANGUAGES, validateBoards, localizedBoardTitle, previewScore, formatBoardScore } from './runtime-boards.mjs';
type File = {path:string;version:string|null;text:string|null};
type Snapshot = {gameId:string;files:File[];activePath:string|null};
type Draft = {text:string;baseline:Snapshot};
const example = JSON.stringify({version:1,boards:[{id:'score',title:'Best score',titles:{en:'Best score',ja:'最高スコア'},order:'desc',format:'points',min:0,max:100000,maxPerSecond:1000}]},null,2)+'\n';
export class RuntimeBoardView {
 private root:HTMLElement;
 private snapshot?:Snapshot;
 private drafts=new Map<string,Draft>();
 private path=BOARD_PATHS[0]!;
 private language='en';
 private score='100';
 private elapsed='1000';
 private boardId='';
 private error='';
 private notice='';
 private result='';
 private disposed=false;
 pending=false;
 constructor(doc:Document,private call:<T>(method:string,params?:Record<string,unknown>)=>Promise<T>,private changed:()=>void){this.root=doc.createElement('section');this.root.className='paper runtime-boards';}
 get dirty(){return this.drafts.size>0;}
 dispose(){this.disposed=true;}
 element(){this.render();return this.root;}
 async refresh(){this.snapshot=await this.call<Snapshot>('boards.read');if(this.disposed)return;if(!this.drafts.size)this.path=this.snapshot.activePath??this.path;this.result='';this.render();}
 private el<K extends keyof HTMLElementTagNameMap>(tag:K,text?:string){const node=this.root.ownerDocument.createElement(tag);if(text!==undefined)node.textContent=text;return node;}
 private async action(run:()=>Promise<void>){if(this.pending||this.disposed)return;this.pending=true;this.error='';this.notice='';this.render();this.changed();try{await run();}catch(error){this.error=error instanceof Error?error.message:'Runtime board action failed.';}finally{this.pending=false;if(!this.disposed){this.render();this.changed();}}}
 private button(label:string,run:()=>Promise<void>|void,disabled=false){const button=this.el('button',label);button.type='button';button.disabled=this.pending||disabled;button.addEventListener('click',()=>{void this.action(async()=>{await run();});});return button;}
 private field(label:string,value:string,change:(value:string)=>void,multiline=false){const wrapper=this.el('label',label),input=multiline?this.el('textarea'):this.el('input');input.value=value;input.setAttribute('aria-label',label);input.disabled=this.pending;input.addEventListener('input',()=>change(input.value));wrapper.append(input);return wrapper;}
 private select(label:string,options:readonly string[],selected:string,change:(value:string)=>void){const wrapper=this.el('label',label),select=this.el('select');select.setAttribute('aria-label',label);select.disabled=this.pending;for(const value of options){const option=this.el('option',value);option.value=value;option.selected=value===selected;select.append(option);}select.addEventListener('change',()=>change(select.value));wrapper.append(select);return wrapper;}
 private render(){
  const s=this.snapshot;this.root.replaceChildren(this.el('p','GEAR ZERO RUNTIME BOARDS'),this.el('h2','Runtime leaderboards'),this.el('p','Edit the declaration your playable build serves. These are separate from the leaderboard plans in Name & direction. Saving changes a local file only; this panel never publishes or submits scores.'));
  if(this.error){const alert=this.el('p',this.error);alert.setAttribute('role','alert');this.root.append(alert);}
  if(this.notice){const status=this.el('p',this.notice);status.setAttribute('role','status');this.root.append(status);}
  if(!s){this.root.append(this.el('p','Load the game’s runtime board files to begin.'));return;}
  this.root.append(this.select('Runtime board file',BOARD_PATHS,this.path,value=>{this.path=value;this.result='';this.render();}),this.el('p',s.activePath?`First declaration served: ${s.activePath}. The root file takes precedence when both exist.`:'No runtime declaration exists. Choose the path your build serves, then save explicitly. Godot uses the root file; a built web game usually uses public/.'),this.button('Refresh runtime files',()=>this.refresh()));
  const file=s.files.find(file=>file.path===this.path)!,draft=this.drafts.get(this.path),text=draft?.text??file.text??example;
  this.root.append(this.field('Runtime leaderboard JSON',text,value=>{this.drafts.set(this.path,{text:value,baseline:draft?.baseline??s});this.result='';},true));
  const checked=validateBoards(text),validation=this.el('p',checked.problem?`Declaration invalid${checked.board===null?'':` at board ${checked.board+1}`}: ${checked.problem}`:`${checked.boards.length} valid board${checked.boards.length===1?'':'s'} · maximum 16 KiB.`);validation.setAttribute('data-board-validation','');this.root.append(validation);
  this.root.append(this.button('Validate declaration',()=>{this.result='';}),this.button('Save runtime board file',async()=>{const held=this.drafts.get(this.path)??{text,baseline:s};this.snapshot=await this.call<Snapshot>('boards.save',{path:this.path,text:held.text,expectedGameId:held.baseline.gameId,expectedFiles:held.baseline.files.map(({path,version})=>({path,version}))});this.drafts.delete(this.path);this.notice='Runtime declaration saved locally. No game or score was published.';},!!checked.problem),this.button('Discard runtime draft',()=>{this.drafts.delete(this.path);this.result='';}));
  if(draft){const compare=this.el('details');compare.append(this.el('summary','Compare latest runtime files'));for(const latest of s.files)compare.append(this.el('h3',latest.path),this.el('pre',latest.text??'(File absent.)'));compare.append(this.button('Keep runtime draft with latest baseline',()=>{this.drafts.set(this.path,{text:draft.text,baseline:s});this.notice='Draft retained against both displayed files. Review and save explicitly.';}));this.root.append(compare);}
  this.root.append(this.el('h3','Localized board names'),this.select('Reader language',BOARD_LANGUAGES,this.language,value=>{this.language=value;this.render();}));
  for(const board of checked.boards)this.root.append(this.el('p',`${localizedBoardTitle(board,this.language)} · ${board.id} · ${board.order==='desc'?'higher':'lower'} scores first · ${formatBoardScore(board.min,board.format)}–${formatBoardScore(board.max,board.format)}`));
  if(checked.boards.length){if(!checked.boards.some(board=>board.id===this.boardId))this.boardId=checked.boards[0]!.id;this.root.append(this.el('h3','Score preview'),this.select('Preview board',checked.boards.map(board=>board.id),this.boardId,value=>{this.boardId=value;this.result='';}),this.field('Preview score',this.score,value=>{this.score=value;this.result='';}),this.field('Elapsed milliseconds',this.elapsed,value=>{this.elapsed=value;this.result='';}),this.button('Check score locally',()=>{const current=validateBoards(this.drafts.get(this.path)?.text??file.text??example);if(current.problem){this.result='Fix the declaration before checking scores.';return;}const problem=previewScore(current.boards,this.boardId,this.score.trim()?Number(this.score):NaN,this.elapsed.trim()?Number(this.elapsed):NaN);this.result=problem?`Would be refused: ${problem}. Nothing is ranked in preview.`:'Score fits the declared checks. Nothing is ranked in preview.';}));}
  if(this.result){const result=this.el('p',this.result);result.setAttribute('data-score-result','');result.setAttribute('role','status');this.root.append(result);}
 }
}
