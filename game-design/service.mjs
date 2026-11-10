import { pathToFileURL } from 'node:url';
import { serve } from './cadre-ipc.mjs';
import { DesignStore } from './store.mjs';
import { ModelActionsStore } from './model-actions.mjs';
import { ToolboxStore } from './toolbox.mjs';
import { CatalogueStore } from './catalogue.mjs';
import { RuntimeBoardStore } from './runtime-board-store.mjs';
const METHODS={'design.read':'read','image.read':'imageRead','notes.save':'notes','metadata.save':'metadata','values.save':'values','image.attach':'image','references.edit':'references','lock.recover':'recoverLock'};
const RUNTIME_BOARDS={'boards.read':'boardsRead','boards.save':'boardsSave'};
const CATALOGUE={'catalogue.read':'catalogue','catalogue.page':'page','catalogue.edit':'edit','catalogue.baseline':'baseline','catalogue.request':'request','catalogue.preview':'preview','catalogue.import.begin':'importBegin','catalogue.import.chunk':'importChunk','catalogue.import.finish':'importFinish','catalogue.import.discard':'importDiscard','catalogue.trash':'trash','catalogue.restore':'restore'};
const TOOLBOX={'toolbox.shelf':'shelf','toolbox.read':'read','toolbox.choices':'choices','toolbox.inspect':'inspect','toolbox.draft':'draft','toolbox.saveRequest':'saveRequest','toolbox.request':'request','toolbox.record':'record','toolbox.import':'import'};
const MODEL_ACTIONS={'model.read':'readModel','model.apply':'applyModel','model.rollback':'rollbackModel'};
export function handlers(){return {...Object.fromEntries(Object.entries(MODEL_ACTIONS).map(([method,operation])=>[method,request=>[new ModelActionsStore(request.workspace)[operation](request.body?.params??{},request.can_write)]])),...Object.fromEntries(Object.entries(TOOLBOX).map(([method,operation])=>[method,request=>[new ToolboxStore(request.workspace)[operation](request.body?.params??{},request.can_write)]])),...Object.fromEntries(Object.entries(CATALOGUE).map(([method,operation])=>[method,request=>[new CatalogueStore(request.workspace)[operation](request.body?.params??{},request.can_write)]])),...Object.fromEntries(Object.entries(RUNTIME_BOARDS).map(([method,operation])=>[method,request=>[new RuntimeBoardStore(request.workspace)[operation](request.body?.params??{},request.can_write)]])),...Object.fromEntries(Object.entries(METHODS).map(([method,operation])=>[method,request=>{
  // Only the daemon-authenticated workspace and write bit carry authority. Params never widen them.
  const store=new DesignStore(request.workspace),params=request.body?.params??{};
  return [operation==='read'?store.read(params.game):store[operation](params,request.can_write)];
}]))};}
if(process.argv[1] && import.meta.url===pathToFileURL(process.argv[1]).href)serve(handlers());
