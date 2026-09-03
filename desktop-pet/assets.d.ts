// The sprite sheet is imported as a module and inlined by Vite (`assetsInlineLimit`) into the
// single-file frame document, so the sandboxed frame never fetches it.
declare module "*.webp" {
  const url: string;
  export default url;
}
