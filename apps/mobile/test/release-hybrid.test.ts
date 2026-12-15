import { createHash, createPrivateKey, createPublicKey, verify } from "node:crypto";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { describe, expect, it, vi } from "vitest";
import {
  DIST_DIR,
  REPO_ROOT,
  ReleaseError,
  TARGET_RELEASE_DIST_DIR,
  VALID_CI_PROVIDERS,
  expectedCloudAssetNames,
  generateSha256Sums,
  mirrorAssetsToDirs,
  parseCliOptions,
  publishLocalAssets,
  signSha256SumsIfConfigured,
  syncReleaseAssetsToLocalDist,
  triggerCloudRelease,
} from "../../../scripts/release-hybrid.mjs";

describe("release-hybrid CLI parsing", () => {
  it("defaults --ci to github and disables cloudOnly/no* flags/noSync/syncOnly", () => {
    expect(VALID_CI_PROVIDERS).toEqual(["github", "none"]);
    const parsed = parseCliOptions(["--tag", "v3.1.1"]);
    expect(parsed).toEqual({
      kind: "run",
      tag: "v3.1.1",
      version: "3.1.1",
      notesFile: null,
      full: false,
      dryRun: false,
      ci: "github",
      cloudOnly: false,
      noIos: false,
      noWindows: false,
      noAndroid: false,
      noMacos: false,
      noLinux: false,
      noSync: false,
      syncOnly: false,
    });
  });

  it("parses --sync-only and --no-sync individually and rejects combining them", () => {
    const syncOnlyParsed = parseCliOptions(["--tag", "v3.1.1", "--sync-only"]);
    expect(syncOnlyParsed.kind).toBe("run");
    if (syncOnlyParsed.kind === "run") {
      expect(syncOnlyParsed.syncOnly).toBe(true);
      expect(syncOnlyParsed.noSync).toBe(false);
    }

    const noSyncParsed = parseCliOptions(["--tag", "v3.1.1", "--no-sync"]);
    expect(noSyncParsed.kind).toBe("run");
    if (noSyncParsed.kind === "run") {
      expect(noSyncParsed.noSync).toBe(true);
      expect(noSyncParsed.syncOnly).toBe(false);
    }

    expect(() => parseCliOptions(["--tag", "v3.1.1", "--sync-only", "--no-sync"])).toThrow(ReleaseError);
  });

  it("parses --ci, --cloud-only, --no-ios, --no-windows, --no-android, --no-macos, --no-linux, --full, --dry-run, and --notes-file", () => {
    const parsed = parseCliOptions(
      [
        "--tag",
        "v3.1.1-rc.1",
        "--ci",
        "github",
        "--cloud-only",
        "--no-ios",
        "--no-windows",
        "--no-android",
        "--no-macos",
        "--no-linux",
        "--full",
        "--dry-run",
        "--notes-file",
        "README.md",
      ],
      { fileExists: () => true },
    );
    expect(parsed.kind).toBe("run");
    if (parsed.kind !== "run") return;
    expect(parsed.tag).toBe("v3.1.1-rc.1");
    expect(parsed.version).toBe("3.1.1-rc.1");
    expect(parsed.ci).toBe("github");
    expect(parsed.cloudOnly).toBe(true);
    expect(parsed.noIos).toBe(true);
    expect(parsed.noWindows).toBe(true);
    expect(parsed.noAndroid).toBe(true);
    expect(parsed.noMacos).toBe(true);
    expect(parsed.noLinux).toBe(true);
    expect(parsed.full).toBe(true);
    expect(parsed.dryRun).toBe(true);
    expect(parsed.notesFile).toMatch(/README\.md$/);
  });

  it("returns help kind on -h / --help", () => {
    expect(parseCliOptions(["-h"])).toEqual({ kind: "help" });
    expect(parseCliOptions(["--help"])).toEqual({ kind: "help" });
  });

  it("rejects invalid --tag, invalid --ci, and missing --notes-file", () => {
    expect(() => parseCliOptions([])).toThrow(ReleaseError);
    expect(() => parseCliOptions(["--tag", "3.1.1"])).toThrow(ReleaseError);
    expect(() => parseCliOptions(["--tag", "v3.1.1", "--ci", "legacy"])).toThrow(ReleaseError);
    expect(() => parseCliOptions(["--tag", "v3.1.1", "--ci", "travis"])).toThrow(ReleaseError);
    expect(() =>
      parseCliOptions(["--tag", "v3.1.1", "--notes-file", "/nonexistent/notes.md"], {
        fileExists: () => false,
      }),
    ).toThrow(ReleaseError);
  });
});

