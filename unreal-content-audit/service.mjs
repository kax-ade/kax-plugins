/**
 * `cadre.unreal-content-audit`'s Node service: `handlers.mjs` served over the daemon's IPC frame.
 * stdout is the protocol, so nothing else may write to it.
 */
import { serve } from "./cadre-ipc.mjs";
import { handlerTable } from "../unreal-shared/serve.mjs";
import { handlers } from "./handlers.mjs";

serve(handlerTable(handlers));
