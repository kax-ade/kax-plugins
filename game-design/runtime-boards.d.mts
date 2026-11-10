export type RuntimeBoard = { id: string; title: string; titles: Record<string,string>; order:'asc'|'desc'; format:'points'|'time'; min:number; max:number; maxPerSecond:number|null };
export const BOARD_FILE:string;
export const BOARD_PATHS:string[];
export const BOARD_LANGUAGES:string[];
export const BOARD_LIMIT:number;
export function validateBoards(text:string):{boards:RuntimeBoard[];problem:string|null;board:number|null};
export function localizedBoardTitle(board:RuntimeBoard,language:string):string;
export function previewScore(boards:RuntimeBoard[],id:string,score:number,elapsedMs:number):string|null;
export function formatBoardScore(score:number,format:RuntimeBoard['format']):string;
