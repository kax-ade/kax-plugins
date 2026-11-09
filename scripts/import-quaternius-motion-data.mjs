// Extract only CC0 motion/rest measurements, never application code, translations or UI.
// Input: the documented numeric format3 recording of Quaternius UAL1+UAL2.
import { readFileSync, writeFileSync, mkdirSync } from 'node:fs';
import { resolve, join } from 'node:path';
import { createHash } from 'node:crypto';
const source=resolve(process.argv[2]??''), destination=resolve(process.argv[3]??'game-design/motions');
const catalogBytes=readFileSync(join(source,'catalog.json')), tracks=readFileSync(join(source,'motions.bin'));
const catalog=JSON.parse(catalogBytes), sha=bytes=>createHash('sha256').update(bytes).digest('hex');
if(catalog.format!==3||catalog.fps!==30||catalog.bones?.length!==52||catalog.actions?.length!==252)throw new Error('Expected the complete 52-bone 252-motion CC0 measurement inventory.');
const ids=new Set();let expectedOffset=0;
const actions=catalog.actions.map(action=>{
 const id=`${action.pack.toLowerCase()}-${action.clip.replace(/([a-z0-9])([A-Z])/g,'$1-$2').toLowerCase().replace(/[^a-z0-9]+/g,'-')}`;
 if(ids.has(id)||!['UAL1','UAL2'].includes(action.pack)||!Number.isSafeInteger(action.frames)||action.frames<2||action.frames>4000||action.offset!==expectedOffset)throw new Error('Unexpected motion inventory.');
 ids.add(id);expectedOffset+=action.frames*(52*8+12);
 return {id,clip:action.clip,pack:action.pack,frames:action.frames,offset:action.offset,loop:/Loop$/.test(action.clip)};
});
if(expectedOffset!==tracks.length)throw new Error('Motion bounds differ from the complete binary.');
for(const name of catalog.bones){const bone=catalog.rest[name];if(!bone||bone.at.length!==3||bone.turn.length!==4||[...bone.at,...bone.turn].some(value=>!Number.isFinite(value)))throw new Error('Invalid rest measurements.');}
const index={version:1,fps:30,license:'CC0-1.0',artist:'Quaternius',sha256:sha(tracks),bones:catalog.bones.map(name=>({name,at:catalog.rest[name].at,turn:catalog.rest[name].turn})),actions};
mkdirSync(destination,{recursive:true});
writeFileSync(join(destination,'index.json'),JSON.stringify(index,null,2)+'\n');
writeFileSync(join(destination,'tracks.bin'),tracks);
const license=readFileSync(new URL('../game-design/motions/LICENSE',import.meta.url));writeFileSync(join(destination,'LICENSE'),license);
writeFileSync(join(destination,'provenance.json'),JSON.stringify({version:1,upstream:['https://quaternius.com/packs/universalanimationlibrary.html','https://quaternius.com/packs/universalanimationlibrary2.html'],licenseSource:{repository:'https://github.com/J-Ponzo/gltf-universal-animation-library',commit:'e24c23cf2a1323488a3faa226ea7ea21f644b73e',path:'LICENSE',sha256:sha(license)},measurementSource:'gear-zero-desktop39ae325a11776b6606d2e3cee5d38a9e4f79f5a2/src/action-library',inputCatalogSHA256:sha(catalogBytes),inputTracksSHA256:sha(tracks),outputIndexSHA256:sha(readFileSync(join(destination,'index.json'))),scope:'CC0 motion/rest numeric data and upstream clip names only. No application code, catalogue translations, tags, thumbnails or UI copied.'},null,2)+'\n');
console.log(`Imported ${actions.length} CC0 motions / ${tracks.length} bytes.`);
