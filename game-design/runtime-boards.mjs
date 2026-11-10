import { parseJSON } from './json.mjs';
export const BOARD_FILE = 'gear-zero-leaderboards.json';
export const BOARD_PATHS = [BOARD_FILE, `public/${BOARD_FILE}`];
export const BOARD_LANGUAGES = ['zh', 'zh-Hant', 'en', 'ja', 'ko', 'es'];
export const BOARD_LIMIT = 16 * 1024;
const object = value => value !== null && typeof value === 'object' && !Array.isArray(value);
const title = value => typeof value === 'string' && value.trim() !== '' && [...value].length <= 40;
/** Normalize only the preview; saves retain the submitted JSON bytes and unknown fields. */
export function validateBoards(text) {
 let value;
 try { value = parseJSON(text, BOARD_LIMIT); } catch (error) { return { boards: [], problem: error.message, board: null }; }
 const bad = (problem, board = null) => ({ boards: [], problem, board });
 if (!object(value) || value.version !== 1) return bad('Use a version 1 leaderboard declaration.');
 if (!Array.isArray(value.boards) || value.boards.length < 1 || value.boards.length > 5) return bad('Declare between 1 and 5 boards.');
 const boards = [], ids = new Set();
 for (const [index, raw] of value.boards.entries()) {
  if (!object(raw) || typeof raw.id !== 'string' || !/^[a-z0-9][a-z0-9-]{0,31}$/.test(raw.id)) return bad('Board IDs use 1–32 lower-case letters, digits or hyphens; start with a letter or digit.', index);
  if (ids.has(raw.id)) return bad('Board IDs must be unique.', index);
  if (!title(raw.title)) return bad('A board title needs 1–40 Unicode characters and cannot be only spaces.', index);
  if (!['asc', 'desc'].includes(raw.order)) return bad('Score order must be asc or desc.', index);
  const format = raw.format ?? 'points', min = raw.min ?? 0;
  if (!['points', 'time'].includes(format)) return bad('Score format must be points or time.', index);
  if (!Number.isSafeInteger(min) || !Number.isSafeInteger(raw.max) || min >= raw.max) return bad('Bounds must be safe whole numbers, with minimum smaller than maximum.', index);
  if (raw.maxPerSecond != null && (typeof raw.maxPerSecond !== 'number' || !Number.isFinite(raw.maxPerSecond) || raw.maxPerSecond <= 0 || raw.maxPerSecond > 1e9)) return bad('The rate must be above zero and at most 1,000,000,000 points per second.', index);
  const titles = {};
  if (object(raw.titles)) for (const [tag, name] of Object.entries(raw.titles)) {
   const language = BOARD_LANGUAGES.find(code => code.toLowerCase() === tag.trim().toLowerCase());
   if (language && typeof name === 'string' && title(name.trim())) Object.defineProperty(titles, language, { value: name.trim(), enumerable: true, configurable: true });
  }
  ids.add(raw.id); boards.push({ id: raw.id, title: raw.title, titles, order: raw.order, format, min, max: raw.max, maxPerSecond: raw.maxPerSecond ?? null });
 }
 return { boards, problem: null, board: null };
}
export function localizedBoardTitle(board, language) {
 const base = language.split('-')[0];
 return board.titles[language] ?? board.titles[base] ?? board.titles.en ?? board.title;
}
export function previewScore(boards, id, score, elapsedMs) {
 if (!Number.isFinite(elapsedMs) || elapsedMs < 0) return 'invalid-elapsed';
 const board = boards.find(item => item.id === id);
 if (!board) return 'unknown-board';
 if (!Number.isSafeInteger(score)) return 'not-integer';
 if (score < board.min) return 'below-min';
 if (score > board.max) return 'above-max';
 if (board.maxPerSecond !== null && score > board.maxPerSecond * Math.max(1, elapsedMs / 1000)) return 'too-fast';
 if (board.format === 'time' && score > elapsedMs + 5000) return 'longer-than-run';
 return null;
}
export function formatBoardScore(score, format) {
 if (format !== 'time') return score.toLocaleString('en-US');
 const ms = Math.max(0, Math.floor(score));
 return `${Math.floor(ms / 60000)}:${String(Math.floor(ms / 1000) % 60).padStart(2, '0')}.${String(Math.floor(ms / 10) % 100).padStart(2, '0')}`;
}
