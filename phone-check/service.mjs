import { chromium } from "playwright-core";
import { serve } from "./cadre-ipc.mjs";
import { createHandlers } from "./handlers.mjs";
import { measure } from "./runner.mjs";
const handlers = createHandlers({ chromium, measure });
serve(
  Object.fromEntries(
    Object.entries(handlers).map(([op, handler]) => [
      op,
      async (request) => [await handler(request)],
    ]),
  ),
);
