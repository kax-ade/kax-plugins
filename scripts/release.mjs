// Build, pack and (optionally) publish every official plugin.
//
// This repository is `plugins/` of DASHUIBOJI/gear-cadre, which owns the package format and its
// tooling: `packages/client/scripts/build-plugin-packages.mjs` builds `plugins/<dir>/dist/`, and
// `cadre plugin pack` / `cadre plugin publish` archive and upload one. So this script runs from a
// gear-cadre checkout with this repository checked out as its `plugins/` (see
// .github/workflows/plugins.yml), and it never re-implements either tool.
//
//   node plugins/scripts/release.mjs pack      build for every target, write out/*.tgz + index.json
//   node plugins/scripts/release.mjs publish   upload what `pack` wrote that the registry lacks
//
// Environment: CADRE_BIN (the `cadre` binary), OUT_DIR (default `out`), CADRE_REGISTRY_URL
// (required for `publish`; `pack` uses it only to report what is already published).
//
// # Platforms
//
// A package is platform-specific exactly when its built tree holds a native addon (`*.node`);
// today that is Asset Studio, through `sharp`. Such a package is built and published once per
// target the desktop app ships for; every other package is built once and published as `any`.
// Detected rather than listed, so a plugin that gains a native dependency cannot silently ship
// the build host's binary to every platform.
import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, readdirSync, readFileSync, rmSync, statSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";

const ROOT = process.cwd(); // the gear-cadre checkout
const PLUGINS = join(ROOT, "plugins");
const OUT = resolve(process.env.OUT_DIR ?? "out");
const CADRE = process.env.CADRE_BIN ?? "cadre";
const REGISTRY = (process.env.CADRE_REGISTRY_URL ?? "").replace(/\/+$/, "");

/** The desktop app's shipped targets (DESIGN.md / the alpha EPIC), as `--target` triple → wire `PluginPlatform`. */
const TARGETS = [
  ["x86_64-unknown-linux-gnu", "linux-x64"],
  ["aarch64-apple-darwin", "darwin-arm64"],
  ["x86_64-pc-windows-msvc", "win32-x64"],
];

function run(cmd, args, extraEnv = {}) {
  execFileSync(cmd, args, { cwd: ROOT, stdio: "inherit", env: { ...process.env, ...extraEnv } });
}

/** `plugins/<dir>/dist` for every package the build produced. */
function builtPackages() {
  return readdirSync(PLUGINS)
    .map((dir) => join(PLUGINS, dir, "dist"))
    .filter((dist) => existsSync(join(dist, "manifest.json")))
    .map((dist) => ({ dist, manifest: JSON.parse(readFileSync(join(dist, "manifest.json"), "utf8")) }));
}

function hasNativeAddon(dir) {
  for (const name of readdirSync(dir)) {
    const path = join(dir, name);
    const stat = statSync(path, { throwIfNoEntry: false });
    if (!stat) continue;
    if (stat.isDirectory() ? hasNativeAddon(path) : name.endsWith(".node")) return true;
  }
  return false;
}

function hasNativeBinary(pkg) {
  return (pkg.manifest.contributions ?? []).some(
    (c) =>
      (c.kind === "service" && c.runtime === "native") ||
      (c.kind === "agentProvider" && (c.provider?.drivers ?? []).some((d) => d.runtime === "native")),
  );
}

function build(triple, extraEnv = {}) {
  run("node", ["packages/client/scripts/build-plugin-packages.mjs", "--target", triple], extraEnv);
}

function packInto(entries, pkg, platform) {
  const { id, version } = pkg.manifest;
  const file = `${id}-${version}-${platform}.tgz`;
  run(CADRE, ["plugin", "pack", pkg.dist, "--out", join(OUT, file)]);
  entries.push({ id, version, platform, file });
}

