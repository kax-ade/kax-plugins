import {test} from 'node:test';
import assert from 'node:assert/strict';
import {createHash} from 'node:crypto';
import {readNative,NATIVE_USAGE} from './native-images.ts';
const bytes=new Uint8Array(25000).fill(8),hash=createHash('sha256').update(bytes).digest('hex');
const job={id:'one',status:'completed',result:{bytes:bytes.length,sha256:hash}};
function bridge(change=x=>x){return async offset=>change({offset,total:bytes.length,sha256:hash,base64:Buffer.from(bytes.subarray(offset,offset+24576)).toString('base64')});}
test('bounded native result pages reassemble and verify their immutable fingerprint',async()=>{assert.deepEqual(await readNative(bridge(),job),bytes);assert.match(NATIVE_USAGE,/included Codex limits/);assert.match(NATIVE_USAGE,/No API fallback/);});
test('changed identity, invalid progress and corrupt bytes reject the download',async()=>{for(const change of [p=>({...p,total:p.total+1}),p=>({...p,sha256:'x'}),p=>({...p,offset:p.offset+1}),p=>({...p,base64:''}),p=>({...p,base64:Buffer.alloc(Math.min(24576,bytes.length-p.offset)).toString('base64')})])await assert.rejects(readNative(bridge(change),job));});
test('running or oversized results spend no download calls',async()=>{let calls=0;const b=()=>{calls++;throw new Error('unexpected');};for(const bad of [{...job,status:'running'},{...job,result:{...job.result,bytes:32*1024*1024+1}}])await assert.rejects(readNative(b,bad));assert.equal(calls,0);});
