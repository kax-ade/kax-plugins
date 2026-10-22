import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';

const skill = await readFile(new URL('./skills/game-art/SKILL.md', import.meta.url), 'utf8');

// CADRE shows a generation's status (and notifies when it lands) only from the agent's own
// operation_status calls, so the skill must keep the agent polling until the job settles
// (gear-cadre #1387).
test('the agent is told to keep polling until every generation it started settles', () => {
  assert.match(skill, /\*\*Stay until it lands\.\*\*/);
  assert.match(skill, /`completed`,\s+`failed`, `interrupted` or `cancelled` before you end your turn/);
  assert.match(skill, /Do not reply "it is\s+generating" and stop/);
});

test('the skill is still loadable: front matter, no shell lines, LF endings', () => {
  assert.match(skill, /^---\nname: game-art\ndescription: /);
  assert.ok(!skill.includes('!`'), 'a skill may not contain a shell line');
  assert.ok(!skill.includes('\r'), 'LF line endings');
});
