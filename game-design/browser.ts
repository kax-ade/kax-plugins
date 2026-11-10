import { CadreBridge, followHostTheme, installDialogs } from '@cadre/plugin-frame-runtime';
import { DesignView } from './view.js';
import './style.css';
const bridge=new CadreBridge({label:'Game Design',callTimeoutMs:30_000});
const dialogs=installDialogs();
const view=new DesignView(document.body,bridge,text=>dialogs.confirm(text));
void bridge.connect().then(()=>{followHostTheme(bridge);return view.start();}).catch(()=>{document.body.textContent='Game Design could not connect. Reopen this tab to retry.';});
window.addEventListener('pagehide',()=>{view.dispose();bridge.dispose();},{once:true});
