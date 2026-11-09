/** Stable route vocabulary shared by drafts and the Toolbox form. */
export const generationOperations = {
 'gemini.generate':['image','Generate image · Gear Zero'], 'gemini.edit':['image','Edit image · Gear Zero'],
 'tripo.text':['model','Model from words'], 'tripo.image':['model','Model from image'], 'tripo.multiview':['model','Model from several views'], 'tripo.character':['model','Character model'],
 'tripo.texture':['model','Texture model'], 'tripo.lowpoly':['model','Simplify model'], 'tripo.stylize':['model','Restyle model'], 'tripo.convert':['model','Convert model'], 'tripo.prerig':['model','Prepare model rig'], 'tripo.rig':['model','Rig model'], 'tripo.animate':['model','Animate model'],
 'seedance.text':['video','Video from words'], 'seedance.image':['video','Video from image'],
 'elevenlabs.sfx':['sound','Sound effect'], 'elevenlabs.music':['music','Music'], 'elevenlabs.tts':['sound','Voice from words'], 'elevenlabs.isolate':['sound','Isolate sound'], 'elevenlabs.voice-change':['sound','Change voice'],
};
export const toolboxOperations=[['image-generate','Generate image · configured image API or native Codex'],['image-edit','Edit image · configured image API or native Codex'],['sprite-grid','Generate action grid'],['sprite-extract','Extract grid/video frames'],['model-inspect','Inspect model'],...Object.entries(generationOperations).map(([id,[,title]])=>[id,title])];
export function operationKind(operation){return generationOperations[operation]?.[0]??(operation==='model-inspect'?'model':'image');}
export function generationFields(input){
 const fail=()=>{throw new Error('Use bounded generation parameters and valid server source IDs.');};
 const parameters=input.parameters??{};
 if(!parameters||typeof parameters!=='object'||Array.isArray(parameters)||JSON.stringify(parameters).length>8192||Object.keys(parameters).length>32)fail();
 for(const [key,value] of Object.entries(parameters))if(key.length>80||key.includes('\0')||!(typeof value==='boolean'||typeof value==='number'&&Number.isFinite(value)||typeof value==='string'&&value.length<=1000&&!value.includes('\0')||Array.isArray(value)&&value.length<=32&&value.every(s=>typeof s==='string'&&s.length<=160&&!s.includes('\0'))))fail();
 const result={parameters};
 if(['gemini.generate','tripo.text','seedance.text','elevenlabs.sfx','elevenlabs.music','elevenlabs.tts'].includes(input.operation)&&!(typeof input.prompt==='string'&&input.prompt.trim()))throw new Error('Describe what to generate.');
 if(['gemini.edit','tripo.image','seedance.image','elevenlabs.isolate','elevenlabs.voice-change'].includes(input.operation)&&!input.input&&!input.inputAssetId)throw new Error('Choose a local input or generated input asset.');
 if(['tripo.texture','tripo.lowpoly','tripo.stylize','tripo.convert','tripo.prerig','tripo.rig','tripo.animate'].includes(input.operation)&&!input.sourceAssetId&&!input.sourceJobId)throw new Error('Choose a retained model asset or job.');
 if(input.sourceAssetId&&input.sourceJobId||input.input&&input.inputAssetId)throw new Error('Choose one source identity.');
 if(input.operation==='tripo.multiview'&&!input.references)throw new Error('Choose two to four multiview references.');
 for(const [field,prefix] of [['inputAssetId','genasset_'],['sourceAssetId','genasset_'],['sourceJobId','genjob_']])if(input[field]){if(typeof input[field]!=='string'||input[field].length>128||!new RegExp(`^${prefix}[A-Za-z0-9_-]+$`).test(input[field]))fail();result[field]=input[field];}
 if(input.references!==undefined){if(!Array.isArray(input.references)||input.references.length<2||input.references.length>4)fail();const views=new Set();for(const ref of input.references){if(!ref||typeof ref!=='object'||!['front','left','back','right'].includes(ref.view)||views.has(ref.view)||!((Object.keys(ref).length===2&&typeof ref.inputAssetId==='string'&&/^genasset_[A-Za-z0-9_-]{1,119}$/.test(ref.inputAssetId))||(Object.keys(ref).length===3&&typeof ref.inputPath==='string'&&ref.inputPath.length>0&&ref.inputPath.length<=512&&!/[\\:\0]/.test(ref.inputPath)&&!ref.inputPath.startsWith('/')&&ref.inputPath.split('/').every(p=>p&&p!=='.'&&p!=='..')&&/^[a-f0-9]{64}$/.test(ref.expectedInputSha256))))fail();views.add(ref.view);}if(!views.has('front'))fail();result.references=input.references;}
 return result;
}