function pack() {
  // Emptied first: CI runs on persistent runners, and archives from an earlier version would
  // otherwise pile up here and ride along in the inspection artifact.
  rmSync(OUT, { recursive: true, force: true });
  mkdirSync(OUT, { recursive: true });
  const entries = [];
  const [[hostTriple, hostPlatform], ...others] = TARGETS;

  build(hostTriple);
  const nodeNative = new Set();
  for (const pkg of builtPackages()) {
    if (hasNativeBinary(pkg)) {
      // Native Rust binaries (including hybrid Rust+Node plugins like asset-studio) are compiled
      // on each platform's own runner rather than cross-linked on Linux.
      packInto(entries, pkg, hostPlatform);
    } else if (hasNativeAddon(pkg.dist)) {
      nodeNative.add(pkg.manifest.id);
      packInto(entries, pkg, hostPlatform);
    } else {
      packInto(entries, pkg, "any");
    }
  }
  // Rebuilding for another target rebuilds Node native-addon packages (`sharp`); native Rust
  // plugins are compiled on each platform's own runner rather than cross-linked on Linux.
  for (const [triple, platform] of nodeNative.size ? others : []) {
    build(triple, { CADRE_NATIVE_PLUGINS_ALLOW_FOREIGN_SKIP: "1" });
    for (const pkg of builtPackages()) if (nodeNative.has(pkg.manifest.id)) packInto(entries, pkg, platform);
  }
  // A source package the build did not produce would simply be absent from the release.
  const packed = new Set(entries.map((e) => e.id));
  const sourceIds = sourcePackageDirs().map((dir) => JSON.parse(readFileSync(join(PLUGINS, dir, "manifest.json"), "utf8")).id);
  const unbuilt = sourceIds.filter((id) => !packed.has(id));
  if (!sourceIds.length || unbuilt.length) throw new Error(`not built: ${unbuilt.join(", ") || "no packages at all"}`);
  // A Node-native-addon package missing a target would publish for some platforms and quietly not others.
  for (const id of nodeNative) {
    const missing = TARGETS.filter(([, platform]) => !entries.some((e) => e.id === id && e.platform === platform));
    if (missing.length) throw new Error(`${id} was not packed for ${missing.map(([, p]) => p).join(", ")}`);
  }
  writeFileSync(join(OUT, "index.json"), `${JSON.stringify(entries, null, 2)}\n`);
  console.log(`packed ${entries.length} archive(s) into ${OUT}`);
}

/** Whether the registry already holds this (id, version, platform). A yanked version still answers. */
async function published({ id, version, platform }) {
  const res = await fetch(`${REGISTRY}/registry/v1/plugins/${id}/versions/${version}`);
  if (res.status === 404) return false;
  if (!res.ok) throw new Error(`GET ${id}@${version}: HTTP ${res.status}`);
  const body = await res.json();
  return (body.assets ?? []).some((asset) => asset.platform === platform);
}

/**
 * The registry admits 10 publishes a minute per client address (`DefaultWriteMax`/`DefaultWriteWindow`
 * in services/api/internal/registry/routes.go), and it refuses before reading the body, so the CLI
 * sees the refusal as a broken pipe rather than a 429. A first release of every plugin is 11 uploads.
 * So uploads are spaced to stay under the limit, and one that fails anyway is retried once after a
 * full window -- a real refusal (a bad archive, a version that exists) fails the same way twice.
 */
const PUBLISHES_PER_WINDOW = 9;
const WINDOW_MS = 61_000;
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

