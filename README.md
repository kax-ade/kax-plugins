# gear-cadre-plugins

The official CADRE plugins: `cadre.asset-studio`, `cadre.3d-previewer`, `cadre.ui-studio`,
`cadre.godot-play`, `cadre.desktop-pet`, `cadre.zero-theme`, the Gear Zero plugins
(`cadre.gear-zero-sync`, `cadre.gear-zero-assets`, `cadre.gear-zero-help`), and the Unreal Engine
plugins (`cadre.unreal-project`, `cadre.unreal-build`, `cadre.unreal-test`), plus the shared frame
runtime (`frame-runtime/`), Gear Zero capture code (`gear-zero-shared/`) and Unreal code
(`unreal-shared/`) they build against.

History up to the split was carried over from `plugins/` in
[AlayaGear/gear-cadre](https://github.com/AlayaGear/gear-cadre) with `git subtree split`.

## How this repository relates to gear-cadre

This repository **is** gear-cadre's `plugins/` directory, moved out. gear-cadre still owns
everything that defines a plugin package and builds one: the manifest schema (`@cadre/protocol`),
the build (`packages/client/scripts/build-plugin-packages.mjs`), the pnpm workspace and lockfile,
and the `cadre plugin pack|publish` CLI. So:

- **gear-cadre builds its bundled plugins from here**, pinned to a commit, and ships them inside the
  desktop app. Moving that pin is a gear-cadre PR. Later the pin becomes a list of registry versions.
- **CI here builds against gear-cadre.** `.github/workflows/plugins.yml` checks out gear-cadre
  (`vars.GEAR_CADRE_REF`, default `main`) and puts this commit where its `plugins/` goes.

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

1. Deploy `cadre-registry` (gear-cadre `deploy/`, compose profile `registry`).
2. Configure it to trust this repository's GitHub OIDC tokens for the `cadre` publisher.
3. Set the repository variable `CADRE_REGISTRY_URL` (e.g. the relay origin that serves
   `/registry/v1`). Publishing is the build job's last step (there is no separate job, because the
   org's artifact quota can be full), so a reviewer gate would be a `registry` environment on
   that job; none is configured.

Until then CI still builds, tests and packs everything, and uploads the archives as the
`plugin-packages` artifact.

### CI access to gear-cadre

gear-cadre is private and the organization has deploy keys disabled, so the `build` job reads it
with the secret `GEAR_CADRE_READ_TOKEN`: a fine-grained token (or a GitHub App installation token)
with **Contents: read** on `AlayaGear/gear-cadre` and nothing else. The job's first step fails
with that instruction when the secret is missing.

## Working locally

Check out gear-cadre, put this repository at its `plugins/`, then from the gear-cadre root:

```sh
pnpm install
pnpm --filter "./plugins/**" run --if-present test
node packages/client/scripts/build-plugin-packages.mjs          # plugins/*/dist for this machine
CADRE_BIN=crates/target/debug/cadre node plugins/scripts/release.mjs pack   # every target, into out/
```

### Fixed local Blender mesh tools

3D Asset Studio adds simplify, repair and fit controls for static self-contained GLBs. The daemon
embeds the original `3d-previewer/blender-tools.py` helper at build time and runs user-installed
Blender 4.2–5.x, local-owner macOS only. Updated plugin and daemon are both required. Separate
host confirmations cover version probing, fixed execution and import. Results stay private until
Game Design imports the verified bytes as a new asset; sources and thing bindings are preserved.
Inspection returns bounded geometry measurements without retaining or importing a result.
Private results survive restart for seven days, local receipts for thirty days, with eight outputs
and 64 receipts maximum. History grants no access: a separate confirmed restore checks the current
workspace, game, unchanged source and actual output hash before review and a separate import.
Interrupted jobs never replay; uncertain imports need explicit reconciliation with a duplicate warning.
Confirmed cleanup removes only private custody, including minimal recovery for other workspaces.
No arbitrary script, installer, agent Blender tool, OS sandbox, rigged processing or automatic
version swap is included. This is partial G27 in the Gear Zero parity tracker.

Retained Blender editing in 3D Asset Studio0.5.1 requires its paired Cadre daemon/client and Game Design0.8.1. Documents remain in owner-private daemon state; saves offer review, and a separately confirmed put-back retains immutable checked model versions. Local-owner macOS/static GLBs only; arbitrary scripts, installer and rigged editing are separate.
