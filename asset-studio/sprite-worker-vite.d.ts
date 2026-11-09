// Vite embeds this worker in the self-contained plugin frame.
declare module '*sprite-worker.mjs?worker&inline' {
 export default class SpriteWorker extends Worker { constructor(); }
}