describe("release-hybrid cloud dispatch and GitHub Actions workflows", () => {
  it("dispatches GitHub Actions release.yml in hybrid mode with build_macos_arm64=false and all enabled cloud targets", async () => {
    const ghCmds: Array<{ cmd: string; args: string[] }> = [];
    const parsedGh = parseCliOptions(["--tag", "v3.1.1", "--no-ios", "--no-android", "--no-linux"]);
    if (parsedGh.kind !== "run") throw new Error("unexpected");

    const res = await triggerCloudRelease(parsedGh, {
      runCmd: ((cmd: string, args: string[]) => {
        ghCmds.push({ cmd, args });
        return "";
      }) as never,
    });
    expect(res.provider).toBe("github");
    expect(res.status).toBe("workflow-dispatched");
    expect(ghCmds).toHaveLength(1);
    expect(ghCmds[0]!.cmd).toBe("gh");
    expect(ghCmds[0]!.args).toContain("release.yml");
    expect(ghCmds[0]!.args).toContain("tag_name=v3.1.1");
    expect(ghCmds[0]!.args).toContain("build_ios=false");
    expect(ghCmds[0]!.args).toContain("build_windows=true");
    expect(ghCmds[0]!.args).toContain("build_android=false");
    expect(ghCmds[0]!.args).toContain("build_macos_arm64=false");
    expect(ghCmds[0]!.args).toContain("build_macos_x64=true");
    expect(ghCmds[0]!.args).toContain("build_linux=false");
    expect(ghCmds[0]!.args).toContain("publish_release=true");
  });

  it("sets build_macos_arm64=true in --cloud-only when tag already exists and respects --no-macos", async () => {
    const ghCmds: Array<{ cmd: string; args: string[] }> = [];
    const parsedCloud = parseCliOptions(["--tag", "v3.1.1", "--cloud-only"]);
    if (parsedCloud.kind !== "run") throw new Error("unexpected");

    const res = await triggerCloudRelease(
      { ...parsedCloud, tagExistedOnRemote: true },
      {
        runCmd: ((cmd: string, args: string[]) => {
          ghCmds.push({ cmd, args });
          return "";
        }) as never,
      },
    );
    expect(res).toMatchObject({ provider: "github", status: "workflow-dispatched" });
    expect(ghCmds[0]!.args).toContain("build_macos_arm64=true");
    expect(ghCmds[0]!.args).toContain("build_macos_x64=true");
    expect(ghCmds[0]!.args).toContain("build_linux=true");

    const parsedNoMacos = parseCliOptions(["--tag", "v3.1.1", "--cloud-only", "--no-macos"]);
    if (parsedNoMacos.kind !== "run") throw new Error("unexpected");
    await triggerCloudRelease(
      { ...parsedNoMacos, tagExistedOnRemote: false },
      {
        runCmd: ((cmd: string, args: string[]) => {
          ghCmds.push({ cmd, args });
          return "";
        }) as never,
      },
    );
    expect(ghCmds).toHaveLength(2);
    expect(ghCmds[1]!.args).toContain("build_macos_arm64=false");
    expect(ghCmds[1]!.args).toContain("build_macos_x64=false");
  });

  it("skips redundant workflow dispatch only for brand-new tag push in full --cloud-only mode, and skips when --ci none", async () => {
    const runCmd = vi.fn(() => "");
    const logs: string[] = [];
    const parsedCloudNewTag = parseCliOptions(["--tag", "v3.1.1", "--cloud-only"]);
    if (parsedCloudNewTag.kind !== "run") throw new Error("unexpected");

    const tagPushRes = await triggerCloudRelease(
      { ...parsedCloudNewTag, tagExistedOnRemote: false },
      { runCmd: runCmd as never, log: (m) => logs.push(m) },
    );
    expect(tagPushRes).toEqual({ provider: "github", status: "triggered-by-tag-push" });
    expect(runCmd).not.toHaveBeenCalled();
    expect(logs.join("\n")).toContain("release.yml");

    const noneLogs: string[] = [];
    const parsedNone = parseCliOptions(["--tag", "v3.1.1", "--ci", "none"]);
    if (parsedNone.kind !== "run") throw new Error("unexpected");
    const noneRes = await triggerCloudRelease(parsedNone, { log: (m) => noneLogs.push(m) });
    expect(noneRes).toEqual({ provider: "none", status: "skipped" });
    expect(noneLogs.join("\n")).toContain("--ci none");
  });

  it("verifies GitHub Actions release/CI workflows and supported CI providers", () => {
    expect(VALID_CI_PROVIDERS).toEqual(["github", "none"]);

    const releaseYml = readFileSync(resolve(REPO_ROOT, ".github/workflows/release.yml"), "utf8");
    expect(releaseYml).toContain('tags:\n      - "v[0-9]+.[0-9]+.[0-9]*"');
    expect(releaseYml).toContain("force_rebuild:");
    expect(releaseYml).toContain("build-macos:");
    expect(releaseYml).toContain("build-ios:");
    expect(releaseYml).toContain("build-windows:");
    expect(releaseYml).toContain("build-android:");
    expect(releaseYml).toContain("build-linux:");
    expect(releaseYml).not.toContain("build-apple:");
    expect(releaseYml).toContain("SHA256SUMS.txt");
    expect(releaseYml).toContain("signSha256SumsIfConfigured");

    const ciYml = readFileSync(resolve(REPO_ROOT, ".github/workflows/ci.yml"), "utf8");
    expect(ciYml).toContain("permissions:\n  contents: read");
    expect(ciYml).toContain("name: Frontend, Rust & Linux E2E");
    expect(ciYml).toContain("name: Windows Check");
    expect(ciYml).toContain("name: macOS Check");
    expect(ciYml).not.toContain("(opt-in)");

    const hybridScript = readFileSync(resolve(REPO_ROOT, "scripts/release-hybrid.mjs"), "utf8");
    expect(hybridScript).toContain("release.yml");
    expect(hybridScript).toContain('["github", "none"]');
  });

  it("generates and uploads SHA256SUMS.txt when --ci none is used (and skips in --dry-run or cloud CI)", () => {
    const dir = mkdtempSync(join(tmpdir(), "iwr-release-test-"));
    try {
      const assetA = join(dir, "iwRemote-web.zip");
      const assetB = join(dir, "iwRemote-macos-arm64.dmg");
      writeFileSync(assetA, "web-zip-content", "utf8");
      writeFileSync(assetB, "dmg-content", "utf8");

      const sumsPath = generateSha256Sums([assetA, assetB], dir);
      const sumsText = readFileSync(sumsPath, "utf8");
      const expectedHashA = createHash("sha256").update("web-zip-content").digest("hex");
      const expectedHashB = createHash("sha256").update("dmg-content").digest("hex");
      expect(sumsText).toBe(
        `${expectedHashB}  iwRemote-macos-arm64.dmg\n${expectedHashA}  iwRemote-web.zip\n`,
      );

      // --ci none + !dryRun -> includes SHA256SUMS.txt in gh release create
      const cmds: Array<{ cmd: string; args: string[] }> = [];
      const parsedNone = parseCliOptions(["--tag", "v3.1.1", "--ci", "none"]);
      if (parsedNone.kind !== "run") throw new Error("unexpected");
      publishLocalAssets(parsedNone, [assetA, assetB], {
        hasRelease: () => false,
        env: {},
        runCmd: ((cmd: string, args: string[]) => {
          cmds.push({ cmd, args });
          return "";
        }) as never,
      });
      expect(cmds).toHaveLength(1);
      expect(cmds[0]!.args).toContain(join(dir, "SHA256SUMS.txt"));
      expect(cmds[0]!.args).not.toContain(join(dir, "SHA256SUMS.txt.sig"));

      // --ci none + dryRun -> skips writing SHA256SUMS.txt
      const dryWrite = vi.fn(() => join(dir, "SHA256SUMS.txt"));
      const parsedDry = parseCliOptions(["--tag", "v3.1.1", "--ci", "none", "--dry-run"]);
      if (parsedDry.kind !== "run") throw new Error("unexpected");
      publishLocalAssets(parsedDry, [assetA, assetB], {
        hasRelease: () => false,
        writeChecksums: dryWrite,
        runCmd: (() => "") as never,
      });
      expect(dryWrite).not.toHaveBeenCalled();

      // --ci github -> leaves final SHA256SUMS.txt generation to GitHub Actions release workflow
      const ciWrite = vi.fn(() => join(dir, "SHA256SUMS.txt"));
      const parsedGh = parseCliOptions(["--tag", "v3.1.1", "--ci", "github"]);
      if (parsedGh.kind !== "run") throw new Error("unexpected");
      publishLocalAssets(parsedGh, [assetA, assetB], {
        hasRelease: () => false,
        writeChecksums: ciWrite,
        runCmd: (() => "") as never,
      });
      expect(ciWrite).not.toHaveBeenCalled();
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });
});

describe("release-hybrid local dist sync and mirroring", () => {
  it("resolves DIST_DIR and TARGET_RELEASE_DIST_DIR under REPO_ROOT", () => {
    expect(DIST_DIR).toBe(join(REPO_ROOT, "dist-release"));
    expect(TARGET_RELEASE_DIST_DIR).toBe(join(REPO_ROOT, "target", "release", "dist"));
  });

  it.each([
    {
      label: "ci none returns empty",
      opts: { ci: "none" as const, noIos: false, noWindows: false, noAndroid: false, noMacos: false, noLinux: false, cloudOnly: true },
      expected: [],
    },
    {
      label: "default hybrid github expects iOS, Windows, Android, macOS x64, Linux, Web, and SHA256SUMS.txt",
      opts: { ci: "github" as const, noIos: false, noWindows: false, noAndroid: false, noMacos: false, noLinux: false, cloudOnly: false },
      expected: [
        "iwRemote-ios-unsigned.ipa",
        "iwRemote-windows-x64.exe",
        "iwRemote-windows-x64-portable.zip",
        "iwRemote-android.apk",
        "iwRemote-macos-x64.dmg",
        "iwRemote-linux-x64.deb",
        "iwRemote-web.zip",
        "SHA256SUMS.txt",
      ],
    },
    {
      label: "cloudOnly github also expects macOS arm64 DMG",
      opts: { ci: "github" as const, noIos: false, noWindows: false, noAndroid: false, noMacos: false, noLinux: false, cloudOnly: true },
      expected: [
        "iwRemote-ios-unsigned.ipa",
        "iwRemote-windows-x64.exe",
        "iwRemote-windows-x64-portable.zip",
        "iwRemote-android.apk",
        "iwRemote-macos-x64.dmg",
        "iwRemote-macos-arm64.dmg",
        "iwRemote-linux-x64.deb",
        "iwRemote-web.zip",
        "SHA256SUMS.txt",
      ],
    },
    {
      label: "--no-ios --no-macos --no-linux omits those targets",
      opts: { ci: "github" as const, noIos: true, noWindows: false, noAndroid: false, noMacos: true, noLinux: true, cloudOnly: true },
      expected: [
        "iwRemote-windows-x64.exe",
        "iwRemote-windows-x64-portable.zip",
        "iwRemote-android.apk",
        "iwRemote-web.zip",
        "SHA256SUMS.txt",
      ],
    },
    {
      label: "--no-windows --no-android keeps iOS, macOS, Linux, Web, and SHA256SUMS.txt",
      opts: { ci: "github" as const, noIos: false, noWindows: true, noAndroid: true, noMacos: false, noLinux: false, cloudOnly: false },
      expected: [
        "iwRemote-ios-unsigned.ipa",
        "iwRemote-macos-x64.dmg",
        "iwRemote-linux-x64.deb",
        "iwRemote-web.zip",
        "SHA256SUMS.txt",
      ],
    },
    {
      label: "all cloud targets disabled returns empty",
      opts: { ci: "github" as const, noIos: true, noWindows: true, noAndroid: true, noMacos: true, noLinux: true, cloudOnly: true },
      expected: [],
    },
  ])("expectedCloudAssetNames: $label", ({ opts, expected }) => {
    expect(expectedCloudAssetNames(opts)).toEqual(expected);
  });

  it("mirrorAssetsToDirs copies files byte-for-byte, skips same-dir sources, and no-ops in dryRun", () => {
    const root = mkdtempSync(join(tmpdir(), "iwr-mirror-test-"));
    try {
      const srcDir = join(root, "dist-release");
      const targetDir = join(root, "target", "release", "dist");
      mkdirSync(srcDir, { recursive: true });
      const ipaPath = join(srcDir, "iwRemote-ios-unsigned.ipa");
      const sumsPath = join(srcDir, "SHA256SUMS.txt");
      const ipaBytes = Buffer.from([0x50, 0x4b, 0x03, 0x04, 0x00, 0xff]);
      writeFileSync(ipaPath, ipaBytes);
      writeFileSync(sumsPath, "abc123  iwRemote-ios-unsigned.ipa\n", "utf8");

      const dryLogs: string[] = [];
      const dryCopied = mirrorAssetsToDirs([ipaPath, sumsPath], [targetDir], {
        dryRun: true,
        log: (m) => dryLogs.push(m),
      });
      expect(dryCopied).toEqual([]);
      expect(existsSync(targetDir)).toBe(false);
      expect(dryLogs.join("\n")).toContain("[dry-run] mirror 2 asset(s)");

      const copied = mirrorAssetsToDirs([ipaPath, sumsPath], [srcDir, targetDir]);
      expect(copied).toEqual([
        join(targetDir, "iwRemote-ios-unsigned.ipa"),
        join(targetDir, "SHA256SUMS.txt"),
      ]);
      expect(readFileSync(join(targetDir, "iwRemote-ios-unsigned.ipa"))).toEqual(ipaBytes);
      expect(readFileSync(join(targetDir, "SHA256SUMS.txt"), "utf8")).toBe(
        "abc123  iwRemote-ios-unsigned.ipa\n",
      );
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });

  it("immediately downloads and mirrors release assets byte-for-byte without sleeping when all expected assets exist", async () => {
    const root = mkdtempSync(join(tmpdir(), "iwr-sync-immediate-"));
    try {
      const distDir = join(root, "dist-release");
      const targetDistDir = join(root, "target", "release", "dist");
      const sleep = vi.fn(async () => {});
      const payloads: Record<string, Buffer> = {
        "iwRemote-ios-unsigned.ipa": Buffer.from("ipa-binary-payload-\x00\x01\x02"),
        "iwRemote-windows-x64.exe": Buffer.from("MZ-win-exe-payload"),
        "iwRemote-windows-x64-portable.zip": Buffer.from("PK-win-portable-zip"),
        "iwRemote-android.apk": Buffer.from("PK-android-apk-payload"),
        "iwRemote-macos-x64.dmg": Buffer.from("dmg-x64-payload"),
        "iwRemote-macos-arm64.dmg": Buffer.from("dmg-arm64-payload"),
        "iwRemote-linux-x64.deb": Buffer.from("deb-linux-payload"),
        "iwRemote-web.zip": Buffer.from("PK-web-zip"),
        "SHA256SUMS.txt": Buffer.from("deadbeef  iwRemote-ios-unsigned.ipa\n"),
      };
      const ghCalls: string[][] = [];

      const runCmd = ((_cmd: string, args: string[]) => {
        ghCalls.push(args);
        if (args[0] === "release" && args[1] === "view") {
          return JSON.stringify({
            assets: Object.keys(payloads).map((name) => ({ name })),
          });
        }
        if (args[0] === "release" && args[1] === "download") {
          const dirIdx = args.indexOf("-D");
          const outDir = args[dirIdx + 1];
          if (!outDir) throw new Error("Missing -D directory argument");
          for (const [name, content] of Object.entries(payloads)) {
            writeFileSync(join(outDir, name), content);
          }
          writeFileSync(join(outDir, ".DS_Store"), "junk");
          mkdirSync(join(outDir, "nested-dir"), { recursive: true });
          return "";
        }
        throw new Error(`Unexpected command args: ${args.join(" ")}`);
      }) as never;

      const parsed = parseCliOptions(["--tag", "v3.1.1", "--cloud-only"]);
      if (parsed.kind !== "run") throw new Error("unexpected");

      const res = await syncReleaseAssetsToLocalDist(parsed, {
        distDir,
        targetDistDirs: [targetDistDir],
        runCmd,
        sleep,
        log: () => {},
      });

      expect(sleep).not.toHaveBeenCalled();
      expect(ghCalls).toEqual([
        ["release", "view", "v3.1.1", "--json", "assets"],
        ["release", "download", "v3.1.1", "--clobber", "-D", distDir],
      ]);
      expect(res.status).toBe("synced");
      expect(res.syncedFiles).toHaveLength(Object.keys(payloads).length);
      for (const [name, expectedBytes] of Object.entries(payloads)) {
        expect(readFileSync(join(distDir, name))).toEqual(expectedBytes);
        expect(readFileSync(join(targetDistDir, name))).toEqual(expectedBytes);
      }
      expect(existsSync(join(targetDistDir, ".DS_Store"))).toBe(false);
      expect(existsSync(join(targetDistDir, "nested-dir"))).toBe(false);
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });

  it("polls past 404 and missing expected assets in --sync-only until all filtered assets appear", async () => {
    const root = mkdtempSync(join(tmpdir(), "iwr-sync-poll-"));
    try {
      const distDir = join(root, "dist-release");
      const targetDistDir = join(root, "target", "release", "dist");
      const sleepCalls: number[] = [];
      const ipaBytes = Buffer.from("freshly-built-ipa-bytes");
      const webBytes = Buffer.from("freshly-built-web-bytes");
      const sumsBytes = Buffer.from("abc  iwRemote-ios-unsigned.ipa\n");
      let viewAttempt = 0;

      const runCmd = ((_cmd: string, args: string[]) => {
        if (args[0] === "release" && args[1] === "view") {
          viewAttempt += 1;
          if (viewAttempt === 1) {
            throw new ReleaseError("gh release", "release not found");
          }
          if (viewAttempt === 2) {
            return JSON.stringify({ assets: [{ name: "iwRemote-web.zip" }] });
          }
          return JSON.stringify({
            assets: [
              { name: "iwRemote-ios-unsigned.ipa" },
              { name: "iwRemote-web.zip" },
              { name: "SHA256SUMS.txt" },
            ],
          });
        }
        if (args[0] === "release" && args[1] === "download") {
          writeFileSync(join(distDir, "iwRemote-ios-unsigned.ipa"), ipaBytes);
          writeFileSync(join(distDir, "iwRemote-web.zip"), webBytes);
          writeFileSync(join(distDir, "SHA256SUMS.txt"), sumsBytes);
          return "";
        }
        throw new Error(`Unexpected command args: ${args.join(" ")}`);
      }) as never;

      const parsed = parseCliOptions([
        "--tag",
        "v3.1.1",
        "--sync-only",
        "--no-windows",
        "--no-android",
        "--no-macos",
        "--no-linux",
      ]);
      if (parsed.kind !== "run") throw new Error("unexpected");

      const res = await syncReleaseAssetsToLocalDist(parsed, {
        distDir,
        targetDistDirs: [targetDistDir],
        runCmd,
        sleep: async (ms) => {
          sleepCalls.push(ms);
        },
        pollIntervalMs: 10,
        timeoutMs: 100,
        log: () => {},
      });

      expect(viewAttempt).toBe(3);
      expect(sleepCalls).toEqual([10, 10]);
      expect(res.status).toBe("synced");
      expect(readFileSync(join(targetDistDir, "iwRemote-ios-unsigned.ipa"))).toEqual(ipaBytes);
      expect(readFileSync(join(targetDistDir, "iwRemote-web.zip"))).toEqual(webBytes);
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });

  it("throws ReleaseError timeout when required assets never appear within timeoutMs", async () => {
    const root = mkdtempSync(join(tmpdir(), "iwr-sync-timeout-"));
    try {
      const distDir = join(root, "dist-release");
      const targetDistDir = join(root, "target", "release", "dist");
      let downloadCalled = false;

      const runCmd = ((_cmd: string, args: string[]) => {
        if (args[0] === "release" && args[1] === "view") {
          return JSON.stringify({ assets: [{ name: "iwRemote-windows-x64.exe" }] });
        }
        if (args[0] === "release" && args[1] === "download") {
          downloadCalled = true;
          return "";
        }
        throw new Error(`Unexpected command args: ${args.join(" ")}`);
      }) as never;

      const parsed = parseCliOptions(["--tag", "v3.1.1", "--sync-only"]);
      if (parsed.kind !== "run") throw new Error("unexpected");

      await expect(
        syncReleaseAssetsToLocalDist(parsed, {
          distDir,
          targetDistDirs: [targetDistDir],
          runCmd,
          sleep: async () => {},
          pollIntervalMs: 10,
          timeoutMs: 25,
          log: () => {},
        }),
      ).rejects.toMatchObject({
        name: "ReleaseError",
        step: "syncReleaseAssets",
        message: expect.stringContaining("iwRemote-ios-unsigned.ipa"),
      });
      expect(downloadCalled).toBe(false);
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });

  it("skips download/mirror when --no-sync or --dry-run is set", async () => {
    const runCmd = vi.fn();
    const parsedNoSync = parseCliOptions(["--tag", "v3.1.1", "--no-sync"]);
    if (parsedNoSync.kind !== "run") throw new Error("unexpected");

    const noSyncRes = await syncReleaseAssetsToLocalDist(parsedNoSync, {
      runCmd: runCmd as never,
      log: () => {},
    });
    expect(noSyncRes).toEqual({ status: "skipped-no-sync", syncedFiles: [] });
    expect(runCmd).not.toHaveBeenCalled();

    const logs: string[] = [];
    const parsedDry = parseCliOptions(["--tag", "v3.1.1", "--dry-run"]);
    if (parsedDry.kind !== "run") throw new Error("unexpected");

    const dryRes = await syncReleaseAssetsToLocalDist(parsedDry, {
      runCmd: runCmd as never,
      log: (m) => logs.push(m),
    });
    expect(dryRes).toEqual({ status: "dry-run", syncedFiles: [] });
    expect(runCmd).not.toHaveBeenCalled();
    expect(logs.join("\n")).toContain("gh release download v3.1.1 --clobber");
  });

  it("signSha256SumsIfConfigured signs exact SHA256SUMS.txt bytes with Ed25519 and uploads .sig during publishLocalAssets", () => {
    const dir = mkdtempSync(join(tmpdir(), "iwr-release-sign-"));
    try {
      const assetPath = join(dir, "iwRemote-macos-arm64.app.zip");
      writeFileSync(assetPath, "signed-macos-bundle-payload", "utf8");
      const sumsPath = generateSha256Sums([assetPath], dir);

      // No key configured -> returns null and writes no .sig file
      expect(signSha256SumsIfConfigured(sumsPath, {})).toBeNull();
      expect(signSha256SumsIfConfigured(sumsPath, { IWR_RELEASE_SIGNING_KEY: "   " })).toBeNull();
      expect(existsSync(`${sumsPath}.sig`)).toBe(false);

      // Rejects malformed key seed
      expect(() =>
        signSha256SumsIfConfigured(sumsPath, { IWR_RELEASE_SIGNING_KEY: "not-64-hex" }),
      ).toThrow(ReleaseError);

      // Valid 64-hex 32-byte Ed25519 seed produces 128-hex lowercase detached signature
      const seedHex = "42".repeat(32);
      const sigPath = signSha256SumsIfConfigured(sumsPath, { IWR_RELEASE_SIGNING_KEY: seedHex });
      expect(sigPath).toBe(join(dir, "SHA256SUMS.txt.sig"));
      const sigHex = readFileSync(`${sumsPath}.sig`, "utf8");
      expect(sigHex).toMatch(/^[0-9a-f]{128}$/);

      const pkcs8Der = Buffer.concat([
        Buffer.from("302e020100300506032b657004220420", "hex"),
        Buffer.from(seedHex, "hex"),
      ]);
      const pubKey = createPublicKey(createPrivateKey({ key: pkcs8Der, format: "der", type: "pkcs8" }));
      const sumsBytes = readFileSync(sumsPath);
      expect(verify(null, sumsBytes, pubKey, Buffer.from(sigHex, "hex"))).toBe(true);
      expect(verify(null, Buffer.concat([sumsBytes, Buffer.from("x")]), pubKey, Buffer.from(sigHex, "hex"))).toBe(
        false,
      );

      // Re-generating SHA256SUMS.txt ignores SHA256SUMS.txt.sig
      const regeneratedPath = generateSha256Sums([assetPath, `${sumsPath}.sig`], dir);
      expect(readFileSync(regeneratedPath, "utf8")).not.toContain("SHA256SUMS.txt.sig");

      // publishLocalAssets (--ci none) signs and uploads both SHA256SUMS.txt and SHA256SUMS.txt.sig
      const ghCmds: Array<{ cmd: string; args: string[] }> = [];
      const parsed = parseCliOptions(["--tag", "v3.1.0", "--ci", "none"]);
      if (parsed.kind !== "run") throw new Error("unexpected");
      publishLocalAssets(parsed, [assetPath], {
        hasRelease: () => true,
        env: { IWR_RELEASE_SIGNING_KEY: seedHex },
        runCmd: ((cmd: string, args: string[]) => {
          ghCmds.push({ cmd, args });
          return "";
        }) as never,
      });
      expect(ghCmds).toHaveLength(1);
      expect(ghCmds[0]?.args).toContain(join(dir, "SHA256SUMS.txt"));
      expect(ghCmds[0]?.args).toContain(join(dir, "SHA256SUMS.txt.sig"));
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });
});
