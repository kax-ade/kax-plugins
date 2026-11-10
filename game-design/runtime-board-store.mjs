import { DesignStore } from './store.mjs';
import { BOARD_PATHS, BOARD_LIMIT, validateBoards } from './runtime-boards.mjs';
export class RuntimeBoardStore extends DesignStore {
 boardFiles(root) { return BOARD_PATHS.map(path => this.utf8(root, path, 64 * 1024)); }
 boardsRead(input = {}) {
  const game = input.game ?? '', root = this.root(game), { manifest } = this.manifest(root), files = this.boardFiles(root);
  return { game, gameId: manifest.id, files: files.map(({ path, version, text }) => ({ path, version, text })), activePath: files.find(file => file.text !== null)?.path ?? null };
 }
 boardsSave(input, canWrite) {
  return this.write(input, canWrite, root => {
   if (!BOARD_PATHS.includes(input.path)) throw new Error('Choose a supported runtime leaderboard file.');
   const { manifest } = this.manifest(root);
   if (manifest.id !== input.expectedGameId) throw new Error('The game identity changed. Keep the draft and refresh.');
   const files = this.boardFiles(root);
   const checkExpected = () => {
   if (this.manifest(root).manifest.id !== input.expectedGameId) throw new Error('The game identity changed. Keep the draft and refresh.');
   const current = this.boardFiles(root);
   if (!Array.isArray(input.expectedFiles) || input.expectedFiles.length !== current.length || current.some((file, index) => input.expectedFiles[index]?.path !== file.path || input.expectedFiles[index]?.version !== file.version)) throw new Error('A runtime board file changed on disk. Keep the draft, refresh and compare both paths.');
   };
   checkExpected();
   if (typeof input.text !== 'string' || Buffer.byteLength(input.text) > BOARD_LIMIT) throw new Error('Runtime leaderboard declarations must fit within 16 KiB.');
   const checked = validateBoards(input.text);
   if (checked.problem) throw new Error(checked.problem);
   const file = files.find(file => file.path === input.path);
   if (input.path.startsWith('public/')) this.ensureDirectory(root, 'public');
   this.replace(root, file, Buffer.from(input.text), checkExpected);
   return this.boardsRead(input);
  });
 }
}
