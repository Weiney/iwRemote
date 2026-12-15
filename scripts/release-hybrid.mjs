#!/usr/bin/env node
// Local-first hybrid release: builds macOS arm64 + Web locally,
// uploads them to the GitHub Release, then dispatches GitHub Actions (`release.yml`)
// for Windows x64 + iOS IPA + Android APK + macOS x64 + Linux x64.

import { spawnSync } from "node:child_process";
import { createHash, createPrivateKey, sign } from "node:crypto";
import { copyFileSync, existsSync, mkdirSync, readdirSync, readFileSync, rmSync, statSync, writeFileSync } from "node:fs";
import { basename, dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { parseArgs } from "node:util";

export const REPO_ROOT = resolve(dirname(fileURLToPath(import.meta.url)), "..");
export const DIST_DIR = join(REPO_ROOT, "dist-release");
export const TARGET_RELEASE_DIST_DIR = join(REPO_ROOT, "target", "release", "dist");
export const TAG_PATTERN = /^v\d+\.\d+\.\d+(?:[-+][0-9A-Za-z.-]+)?$/;
export const VALID_CI_PROVIDERS = /** @type {const} */ (["github", "none"]);
const ED25519_PKCS8_SEED_PREFIX = Buffer.from("302e020100300506032b657004220420", "hex");

const HELP_TEXT = [
  "Usage: node scripts/release-hybrid.mjs --tag vX.Y.Z [options]",
  "  Default (hybrid): builds macOS arm64 + Web locally, pushes tag, and uses GitHub Actions for remaining targets.",
  "  --ci <provider> : cloud CI provider: github (default) | none.",
  "  --cloud-only    : skip local macOS/Web build & upload; ensure remote tag exists and dispatch cloud CI.",
  "  --no-ios        : pass build_ios=false when dispatching cloud CI.",
  "  --no-windows    : pass build_windows=false when dispatching cloud CI.",
  "  --no-android    : pass build_android=false when dispatching cloud CI.",
  "  --no-macos      : pass build_macos_arm64=false and build_macos_x64=false when dispatching cloud CI.",
  "  --no-linux      : pass build_linux=false when dispatching cloud CI.",
  "  --full          : accepted for backward compatibility (GitHub Actions builds all enabled targets by default).",
  "  --no-sync       : skip waiting for and downloading cloud release assets after triggering CI.",
  "  --sync-only     : skip build/push/CI trigger and pull/sync release assets for --tag into local dist dirs.",
  "  --notes-file    : markdown release notes file passed to gh release create.",
  "  --dry-run       : print planned commands/requests without executing them.",
  "  -h, --help      : show this help message and exit 0.",
].join("\n") + "\n";

/** @typedef {"github" | "none"} CiProvider */

/**
 * @typedef {{
 *   kind: "help";
 * } | {
 *   kind: "run";
 *   tag: string;
 *   version: string;
 *   notesFile: string | null;
 *   full: boolean;
 *   dryRun: boolean;
 *   ci: CiProvider;
 *   cloudOnly: boolean;
 *   noIos: boolean;
 *   noWindows: boolean;
 *   noAndroid: boolean;
 *   noMacos: boolean;
 *   noLinux: boolean;
 *   noSync: boolean;
 *   syncOnly: boolean;
 * }} ParsedCliOptions
 */

export class ReleaseError extends Error {
  /**
   * @param {string} step
   * @param {string} detail
   */
  constructor(step, detail) {
    super(`${step} failed: ${detail}`);
    this.name = "ReleaseError";
    this.step = step;
  }
}

/**
 * @param {string[]} argv
 * @param {{ fileExists?: (path: string) => boolean }} [deps]
 * @returns {ParsedCliOptions}
 */
export function parseCliOptions(argv, deps = {}) {
  const fileExists = deps.fileExists ?? existsSync;
  const { values } = parseArgs({
    args: argv,
    options: {
      tag: { type: "string" },
      "notes-file": { type: "string" },
      full: { type: "boolean", default: false },
      "dry-run": { type: "boolean", default: false },
      ci: { type: "string", default: "github" },
      "cloud-only": { type: "boolean", default: false },
      "no-ios": { type: "boolean", default: false },
      "no-windows": { type: "boolean", default: false },
      "no-android": { type: "boolean", default: false },
      "no-macos": { type: "boolean", default: false },
      "no-linux": { type: "boolean", default: false },
      "no-sync": { type: "boolean", default: false },
      "sync-only": { type: "boolean", default: false },
      help: { type: "boolean", short: "h", default: false },
    },
    allowPositionals: false,
  });

  if (values.help) return { kind: "help" };

  const noSync = Boolean(values["no-sync"]);
  const syncOnly = Boolean(values["sync-only"]);
  if (syncOnly && noSync) {
    throw new ReleaseError("parseArgs", "Cannot combine --sync-only and --no-sync");
  }

  const tag = values.tag?.trim() ?? "";
  if (!TAG_PATTERN.test(tag)) {
    throw new ReleaseError("parseArgs", `Invalid or missing --tag "${tag}" (expected e.g. v3.1.1)`);
  }

  const rawCi = (values.ci ?? "github").trim().toLowerCase();
  if (rawCi !== "github" && rawCi !== "none") {
    throw new ReleaseError("parseArgs", `Invalid --ci "${values.ci}" (expected github | none)`);
  }
  /** @type {CiProvider} */
  const ci = rawCi;

  const notesFile = values["notes-file"] ? resolve(values["notes-file"]) : null;
  if (notesFile && !fileExists(notesFile)) {
    throw new ReleaseError("parseArgs", `Notes file not found: ${notesFile}`);
  }

  return {
    kind: "run",
    tag,
    version: tag.slice(1),
    notesFile,
    full: Boolean(values.full),
    dryRun: Boolean(values["dry-run"]),
    ci,
    cloudOnly: Boolean(values["cloud-only"]),
    noIos: Boolean(values["no-ios"]),
    noWindows: Boolean(values["no-windows"]),
    noAndroid: Boolean(values["no-android"]),
    noMacos: Boolean(values["no-macos"]),
    noLinux: Boolean(values["no-linux"]),
    noSync,
    syncOnly,
  };
}

/**
 * @param {string} command
 * @param {string[]} args
 * @param {{ cwd?: string; dryRun?: boolean; capture?: boolean; log?: (msg: string) => void }} [options]
 * @returns {string}
 */
function runCommand(command, args, options = {}) {
  const cwd = options.cwd ?? REPO_ROOT;
  const log = options.log ?? console.log;
  if (options.dryRun) {
    log(`[dry-run] (${cwd}) ${command} ${args.join(" ")}`);
    return "";
  }
  const res = spawnSync(command, args, { cwd, encoding: "utf8", stdio: options.capture ? "pipe" : "inherit" });
  if (res.error) throw new ReleaseError(command, res.error.message);
  if (res.status !== 0) {
    const detail = options.capture ? `${res.stderr ?? ""}\n${res.stdout ?? ""}`.trim() : `exit status ${res.status}`;
    throw new ReleaseError(`${command} ${args[0] ?? ""}`.trim(), detail || "non-zero exit");
  }
  return res.stdout ?? "";
}

/**
 * @param {string} command
 * @param {string[]} args
 * @returns {boolean}
 */
function hasZeroExit(command, args) {
  return spawnSync(command, args, { cwd: REPO_ROOT, encoding: "utf8", stdio: "ignore" }).status === 0;
}

/**
 * @param {readonly string[]} assetPaths
 * @param {readonly string[]} [targetDirs]
 * @param {{
 *   dryRun?: boolean;
 *   log?: (msg: string) => void;
 *   mkdirImpl?: typeof mkdirSync;
 *   copyFileImpl?: typeof copyFileSync;
 * }} [deps]
 * @returns {string[]}
 */
export function mirrorAssetsToDirs(assetPaths, targetDirs = [TARGET_RELEASE_DIST_DIR], deps = {}) {
  const dryRun = Boolean(deps.dryRun);
  const log = deps.log ?? console.log;
  const mkdirImpl = deps.mkdirImpl ?? mkdirSync;
  const copyFileImpl = deps.copyFileImpl ?? copyFileSync;

  if (dryRun) {
    for (const dir of targetDirs) {
      log(`[dry-run] mirror ${assetPaths.length} asset(s) -> ${dir}`);
    }
    return [];
  }

  /** @type {string[]} */
  const copiedPaths = [];
  for (const dir of targetDirs) {
    mkdirImpl(dir, { recursive: true });
    const resolvedDir = resolve(dir);
    for (const src of assetPaths) {
      if (resolve(dirname(src)) === resolvedDir) continue;
      const dest = join(dir, basename(src));
      copyFileImpl(src, dest);
      copiedPaths.push(dest);
    }
  }
  return copiedPaths;
}

/**
 * @param {Extract<ParsedCliOptions, { kind: "run" }>} opts
 * @returns {string[]}
 */
export function buildLocalAssets(opts) {
  if (!opts.dryRun && (process.platform !== "darwin" || process.arch !== "arm64")) {
    throw new ReleaseError("hostCheck", `Expected Apple Silicon macOS (got ${process.platform}/${process.arch})`);
  }
  if (!opts.dryRun) {
    rmSync(DIST_DIR, { recursive: true, force: true });
    mkdirSync(DIST_DIR, { recursive: true });
  }

  runCommand("pnpm", ["--filter", "@iwr/web", "build"], { dryRun: opts.dryRun });
  runCommand("zip", ["-qr", join(DIST_DIR, "iwRemote-web.zip"), "."], {
    cwd: join(REPO_ROOT, "apps/web/dist"),
    dryRun: opts.dryRun,
  });
  runCommand("cargo", ["build", "--locked", "--release", "-p", "iwr-desktop"], { dryRun: opts.dryRun });
  runCommand(
    "node",
    ["scripts/package-macos.mjs", "--bin", "target/release/iwRemote", "--arch", "arm64", "--out-dir", DIST_DIR, "--version", opts.version],
    { dryRun: opts.dryRun },
  );

  const assets = [
    join(DIST_DIR, "iwRemote-macos-arm64"),
    join(DIST_DIR, "iwRemote-macos-arm64.app.zip"),
    join(DIST_DIR, "iwRemote-macos-arm64.dmg"),
    join(DIST_DIR, "iwRemote-web.zip"),
  ];
  mirrorAssetsToDirs(assets, [TARGET_RELEASE_DIST_DIR], { dryRun: opts.dryRun });
  return assets;
}

/**
 * @param {string} tag
 * @param {boolean} dryRun
 * @param {{ cloudOnly?: boolean }} [options]
 * @returns {{ tagExistedOnRemote: boolean }}
 */
export function ensureTagPushed(tag, dryRun, options = {}) {
  const cloudOnly = Boolean(options.cloudOnly);
  if (!cloudOnly) {
    runCommand("git", ["push", "origin", "main"], { dryRun });
  }
  if (dryRun) {
    if (cloudOnly) {
      console.log(`[dry-run] (${REPO_ROOT}) git ls-remote --tags origin refs/tags/${tag} (tag/push if missing)`);
      return { tagExistedOnRemote: true };
    }
    runCommand("git", ["tag", tag, "HEAD"], { dryRun: true });
    runCommand("git", ["push", "origin", `refs/tags/${tag}`], { dryRun: true });
    return { tagExistedOnRemote: false };
  }

  const remoteOut = runCommand("git", ["ls-remote", "--tags", "origin", `refs/tags/${tag}`], { capture: true });
  const tagExistedOnRemote = Boolean(remoteOut.trim());
  if (!tagExistedOnRemote) {
    if (!hasZeroExit("git", ["rev-parse", "-q", "--verify", `refs/tags/${tag}`])) {
      runCommand("git", ["tag", tag, "HEAD"]);
    }
    runCommand("git", ["push", "origin", `refs/tags/${tag}`]);
  }
  return { tagExistedOnRemote };
}

/**
 * @param {string[]} assets
 * @param {string} [outDir]
 * @returns {string}
 */
export function generateSha256Sums(assets, outDir = DIST_DIR) {
  const sorted = [...assets]
    .filter((asset) => {
      const name = basename(asset);
      return name !== "SHA256SUMS.txt" && name !== "SHA256SUMS.txt.sig";
    })
    .sort((a, b) => {
      const na = basename(a);
      const nb = basename(b);
      return na < nb ? -1 : na > nb ? 1 : 0;
    });
  const lines = sorted.map((assetPath) => {
    const hash = createHash("sha256").update(readFileSync(assetPath)).digest("hex");
    return `${hash}  ${basename(assetPath)}`;
  });
  const outPath = join(outDir, "SHA256SUMS.txt");
  writeFileSync(outPath, `${lines.join("\n")}\n`, "utf8");
  return outPath;
}

/**
 * @param {string} sumsPath
 * @param {Record<string, string | undefined>} [env]
 * @returns {string | null}
 */
export function signSha256SumsIfConfigured(sumsPath, env = process.env) {
  const rawSeed = (env?.IWR_RELEASE_SIGNING_KEY ?? "").trim();
  if (!rawSeed) {
    return null;
  }
  if (!/^[0-9a-fA-F]{64}$/.test(rawSeed)) {
    throw new ReleaseError(
      "signSha256Sums",
      "IWR_RELEASE_SIGNING_KEY must be a 64-character hex Ed25519 32-byte seed",
    );
  }
  const seedBytes = Buffer.from(rawSeed, "hex");
  const keyObject = createPrivateKey({
    key: Buffer.concat([ED25519_PKCS8_SEED_PREFIX, seedBytes]),
    format: "der",
    type: "pkcs8",
  });
  const sumsBytes = readFileSync(sumsPath);
  const sigHex = sign(null, sumsBytes, keyObject).toString("hex").toLowerCase();
  const sigPath = `${sumsPath}.sig`;
  writeFileSync(sigPath, sigHex, "utf8");
  return sigPath;
}

/**
 * @param {Extract<ParsedCliOptions, { kind: "run" }>} opts
 * @param {string[]} assets
 * @param {{
 *   hasRelease?: (tag: string) => boolean;
 *   runCmd?: typeof runCommand;
 *   writeChecksums?: (assets: string[]) => string;
 *   env?: Record<string, string | undefined>;
 * }} [deps]
 */
export function publishLocalAssets(opts, assets, deps = {}) {
  const hasRelease = deps.hasRelease ?? ((tag) => hasZeroExit("gh", ["release", "view", tag]));
  const runCmd = deps.runCmd ?? runCommand;
  const writeChecksums = deps.writeChecksums ?? ((list) => generateSha256Sums(list, list[0] ? dirname(list[0]) : DIST_DIR));
  const env = deps.env ?? process.env;

  /** @type {string[]} */
  let uploadAssets = assets;
  if (opts.ci === "none" && !opts.dryRun && assets.length > 0) {
    const sumsPath = writeChecksums(assets);
    const sigPath = signSha256SumsIfConfigured(sumsPath, env);
    uploadAssets = sigPath ? [...assets, sumsPath, sigPath] : [...assets, sumsPath];
  }

  if (!opts.dryRun && hasRelease(opts.tag)) {
    runCmd("gh", ["release", "upload", opts.tag, "--clobber", ...uploadAssets]);
    return;
  }
  const notesArgs = opts.notesFile ? ["--notes-file", opts.notesFile] : ["--generate-notes"];
  runCmd("gh", ["release", "create", opts.tag, "--verify-tag", "--title", opts.tag, ...notesArgs, ...uploadAssets], {
    dryRun: opts.dryRun,
  });
}

/**
 * @param {Extract<ParsedCliOptions, { kind: "run" }> & { tagExistedOnRemote?: boolean }} opts
 * @param {{
 *   log?: (msg: string) => void;
 *   runCmd?: typeof runCommand;
 * }} [deps]
 */
export async function triggerCloudRelease(opts, deps = {}) {
  const log = deps.log ?? console.log;
  const runCmd = deps.runCmd ?? runCommand;

  if (opts.ci === "none") {
    log(`Skipping cloud CI dispatch for ${opts.tag} (--ci none).`);
    return { provider: /** @type {const} */ ("none"), status: /** @type {const} */ ("skipped") };
  }

  const allTargetsEnabled = !opts.noIos && !opts.noWindows && !opts.noAndroid && !opts.noMacos && !opts.noLinux;
  if (opts.cloudOnly && opts.tagExistedOnRemote === false && allTargetsEnabled) {
    log(`GitHub Actions 'release.yml' was triggered automatically via pushing tag ${opts.tag}.`);
    return { provider: /** @type {const} */ ("github"), status: /** @type {const} */ ("triggered-by-tag-push") };
  }

  const args = [
    "workflow",
    "run",
    "release.yml",
    "--ref",
    "main",
    "-f",
    `tag_name=${opts.tag}`,
    "-f",
    `build_ios=${opts.noIos ? "false" : "true"}`,
    "-f",
    `build_windows=${opts.noWindows ? "false" : "true"}`,
    "-f",
    `build_android=${opts.noAndroid ? "false" : "true"}`,
    "-f",
    `build_macos_arm64=${!opts.cloudOnly ? "false" : opts.noMacos ? "false" : "true"}`,
    "-f",
    `build_macos_x64=${opts.noMacos ? "false" : "true"}`,
    "-f",
    `build_linux=${opts.noLinux ? "false" : "true"}`,
    "-f",
    "publish_release=true",
  ];
  runCmd("gh", args, { dryRun: opts.dryRun, log });
  return { provider: /** @type {const} */ ("github"), status: /** @type {const} */ ("workflow-dispatched"), args };
}

/**
 * @param {Pick<Extract<ParsedCliOptions, { kind: "run" }>, "ci" | "noIos" | "noWindows"> & {
 *   noAndroid?: boolean;
 *   noMacos?: boolean;
 *   noLinux?: boolean;
 *   cloudOnly?: boolean;
 *   full?: boolean;
 * }} opts
 * @returns {string[]}
 */
export function expectedCloudAssetNames(opts) {
  if (opts.ci === "none") return [];
  /** @type {string[]} */
  const names = [];
  if (!opts.noIos) {
    names.push("iwRemote-ios-unsigned.ipa");
  }
  if (!opts.noWindows) {
    names.push("iwRemote-windows-x64.exe", "iwRemote-windows-x64-portable.zip");
  }
  if (!opts.noAndroid) {
    names.push("iwRemote-android.apk");
  }
  if (!opts.noMacos) {
    names.push("iwRemote-macos-x64.dmg");
    if (opts.cloudOnly) {
      names.push("iwRemote-macos-arm64.dmg");
    }
  }
  if (!opts.noLinux) {
    names.push("iwRemote-linux-x64.deb");
  }
  if (names.length > 0) {
    names.push("iwRemote-web.zip", "SHA256SUMS.txt");
  }
  return names;
}

/**
 * @param {unknown} err
 * @returns {boolean}
 */
function isReleaseNotFoundError(err) {
  if (!(err instanceof Error)) return false;
  const msg = err.message.toLowerCase();
  return msg.includes("release not found") || msg.includes("not found") || msg.includes("404");
}

/**
 * @param {string} raw
 * @returns {Set<string>}
 */
function parseReleaseAssetNames(raw) {
  /** @type {unknown} */
  let parsed;
  try {
    parsed = JSON.parse(raw || "{}");
  } catch (err) {
    const detail = err instanceof Error ? err.message : String(err);
    throw new ReleaseError("syncReleaseAssets", `Invalid JSON from gh release view: ${detail}`);
  }
  const assets =
    parsed && typeof parsed === "object" && "assets" in parsed && Array.isArray(parsed.assets)
      ? parsed.assets
      : [];
  /** @type {Set<string>} */
  const names = new Set();
  for (const item of assets) {
    if (item && typeof item === "object" && "name" in item && typeof item.name === "string" && item.name) {
      names.add(item.name);
    }
  }
  return names;
}

/**
 * @param {string} distDir
 * @param {{ readdirImpl?: typeof readdirSync; statImpl?: typeof statSync; hasCustomReaddir?: boolean }} [deps]
 * @returns {string[]}
 */
function listRegularDistFiles(distDir, deps = {}) {
  const readdirImpl = deps.readdirImpl ?? readdirSync;
  const statImpl = deps.statImpl ?? statSync;
  if (!deps.hasCustomReaddir && !existsSync(distDir)) {
    return [];
  }
  const entries = readdirImpl(distDir);
  /** @type {string[]} */
  const files = [];
  for (const entry of entries) {
    const name = typeof entry === "string" ? entry : String(entry);
    if (!name || name === ".DS_Store") continue;
    const fullPath = join(distDir, name);
    if (deps.hasCustomReaddir && !deps.statImpl) {
      if (!existsSync(fullPath) || statImpl(fullPath).isFile()) {
        files.push(fullPath);
      }
      continue;
    }
    if (statImpl(fullPath).isFile()) {
      files.push(fullPath);
    }
  }
  return files.sort();
}

/**
 * @param {Pick<Extract<ParsedCliOptions, { kind: "run" }>, "tag" | "ci" | "noIos" | "noWindows" | "dryRun" | "noSync" | "syncOnly"> & {
 *   noAndroid?: boolean;
 *   noMacos?: boolean;
 *   noLinux?: boolean;
 *   cloudOnly?: boolean;
 *   full?: boolean;
 * }} opts
 * @param {{
 *   distDir?: string;
 *   targetDistDirs?: readonly string[];
 *   runCmd?: typeof runCommand;
 *   sleep?: (ms: number) => Promise<void>;
 *   pollIntervalMs?: number;
 *   timeoutMs?: number;
 *   log?: (msg: string) => void;
 *   readdirImpl?: typeof readdirSync;
 *   statImpl?: typeof statSync;
 *   mkdirImpl?: typeof mkdirSync;
 *   copyFileImpl?: typeof copyFileSync;
 *   now?: () => number;
 * }} [deps]
 * @returns {Promise<{ status: "skipped-no-sync" | "dry-run" | "synced"; syncedFiles: string[] }>}
 */
export async function syncReleaseAssetsToLocalDist(opts, deps = {}) {
  const distDir = deps.distDir ?? DIST_DIR;
  const targetDistDirs = deps.targetDistDirs ?? [TARGET_RELEASE_DIST_DIR];
  const runCmd = deps.runCmd ?? runCommand;
  const sleep = deps.sleep ?? ((ms) => new Promise((r) => setTimeout(r, ms)));
  const pollIntervalMs = deps.pollIntervalMs ?? 15_000;
  const timeoutMs = deps.timeoutMs ?? 25 * 60_000;
  const log = deps.log ?? console.log;
  const readdirImpl = deps.readdirImpl ?? readdirSync;
  const mkdirImpl = deps.mkdirImpl ?? mkdirSync;
  const now = deps.now ?? Date.now;

  if (opts.noSync) {
    log(`Skipped local dist sync for ${opts.tag} (--no-sync).`);
    return { status: "skipped-no-sync", syncedFiles: [] };
  }

  if (opts.dryRun) {
    log(`[dry-run] (${REPO_ROOT}) gh release download ${opts.tag} --clobber -D ${distDir}`);
    for (const dir of targetDistDirs) {
      log(`[dry-run] mirror ${distDir}/* -> ${dir}`);
    }
    return { status: "dry-run", syncedFiles: [] };
  }

  const requiredAssets = expectedCloudAssetNames(opts);

  if (requiredAssets.length > 0) {
    const startedAt = now();
    let simulatedElapsedMs = 0;

    while (true) {
      /** @type {Set<string>} */
      let presentNames;
      try {
        const raw = runCmd("gh", ["release", "view", opts.tag, "--json", "assets"], { capture: true });
        presentNames = parseReleaseAssetNames(raw);
      } catch (err) {
        if (isReleaseNotFoundError(err)) {
          presentNames = new Set();
        } else {
          throw err;
        }
      }

      const missing = requiredAssets.filter((name) => !presentNames.has(name));
      if (missing.length === 0) {
        break;
      }

      const elapsedMs = Math.max(now() - startedAt, simulatedElapsedMs);
      if (elapsedMs >= timeoutMs) {
        throw new ReleaseError(
          "syncReleaseAssets",
          `Timed out waiting for release assets on ${opts.tag}: missing ${missing.join(", ")}`,
        );
      }

      const waitMs = Math.min(pollIntervalMs, Math.max(0, timeoutMs - elapsedMs));
      log(`Waiting for GitHub Release ${opts.tag} assets (missing: ${missing.join(", ")})...`);
      await sleep(waitMs);
      simulatedElapsedMs += waitMs;
    }
  }

  if (requiredAssets.length > 0 || opts.syncOnly) {
    mkdirImpl(distDir, { recursive: true });
    runCmd("gh", ["release", "download", opts.tag, "--clobber", "-D", distDir], { log });
  }

  const syncedFiles = listRegularDistFiles(distDir, {
    readdirImpl,
    statImpl: deps.statImpl,
    hasCustomReaddir: Boolean(deps.readdirImpl),
  });
  mirrorAssetsToDirs(syncedFiles, targetDistDirs, {
    log,
    mkdirImpl,
    copyFileImpl: deps.copyFileImpl,
  });
  log(
    `Synced ${syncedFiles.length} release asset(s) for ${opts.tag} to ${[distDir, ...targetDistDirs].join(", ")}`,
  );
  return { status: "synced", syncedFiles };
}

async function main() {
  const parsed = parseCliOptions(process.argv.slice(2));
  if (parsed.kind === "help") {
    process.stdout.write(HELP_TEXT);
    return;
  }

  if (parsed.syncOnly) {
    await syncReleaseAssetsToLocalDist(parsed);
    console.log(`Release asset sync completed for ${parsed.tag} (dryRun=${parsed.dryRun}).`);
    return;
  }

  let cloudRes;
  if (!parsed.cloudOnly) {
    const assets = buildLocalAssets(parsed);
    const { tagExistedOnRemote } = ensureTagPushed(parsed.tag, parsed.dryRun, { cloudOnly: false });
    publishLocalAssets(parsed, assets);
    if (parsed.ci === "none") {
      const localFiles = parsed.dryRun ? assets : listRegularDistFiles(DIST_DIR);
      mirrorAssetsToDirs(localFiles, [TARGET_RELEASE_DIST_DIR], { dryRun: parsed.dryRun });
    }
    cloudRes = await triggerCloudRelease({ ...parsed, tagExistedOnRemote });
  } else {
    const { tagExistedOnRemote } = ensureTagPushed(parsed.tag, parsed.dryRun, { cloudOnly: true });
    cloudRes = await triggerCloudRelease({ ...parsed, tagExistedOnRemote });
  }

  if (cloudRes.provider === "github") {
    await syncReleaseAssetsToLocalDist(parsed);
  }

  console.log(`Hybrid release completed for ${parsed.tag} (ci=${parsed.ci}, cloudOnly=${parsed.cloudOnly}, full=${parsed.full}).`);
}

const entryPath = process.argv[1] ? resolve(process.argv[1]) : "";
if (entryPath === fileURLToPath(import.meta.url)) {
  main().catch((err) => { // no-excuse-ok: catch
    console.error(`Error: ${err instanceof Error ? err.message : String(err)}`);
    process.exit(1);
  });
}
