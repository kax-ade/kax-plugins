import { CadreBridge, followHostTheme, installDialogs } from '@cadre/plugin-frame-runtime';
import { CatalogueView } from './catalogue-view.js';
import './catalogue.css';
const bridge=new CadreBridge({label:'Game Assets',callTimeoutMs:30_000});
const dialogs=installDialogs();
const view=new CatalogueView(document.body,bridge,message=>dialogs.confirm(message));
void bridge.connect().then(()=>{followHostTheme(bridge);return view.start();}).catch(()=>{document.body.textContent='Game Assets could not connect. Reopen this tab to retry.';});
window.addEventListener('pagehide',()=>{view.dispose();bridge.dispose();},{once:true});