async function publish() {
  if (!REGISTRY) throw new Error("CADRE_REGISTRY_URL is not set");
  const entries = JSON.parse(readFileSync(join(OUT, "index.json"), "utf8"));
  // When each upload was *attempted*: a sliding window, so a run of lookups or skips can never
  // push a burst of attempts inside one minute the way a fixed window reset would.
  const attempts = [];
  const beforeAttempt = async () => {
    for (;;) {
      while (attempts.length && Date.now() - attempts[0] >= WINDOW_MS) attempts.shift();
      if (attempts.length < PUBLISHES_PER_WINDOW) break;
      const wait = WINDOW_MS - (Date.now() - attempts[0]);
      console.log(`pausing ${Math.ceil(wait / 1000)}s for the registry's publish rate limit`);
      await sleep(wait);
    }
    attempts.push(Date.now());
  };
  let uploaded = 0;
  for (const entry of entries) {
    if (await published(entry)) {
      console.log(`skip    ${entry.id} ${entry.version} (${entry.platform}): already in the registry`);
      continue;
    }
    // Versions are immutable in the registry, so a changed plugin must bump `version` in its
    // manifest to be published; an unchanged one is skipped above.
    const argv = ["plugin", "publish", join(OUT, entry.file), "--platform", entry.platform, "--registry", REGISTRY, "--github-oidc"];
    await beforeAttempt();
    try {
      run(CADRE, argv);
    } catch (first) {
      console.log(`retrying ${entry.id} ${entry.version} (${entry.platform}) after the rate-limit window`);
      await sleep(WINDOW_MS);
      // The first attempt may have been stored and only its answer lost; resubmitting would then
      // be refused as an existing version and abort the rest of the release.
      if (await published(entry)) {
        console.log(`ok      ${entry.id} ${entry.version} (${entry.platform}): the first attempt was stored`);
      } else {
        await beforeAttempt();
        try {
          run(CADRE, argv);
        } catch {
          throw first;
        }
      }
    }
    uploaded += 1;
  }
  console.log(`published ${uploaded} of ${entries.length} archive(s)`);
}

/**
 * Refuse a change to a plugin whose manifest `version` did not move since `base`.
 *
 * Without it such a change is built, packed, and then skipped at publish as "already in the
 * registry" -- the registry keeps serving the old bytes under a version that no longer describes
 * what is on `main`. Run from this repository's own checkout (`plugins/`), where `base` resolves.
 */
function checkVersions(base) {
  const git = (...args) => execFileSync("git", args, { cwd: PLUGINS, encoding: "utf8" });
  // One baseline for both questions -- what changed, and what the version was -- so a base branch
  // that moved after the PR was opened cannot make the two answers disagree.
  const baseline = git("merge-base", base, "HEAD").trim();
  const touched = new Set(
    git("diff", "--name-only", `${baseline}..HEAD`)
      .split("\n")
      .filter((path) => path.includes("/"))
      .map((path) => path.split("/")[0]),
  );
  const packages = sourcePackageDirs();
  // A shared source directory is part of every package built from it.
  const changed = new Set([...touched].filter((dir) => packages.includes(dir)));
  for (const dir of touched) {
    // Repository tooling (`scripts/`, `.github/`) is not built into any package.
    if (packages.includes(dir) || dir.startsWith(".") || dir === "scripts" || !existsSync(join(PLUGINS, dir))) continue;
    for (const pkg of packages) if (usesShared(pkg, dir)) changed.add(pkg);
  }
  const stale = [];
  for (const dir of changed) {
    const head = JSON.parse(readFileSync(join(PLUGINS, dir, "manifest.json"), "utf8")).version;
    let before;
    try {
      before = JSON.parse(git("show", `${baseline}:${dir}/manifest.json`)).version;
    } catch {
      continue; // a new plugin
    }
    if (compareVersions(head, before) <= 0) stale.push(`${dir} (${before} -> ${head})`);
  }
  if (stale.length) {
    console.error(`changed without a version increase: ${stale.join(", ")}\nRaise "version" in each manifest.json.`);
    process.exit(1);
  }
  console.log(`version check: ${changed.size} changed package(s), every one raised its version`);
}

/** Every source directory that is a package: it has a `manifest.json`. */
function sourcePackageDirs() {
  return readdirSync(PLUGINS).filter((dir) => existsSync(join(PLUGINS, dir, "manifest.json")));
}

/**
 * Whether package `pkg` is built from shared directory `shared`: its package.json depends on the
 * shared directory's own package (`frame-runtime` → `@cadre/plugin-frame-runtime`), or one of its
 * source files names the directory (`gear-zero-shared`, copied into each service that imports it).
 */
