# Pixel Studio

The bundled `aseprite` editor adapts MIT-licensed
[dsh-aseprite](https://github.com/Ratevoid/dsh-aseprite) for Gear Cadre. It runs in Cadre's
opaque sandboxed plugin frame; no Aseprite executable, Node service, or provider key is required.

Enable **Pixel Studio** in the machine's Plugins settings, then open it from a session's
plugin menu. The initial **Moonlit Courier** example has 128 × 96 pixels, eight animation
frames, and five editable layers. Use Play, draw on the courier layer, or run the
trim/outline workflow. In a narrow window, maximize the editor group to give the canvas
more room; the workbench's restore control brings the conversation back.

Projects autosave privately in the host's IndexedDB, scoped by machine and session.
Replacing a project also replaces that saved draft, so New, Open, Load example, and
workflow replacement require confirmation even after autosave succeeds.
Export `.aseprite` to keep an independent editable file. PNG exports include the current
frame and a horizontal sprite sheet. Aseprite import supports RGBA sprites with normal
image layers; unsupported groups, tilemaps, and blend modes produce a visible error.

**Ask** stages a real PNG in the selected session's workspace using the same attachment
path as the composer, then sends the prompt to that conversation. It is available only
when the session is writable. Replies appear in chat; they do not automatically replace
pixels.

The pinned source archive in `vendor/` includes the adapter, original DSH entry, codec,
regression tests, license, and editable example assets. For local source development,
`gear-cadre-plugin/scripts/preview.mjs` sets `CADRE_ASEPRITE_SOURCE` to `src/cadre.jsx`.
Production builds resolve the pinned archive with no source override.

![The editable Moonlit Courier animation in Pixel Studio](./example.png)

The editable source is in `gear-cadre-plugin/aseprite`, adapted from upstream
`e6804fe`; the pinned npm version is `0.3.1-cadre.6`.

Validation lives in `packages/client/e2e/plugin-aseprite-*.spec.ts`, the host bridge/save
tests, and the upstream adaptation's `npm test`. The scenario routes are
`buddy-aseprite-open`, `buddy-aseprite-dark`, and `buddy-aseprite-pane`.
