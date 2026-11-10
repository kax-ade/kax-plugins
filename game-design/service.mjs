import { pathToFileURL } from 'node:url';
import { serve } from './cadre-ipc.mjs';
import { RigStore } from './rig-store.mjs';
import { FilmStore } from './film-store.mjs';
import { DesignStore } from './store.mjs';
import { FbxModelStore } from './model-fbx.mjs';
import { ModelActionsStore } from './model-actions.mjs';
import { CatalogueStore } from './catalogue.mjs';
const METHODS={'design.read':'read','image.read':'imageRead','notes.save':'notes','metadata.save':'metadata','values.save':'values','image.attach':'image','references.edit':'references','lock.recover':'recoverLock'};
const CATALOGUE={'catalogue.read':'catalogue','catalogue.page':'page','catalogue.edit':'edit','catalogue.baseline':'baseline','catalogue.request':'request','catalogue.preview':'preview','catalogue.import.begin':'importBegin','catalogue.import.chunk':'importChunk','catalogue.import.finish':'importFinish','catalogue.import.discard':'importDiscard','catalogue.trash':'trash','catalogue.restore':'restore'};
export function handlers(){return {...Object.fromEntries(Object.entries({'model.replace':'replaceModel'}).map(([method,operation])=>[method,request=>[new ModelActionsStore(request.workspace)[operation](request.body?.params??{},request.can_write)]])), 'film.values':request=>[new FilmStore(request.workspace).saveFilmValues(request.body?.params??{},request.can_write)],...Object.fromEntries(Object.entries({'rig.list':'listRigs','rig.read':'readRig','rig.image':'imageRig','rig.save':'saveRig','rig.request':'requestRig'}).map(([method,operation])=>[method,request=>[new RigStore(request.workspace)[operation](request.body?.params??{},request.can_write)]])),...Object.fromEntries(Object.entries({'model.read':'readModel','model.library':'libraryModel','model.preview':'previewModel','model.apply':'applyModel','model.rollback':'rollbackModel','model.fbx.source':'sourceFbx','model.fbx.import':'importFbx','model.fbx.history':'historyFbx'}).map(([method,operation])=>[method,request=>[new FbxModelStore(request.workspace)[operation](request.body?.params??{},request.can_write)]])),...Object.fromEntries(Object.entries(CATALOGUE).map(([method,operation])=>[method,request=>[new CatalogueStore(request.workspace)[operation](request.body?.params??{},request.can_write)]])),...Object.fromEntries(Object.entries(METHODS).map(([method,operation])=>[method,request=>{
  // Only the daemon-authenticated workspace and write bit carry authority. Params never widen them.
  const store=new DesignStore(request.workspace),params=request.body?.params??{};
  return [operation==='read'?store.read(params.game):store[operation](params,request.can_write)];
}]))};}
if(process.argv[1] && import.meta.url===pathToFileURL(process.argv[1]).href){if(process.argv[2]==='--film-worker'){const {film}=await import('./film-worker.mjs');await film(process.argv[3],process.argv[4]);}else serve(handlers());}
