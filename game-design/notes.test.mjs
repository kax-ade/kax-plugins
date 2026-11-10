import {test} from 'node:test';
import assert from 'node:assert/strict';
import {chapters,replaceChapter} from './notes.mjs';
test('chapter edits cannot swallow later headings or append inside an open fence',()=>{
 const text='## Gameplay\nOld\n## Rules\nKeep\n';
 assert.throws(()=>replaceChapter(text,{title:'Gameplay',expected:'Old\n',text:'```\nexample'}),/fence|chapter|heading/i);
 assert.throws(()=>replaceChapter('```\nexample\n',{title:'Overview',expected:null,text:'New'}),/fence|chapter|heading/i);
});
test('saving a final heading without a line ending retains its exact title',()=>{
 const actual=replaceChapter('## Gameplay',{title:'Gameplay',expected:'',text:'Move around'});
 assert.deepEqual(chapters(actual).map(({title,text})=>({title,text})),[{title:'Gameplay',text:'Move around'}]);
});
test('finds actual chapters and ignores level-two-looking headings in fenced code',()=>{const text='# Game\n\n## Overview\n\nA garden.\n```md\n## Not a chapter\n```\n\n## Rules\n\nKeep.\n';assert.deepEqual(chapters(text).map(c=>c.title),['Overview','Rules']);const changed=replaceChapter(text,{title:'Rules',expected:'\nKeep.\n',text:'\nKeep and verify.\n'});assert.match(changed,/Keep and verify/);assert.ok(changed.startsWith(text.slice(0,text.indexOf('## Rules'))));});
test('preserves CRLF preamble, heading and unrelated chapters byte-for-byte',()=>{const text='Preamble\r\n\r\n## Overview\r\n\r\nBefore\r\n\r\n## Odd name ##\r\n\r\nDo not normalize.\r\n';const old=chapters(text).find(c=>c.title==='Overview');assert.ok(old);const actual=replaceChapter(text,{title:'Overview',expected:old.text,text:'\r\nAfter\r\n\r\n'});assert.equal(actual,'Preamble\r\n\r\n## Overview\r\n\r\nAfter\r\n\r\n## Odd name ##\r\n\r\nDo not normalize.\r\n');});
test('duplicate chapter titles refuse ambiguous replacement',()=>{const text='## Art\nFirst\n## Art\nSecond\n';assert.throws(()=>replaceChapter(text,{title:'Art',expected:'First\n',text:'New'}),/duplicate|ambiguous/i);});
test('missing suggested chapter appends only on explicit save; stale missing baseline refuses',()=>{const text='User notes without chapters.\n';const changed=replaceChapter(text,{title:'Gameplay',expected:null,text:'A careful puzzle.\n'});assert.ok(changed.startsWith(text));assert.match(changed,/## Gameplay\nA careful puzzle/);assert.throws(()=>replaceChapter(changed,{title:'Gameplay',expected:null,text:'Stale'}),/changed/i);assert.throws(()=>replaceChapter(text,{title:'Arbitrary heading',expected:null,text:'No'}),/chapter/i);});
test('same chapter conflict and new chapter delimiters in a body are refused',()=>{assert.throws(()=>replaceChapter('## Overview\nNewer\n',{title:'Overview',expected:'Older\n',text:'No'}),/changed/i);assert.throws(()=>replaceChapter('## Overview\nOld\n',{title:'Overview',expected:'Old\n',text:'## Rules\nReplace'}),/heading|chapter/i);});
