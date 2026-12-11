# kax-plugins

The official KAX plugins: `kax.asset-studio`, `kax.3d-previewer`, `kax.ui-studio`,
`kax.godot-play`, `kax.desktop-pet`, `kax.zero-theme`, the Gear Zero plugins
(`kax.gear-zero-sync`, `kax.gear-zero-assets`, `kax.gear-zero-help`), and the Unreal Engine
plugins (`kax.unreal-project`, `kax.unreal-build`, `kax.unreal-test`), plus the shared frame
runtime (`frame-runtime/`), Gear Zero capture code (`gear-zero-shared/`) and Unreal code
(`unreal-shared/`) they build against.

History up to the split was carried over from `plugins/` in
[kax-ade/kax](https://github.com/kax-ade/kax) with `git subtree split`.

## How this repository relates to kax

This repository **is** kax's `plugins/` directory, moved out. kax still owns
everything that defines a plugin package and builds one: the manifest schema (`@kax/protocol`),
the build (`packages/client/scripts/build-plugin-packages.mjs`), the pnpm workspace and lockfile,
and the `kax plugin pack|publish` CLI. So:

- **kax builds its bundled plugins from here**, pinned to a commit, and ships them inside the
  desktop app. Moving that pin is a kax PR. Later the pin becomes a list of registry versions.
- **CI here builds against kax.** `.github/workflows/plugins.yml` checks out kax
  (`vars.KAX_REF`, default `main`) and puts this commit where its `plugins/` goes.

## Releasing

Every plugin's `manifest.json` `version` is its release version, and the registry's versions are
immutable. So:

1. **A PR that changes a plugin must bump its `version`.** CI's version check refuses a change
   without one, because the registry would otherwise keep serving the old bytes under the old
   version. A change to `frame-runtime/` or `gear-zero-shared/` changes every package built from
   it; bump those packages' versions too (the check cannot see that dependency).
2. **On `main`, CI publishes** every `(id, version, platform)` the registry does not already have,
   and skips the rest. Nothing is published from a pull request.

Packages with a native dependency (today Asset Studio, through `sharp`) are built and published
once per platform the desktop app ships for (`linux-x64`, `darwin-arm64`, `win32-x64`); every other
package is published once as `any`. `scripts/release.mjs` decides by looking for native addons in
the built package, not from a list.

### Turning publishing on

Publishing is off until a registry exists. To enable it:

1. Deploy `kax-registry` (kax `deploy/`, compose profile `registry`).
2. Configure it to trust this repository's GitHub OIDC tokens for the `kax` publisher.
3. Set the repository variable `KAX_REGISTRY_URL` (e.g. the relay origin that serves
   `/registry/v1`). Publishing is the build job's last step (there is no separate job, because the
   org's artifact quota can be full), so a reviewer gate would be a `registry` environment on
   that job; none is configured.

Until then CI still builds, tests and packs everything, and uploads the archives as the
`plugin-packages` artifact.

### CI access to kax

kax is private and the organization has deploy keys disabled, so the `build` job reads it
with the secret `KAX_READ_TOKEN`: a fine-grained token (or a GitHub App installation token)
with **Contents: read** on `kax-ade/kax` and nothing else. The job's token check fails
with that instruction when the secret is missing.

## Working locally

Check out kax, put this repository at its `plugins/`, then from the kax root:

```sh
pnpm install
pnpm --filter "./plugins/**" run --if-present test
node packages/client/scripts/build-plugin-packages.mjs          # plugins/*/dist for this machine
KAX_BIN=crates/target/debug/kax node plugins/scripts/release.mjs pack   # every target, into out/
```

### Fixed local Blender mesh tools

3D Asset Studio adds read-only inspect plus simplify, repair and fit controls for static self-contained GLBs. The daemon
embeds the original `3d-previewer/blender-tools.py` helper at build time and runs user-installed
Blender 4.2–5.x, local-owner macOS only. Updated plugin and daemon are both required. Separate
host confirmations cover version probing, fixed execution and import. Results stay private until
Game Design imports the verified bytes as a new asset; sources and thing bindings are preserved.
Inspection returns bounded geometry measurements without retaining or importing a result. No arbitrary script, installer, agent Blender tool, OS sandbox, rigged processing or automatic
version swap is included. This is partial G27 in the Gear Zero parity tracker.
