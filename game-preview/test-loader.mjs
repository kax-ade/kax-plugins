import { registerHooks } from 'node:module';
import { existsSync } from 'node:fs';
// Production builds use Bundler resolution. Let Node's strip-types tests resolve the same local
// .js specifiers to checked-in .ts sources without generating files beside the source.
registerHooks({ resolve(specifier, context, next) {
  if (specifier.startsWith('.') && specifier.endsWith('.js') && context.parentURL) {
    const javascript = new URL(specifier, context.parentURL);
    const typescript = new URL(specifier.slice(0, -3) + '.ts', context.parentURL);
    if (!existsSync(javascript) && existsSync(typescript)) return next(typescript.href, context);
  }
  return next(specifier, context);
} });
