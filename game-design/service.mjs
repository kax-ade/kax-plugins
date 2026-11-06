import { pathToFileURL } from 'node:url';
import { serve } from './cadre-ipc.mjs';
import { RuntimeBoardStore as DesignStore } from './runtime-board-store.mjs';
const METHODS={'boards.read':'boardsRead','boards.save':'boardsSave','design.read':'read','image.read':'imageRead','notes.save':'notes','metadata.save':'metadata','values.save':'values','image.attach':'image','references.edit':'references','lock.recover':'recoverLock'};
export function handlers(){return Object.fromEntries(Object.entries(METHODS).map(([method,operation])=>[method,request=>{
  // Only the daemon-authenticated workspace and write bit carry authority. Params never widen them.
  const store=new DesignStore(request.workspace),params=request.body?.params??{};
  return [operation==='read'?store.read(params.game):store[operation](params,request.can_write)];
}]));}
if(process.argv[1] && import.meta.url===pathToFileURL(process.argv[1]).href)serve(handlers());
