# PBR Render source

`pbr-render-0.1.0-cadre.1.tgz` is built from
https://github.com/dhb861832993-star/pbr-render at `8931eb3`, plus
`cadre-animation.patch`. The patch is checked in so the player changes are readable
without unpacking a binary diff: animation playback/controls, cancellation and
resource cleanup, correct editor-pane proportions, and asset exports.
The corresponding local source commit is `e97d48d` on `codex/gear-cadre-integration`.

To reproduce in a clean upstream checkout:

```sh
git checkout 8931eb3
git apply /path/to/gear-cadre/plugins/3d-previewer/vendor/cadre-animation.patch
pnpm install --frozen-lockfile
pnpm build
pnpm pack --pack-destination /path/to/gear-cadre/plugins/3d-previewer/vendor
```

Run `pnpm --filter @cadre/3d-previewer-plugin update pbr-render` in Cadre after
repacking so pnpm refreshes the local tarball integrity and installed source.
The upstream MIT license and HDR assets remain in the tarball.
