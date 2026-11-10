import { CadreBridge, followHostTheme } from '@cadre/plugin-frame-runtime';
import { TripoView } from './view.js';
import './style.css';
const bridge=new CadreBridge({label:'Tripo Membership',callTimeoutMs:480_000});
const view=new TripoView(document.body,bridge);
void bridge.connect().then(()=>{followHostTheme(bridge);return view.start();}).catch(()=>{document.body.textContent='Tripo Membership could not connect. Reopen this tab to retry.';});
window.addEventListener('pagehide',()=>{view.dispose();bridge.dispose();},{once:true});
