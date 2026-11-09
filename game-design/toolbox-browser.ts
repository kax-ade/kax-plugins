import {CadreBridge,followHostTheme,installDialogs} from '@cadre/plugin-frame-runtime';
import {ToolboxView} from './toolbox-view.js';
import './toolbox.css';
const bridge=new CadreBridge({label:'Toolbox'}),dialogs=installDialogs(),view=new ToolboxView(document.body,bridge,message=>dialogs.confirm(message));
void bridge.connect().then(()=>{followHostTheme(bridge);return view.start();}).catch(()=>{document.body.textContent='Toolbox could not connect. Reopen this tab to retry.';});
window.addEventListener('pagehide',()=>{view.dispose();bridge.dispose();},{once:true});
