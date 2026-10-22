import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';

const manifest = JSON.parse(await readFile(new URL('./manifest.json', import.meta.url), 'utf8'));
const skill = await readFile(new URL('./skills/gameplay-brief/SKILL.md', import.meta.url), 'utf8');

function frontMatter(text) {
  const match = /^---\n([\s\S]*?)\n---\n/.exec(text);
  assert.ok(match, 'SKILL.md opens with a --- front matter block closed by a line that is exactly ---');
  return Object.fromEntries(match[1].split('\n').map((line) => {
    const at = line.indexOf(':');
    return [line.slice(0, at), line.slice(at + 1).trim()];
  }));
}

test('the manifest declares the gameplay-brief skill', () => {
  assert.deepEqual(manifest.skills, [{ name: 'gameplay-brief' }]);
});

test('the skill is something the daemon will load: descriptive front matter only, no shell lines', () => {
  const fields = frontMatter(skill);
  assert.deepEqual(Object.keys(fields).sort(), ['description', 'name']);
  assert.equal(fields.name, 'gameplay-brief');
  assert.ok(!skill.includes('!`'), 'a skill may not contain a shell line');
  assert.ok(!skill.includes('\r'), 'LF line endings');
});

test('the agent is told when to use it and when to skip it', () => {
  const { description } = frontMatter(skill);
  assert.match(description, /before building/i);
  assert.match(description, /just build it/i);
});

test('the brief covers the agreed design and the agent waits for a yes', () => {
  for (const part of ['Core loop', 'Controls', 'Win and lose', 'sketch', 'mermaid', 'playable prototype']) {
    assert.ok(skill.includes(part), `the brief asks for: ${part}`);
  }
  assert.match(skill, /\*\*stop\*\*/);
  assert.match(skill, /do not write the\s+implementation in the same turn/);
});

test('every Godot Play tool the skill names exists', () => {
  const tools = manifest.contributions.flatMap((c) => c.tools ?? []).map((t) => `godot_play__${t.name}`);
  for (const named of skill.match(/godot_play__\w+/g) ?? []) {
    assert.ok(tools.includes(named), `${named} is a Godot Play tool`);
  }
});
