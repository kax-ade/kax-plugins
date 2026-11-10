import type {ToolboxBridge} from './toolbox-view.js';
type Source={token:string;title:string;current:boolean};
type Row={id:string;name:string;kind:string;placement:string;createdAt:number;parent:string|null};
type Shelf={source:string;gameId?:string;title?:string;results?:Row[];error?:string};
/** Metadata browsing has its own lifetime; it never retargets the loaded game's forms. */
export class ToolboxShelvesView {
 readonly element=document.createElement('section');
 private token='';private sources:Source[]=[];private shelves=new Map<string,Shelf>();private generation=0;private alive=true;private loading=false;private attempted=0;private error='';private filter='current';private query='';private kind='';private page=0;private currentGameId='';private currentGameFolder='';private opened='';
 private output=document.createElement('div');private filters=document.createElement('div');private toolbar=document.createElement('div');private gameSelect=document.createElement('select');private mounted=false;private pending=false;
 constructor(private bridge:ToolboxBridge){this.element.className='tb-shelves';this.element.setAttribute('aria-label','Cross-game result shelves');this.render();}
 setCurrent(gameId:string,game=''){if(this.currentGameId===gameId&&this.currentGameFolder===game)return;this.currentGameId=gameId;this.currentGameFolder=game;if(this.token||this.loading)this.cancel();}
 dispose(){this.alive=false;this.cancel();this.element.remove();}
 private async call<T>(method:string,params:unknown):Promise<T>{const raw=await this.bridge.call(`host.toolbox.shelves.${method}`,params) as {ok?:boolean;value?:unknown;error?:{message?:string}};if(raw?.ok===false)throw new Error(raw.error?.message??'Shelf request failed.');return (raw?.ok===true?raw.value:raw) as T;}
 private el<K extends keyof HTMLElementTagNameMap>(tag:K,text?:string){const element=document.createElement(tag);if(text!==undefined)element.textContent=text;return element;}
 private button(title:string,action:()=>void){const button=this.el('button',title);button.type='button';button.onclick=action;return button;}
 private cancel(){++this.generation;this.loading=false;const token=this.token;this.token='';if(token)void this.call('cancel',{token}).catch(()=>{});if(this.alive)this.render();}
 private async browse(){
  if(this.pending)return;this.pending=true;
  this.cancel();const seq=++this.generation;this.sources=[];this.shelves.clear();this.attempted=0;this.error='';this.opened='';this.loading=true;this.page=0;this.render();
  const current=()=>this.alive&&seq===this.generation;
  try{
   const plan=await this.call<{token:string;sources:Source[]}>('begin',{currentGameId:this.currentGameId,game:this.currentGameFolder});
   if(!current()){void this.call('cancel',{token:plan.token}).catch(()=>{});return;}
   this.token=plan.token;this.sources=plan.sources;this.render();
   for(const source of this.sources){
    if(!current())return;
    const shelf=await this.call<Shelf>('read',{token:this.token,source:source.token});
    if(!current())return;this.shelves.set(source.token,shelf);this.attempted++;this.renderResults();
   }
  }catch(error){if(current()){this.error=error instanceof Error?error.message:String(error);const token=this.token;this.token='';this.sources=[];this.shelves.clear();if(token)void this.call('cancel',{token}).catch(()=>{});}}
  finally{this.pending=false;if(current())this.loading=false;if(this.alive)this.render();}
 }
 private render(){
  if(!this.mounted){
   this.mounted=true;const main=this.element;
   main.append(this.el('h2','Results across games'),this.el('p','Browse saved result metadata from listed games in your local Game Library. Snapshots and original files are not revalidated here. Open the original game to inspect or import its version.'),this.toolbar);
   const search=this.el('input');search.type='search';search.value=this.query;search.setAttribute('aria-label','Search saved results');search.maxLength=200;search.oninput=()=>{this.query=search.value;this.page=0;this.renderResults();};
   const searchLabel=this.el('label','Search saved results');searchLabel.append(search);
   const gameLabel=this.el('label','Shelf game');this.gameSelect.setAttribute('aria-label','Shelf game');this.gameSelect.onchange=()=>{this.filter=this.gameSelect.value;this.page=0;this.renderResults();};gameLabel.append(this.gameSelect);
   const kindLabel=this.el('label','Shelf media kind'),kind=this.el('select');kind.setAttribute('aria-label','Shelf media kind');
   for(const [id,title]of [['','All media'],['image','Image'],['model','Model'],['video','Video'],['audio','Audio']]){const option=this.el('option',title);option.value=id!;kind.append(option);}
   kind.value=this.kind;kind.onchange=()=>{this.kind=kind.value;this.page=0;this.renderResults();};kindLabel.append(kind);
   this.filters.append(searchLabel,gameLabel,kindLabel);main.append(this.filters,this.output);
  }
  const refresh=this.button(this.token?'Refresh game shelves':'Browse results across games',()=>void this.browse());refresh.disabled=this.pending;this.toolbar.replaceChildren(refresh);
  if(this.loading)this.toolbar.append(this.button('Cancel shelf search',()=>this.cancel()));
  if(!['current','all','other',...this.sources.map(source=>source.token)].includes(this.filter))this.filter='current';
  this.gameSelect.replaceChildren();
  for(const [id,title]of [['current','Current game'],['all','All listed games'],['other','Other games'],...this.sources.map(source=>[source.token,source.title])]){const option=this.el('option',title);option.value=id!;this.gameSelect.append(option);}
  this.gameSelect.value=this.filter;this.renderResults();
 }
 private renderResults(){
  this.output.replaceChildren();if(!this.alive)return;
  if(this.error){const alert=this.el('p',this.error);alert.role='alert';this.output.append(alert);}
  if(!this.token&&!this.loading)return;
  const failed=[...this.shelves.values()].filter(shelf=>shelf.error),rows:{source:Source;shelf:Shelf;row:Row}[]=[];
  for(const source of this.sources){const shelf=this.shelves.get(source.token);if(!shelf||shelf.error)continue;if(this.filter==='current'&&!source.current||this.filter==='other'&&source.current||!['all','current','other'].includes(this.filter)&&source.token!==this.filter)continue;
   for(const row of shelf.results??[])if((!this.kind||row.kind===this.kind)&&`${row.name}\n${shelf.title??source.title}\n${source.title}`.toLocaleLowerCase().includes(this.query.trim().toLocaleLowerCase()))rows.push({source,shelf,row});
  }
  const status=this.el('p',`${this.loading?'Reading':'Read'} ${this.attempted}/${this.sources.length} game shelves · ${rows.length} matching results${failed.length?` · Partial search: ${failed.length} unavailable game shelves`:''}.`);status.role='status';this.output.append(status);
  if(this.opened){const notice=this.el('p',this.opened);notice.role='status';this.output.append(notice);}
  for(const source of this.sources){const shelf=this.shelves.get(source.token);if(shelf?.error)this.output.append(this.el('p',`${source.title}: ${shelf.error}`));}
  if(this.filter==='current'&&!this.sources.some(source=>source.current)&&!this.loading)this.output.append(this.el('p','The loaded game is not listed in this local Game Library. Choose All listed games or add it in Game Library.'));
  if(!rows.length&&!this.loading)this.output.append(this.el('p','No matching saved results in the shelves read.'));
  const pages=Math.max(1,Math.ceil(rows.length/40));this.page=Math.min(this.page,pages-1);
  for(const {source,shelf,row}of rows.slice(this.page*40,this.page*40+40)){
   const article=this.el('article');article.dataset.shelfResult=row.id;article.append(this.el('h3',row.name),this.el('p',`${shelf.title??source.title} · ${row.kind} · ${row.placement}${row.parent?' · newer version':''}`),this.el('p','Saved metadata only · file availability unchecked'));
   const open=this.button('Open original game Toolbox',()=>{if(this.pending)return;this.pending=true;const token=this.token,seq=this.generation;this.render();void this.call<{opened:boolean}>('open',{token,source:source.token}).then(()=>{if(this.alive&&seq===this.generation)this.opened=`Opened ${shelf.title??source.title} Toolbox. Inspect its saved versions there.`;}).catch(error=>{if(this.alive&&seq===this.generation)this.error=error instanceof Error?error.message:String(error);}).finally(()=>{this.pending=false;if(this.alive)this.render();});});open.disabled=this.loading||this.pending;article.append(open);this.output.append(article);
  }
  if(pages>1){const previous=this.button('Previous shelf results',()=>{this.page--;this.renderResults();}),next=this.button('Next shelf results',()=>{this.page++;this.renderResults();});previous.disabled=this.page===0;next.disabled=this.page+1>=pages;this.output.append(previous,this.el('span',` Page ${this.page+1}/${pages} `),next);}
 }
}