function usesShared(pkg, shared) {
  // Shared Rust native plugin crates (e.g. `forges-native/Cargo.toml` declaring `[[bin]] name = ...`,
  // or shared Rust libraries like `studio-common` referenced by `pkg/native/Cargo.toml`).
  const sharedCargo = join(PLUGINS, shared, "Cargo.toml");
  const pkgManifestPath = join(PLUGINS, pkg, "manifest.json");
  if (existsSync(sharedCargo) && existsSync(pkgManifestPath)) {
    const cargoText = readFileSync(sharedCargo, "utf8");
    const manifest = JSON.parse(readFileSync(pkgManifestPath, "utf8"));
    const nativeBin = (manifest.contributions ?? [])
      .find((c) => c.kind === "service" && c.runtime === "native" && typeof c.entry === "string")
      ?.entry?.replace(/^bin\//, "");
    if (nativeBin && cargoText.includes(`name = "${nativeBin}"`)) return true;
    const pkgNativeCargo = join(PLUGINS, pkg, "native", "Cargo.toml");
    if (existsSync(pkgNativeCargo) && readFileSync(pkgNativeCargo, "utf8").includes(`../../${shared}`)) {
      return true;
    }
  }
  const sharedPkg = join(PLUGINS, shared, "package.json");
  const name = existsSync(sharedPkg) ? JSON.parse(readFileSync(sharedPkg, "utf8")).name : undefined;
  const pkgJson = join(PLUGINS, pkg, "package.json");
  if (name && existsSync(pkgJson)) {
    const { dependencies = {}, devDependencies = {} } = JSON.parse(readFileSync(pkgJson, "utf8"));
    if (name in dependencies || name in devDependencies) return true;
  }
  // An import of the sibling directory, not the bare word: `scripts` is also every package.json's key.
  const importPath = `../${shared}/`;
  const mentions = (dir) =>
    readdirSync(dir, { withFileTypes: true }).some((entry) => {
      if (entry.name === "node_modules" || entry.name === "dist") return false;
      const path = join(dir, entry.name);
      if (entry.isDirectory()) return mentions(path);
      return /\.(m?[jt]sx?)$/.test(entry.name) && readFileSync(path, "utf8").includes(importPath);
    });
  return mentions(join(PLUGINS, pkg));
}

/** Semver precedence for `PluginVersion` (no build metadata): <0, 0 or >0. */
function compareVersions(a, b) {
  const split = (v) => {
    const [core, pre] = v.split(/-(.*)/s);
    return { core: core.split(".").map(Number), pre: pre === undefined ? [] : pre.split(".") };
  };
  const x = split(a);
  const y = split(b);
  for (let i = 0; i < 3; i += 1) if (x.core[i] !== y.core[i]) return x.core[i] - y.core[i];
  if (!x.pre.length || !y.pre.length) return y.pre.length - x.pre.length; // a release outranks its prereleases
  for (let i = 0; i < Math.max(x.pre.length, y.pre.length); i += 1) {
    if (x.pre[i] === undefined) return -1;
    if (y.pre[i] === undefined) return 1;
    if (x.pre[i] === y.pre[i]) continue;
    const [nx, ny] = [/^\d+$/.test(x.pre[i]), /^\d+$/.test(y.pre[i])];
    if (nx && ny) return Number(x.pre[i]) - Number(y.pre[i]);
    if (nx !== ny) return nx ? -1 : 1;
    return x.pre[i] < y.pre[i] ? -1 : 1;
  }
  return 0;
}

const verb = process.argv[2];
if (verb === "pack") pack();
else if (verb === "publish") await publish();
else if (verb === "check-versions") checkVersions(process.argv[3] ?? "origin/main");
else {
  console.error("usage: node plugins/scripts/release.mjs pack|publish|check-versions [base]");
  process.exit(2);
}
