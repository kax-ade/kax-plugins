import {registerHooks} from "node:module";
import {existsSync} from "node:fs";
// Production uses Bundler resolution; strip-types tests resolve local .js imports to source.
registerHooks({resolve(specifier, context, next) {
  if (specifier.startsWith(".") && specifier.endsWith(".js") && context.parentURL) {
    const js = new URL(specifier, context.parentURL), ts = new URL(specifier.slice(0, -3) + ".ts", context.parentURL);
    if (!existsSync(js) && existsSync(ts)) return next(ts.href, context);
  }
  return next(specifier, context);
}});
