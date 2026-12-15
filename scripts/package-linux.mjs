// Packages the compiled Linux binary into:
//   1. iwRemote-linux-<arch>        (standalone executable)
//   2. iwRemote-linux-<arch>.tar.gz (tarball with iwRemote, iwremote.desktop, iwremote.png, README.md)
//   3. iwRemote-linux-<arch>.deb    (Debian package when dpkg-deb is available on PATH)
//
// Usage:
//   node scripts/package-linux.mjs --bin <path-to-iwRemote> --arch <x64|arm64> --out-dir <dir> [--version <3.1.1>]

import { execFileSync, spawnSync } from "node:child_process";
import {
  chmodSync,
  copyFileSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  statSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { renderBlinkyPng } from "./generate-blinky-icon.mjs";

const __dirname = dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = resolve(__dirname, "..");

function readWorkspaceVersion() {
  const cargoTomlPath = join(REPO_ROOT, "Cargo.toml");
  const content = readFileSync(cargoTomlPath, "utf8");
  const sectionMatch = content.match(/\[workspace\.package\]([\s\S]*?)(?:\n\[|$)/);
  if (!sectionMatch) {
    throw new Error(`Could not find [workspace.package] in ${cargoTomlPath}`);
  }
  const versionMatch = sectionMatch[1].match(/^\s*version\s*=\s*"([^"]+)"/m);
  if (!versionMatch) {
    throw new Error(`Could not find version in [workspace.package] in ${cargoTomlPath}`);
  }
  return versionMatch[1];
}

function parseArgs(argv) {
  const args = {
    bin: "",
    arch: "",
    outDir: "",
    version: "",
  };

  for (let i = 0; i < argv.length; i += 1) {
    const token = argv[i];
    if (token === "--bin") {
      args.bin = argv[++i] ?? "";
    } else if (token === "--arch") {
      args.arch = argv[++i] ?? "";
    } else if (token === "--out-dir") {
      args.outDir = argv[++i] ?? "";
    } else if (token === "--version") {
      args.version = argv[++i] ?? "";
    } else if (token === "-h" || token === "--help") {
      console.log(
        "Usage: node scripts/package-linux.mjs --bin <path-to-iwRemote> --arch <x64|arm64> --out-dir <dir> [--version <3.1.1>]",
      );
      process.exit(0);
    } else {
      throw new Error(`Unknown argument: ${token}`);
    }
  }

  if (!args.bin || !args.arch || !args.outDir) {
    throw new Error(
      "Missing required arguments. Usage: node scripts/package-linux.mjs --bin <path> --arch <x64|arm64> --out-dir <dir> [--version <ver>]",
    );
  }
  if (args.arch !== "x64" && args.arch !== "arm64") {
    throw new Error(`Unsupported --arch "${args.arch}"; expected "x64" or "arm64"`);
  }

  const binPath = resolve(args.bin);
  if (!existsSync(binPath) || !statSync(binPath).isFile()) {
    throw new Error(`Binary not found or not a file: ${binPath}`);
  }

  return {
    binPath,
    arch: args.arch,
    outDir: resolve(args.outDir),
    version: args.version || readWorkspaceVersion(),
  };
}

function buildDesktopEntry() {
  return `[Desktop Entry]
Name=iwRemote
Comment=Serverless end-to-end encrypted Direct P2P remote desktop
Exec=/usr/bin/iwRemote %u
Icon=iwremote
Terminal=false
Type=Application
Categories=Network;RemoteAccess;
MimeType=x-scheme-handler/iwr;
StartupWMClass=iwRemote
`;
}

function buildDebianControl(version, debArch) {
  return `Package: iwremote
Version: ${version}
Section: net
Priority: optional
Architecture: ${debArch}
Maintainer: iwRemote Contributors <noreply@iwremote.local>
Depends: libwebkit2gtk-4.1-0, libgtk-3-0, libx11-6, libxtst6
Recommends: libayatana-appindicator3-1
Description: Serverless end-to-end encrypted Direct P2P remote desktop
 iwRemote provides serverless, end-to-end encrypted direct peer-to-peer
 remote desktop control and screen sharing across Windows, macOS, Linux,
 iOS, Android, and Web.
`;
}

function hasDpkgDeb() {
  const res = spawnSync("dpkg-deb", ["--version"], { stdio: "ignore" });
  return !res.error && res.status === 0;
}

function main() {
  const { binPath, arch, outDir, version } = parseArgs(process.argv.slice(2));
  mkdirSync(outDir, { recursive: true });

  const stageRoot = mkdtempSync(join(tmpdir(), "iwremote-linux-"));
  try {
    const iconPng = renderBlinkyPng(256);
    const desktopEntry = buildDesktopEntry();
    const readmePath = join(REPO_ROOT, "README.md");

    // 1. Standalone binary
    const standaloneOut = join(outDir, `iwRemote-linux-${arch}`);
    copyFileSync(binPath, standaloneOut);
    chmodSync(standaloneOut, 0o755);

    // 2. Tarball (.tar.gz)
    const tarStage = join(stageRoot, "tar-stage");
    mkdirSync(tarStage, { recursive: true });
    copyFileSync(binPath, join(tarStage, "iwRemote"));
    chmodSync(join(tarStage, "iwRemote"), 0o755);
    writeFileSync(join(tarStage, "iwremote.desktop"), desktopEntry, "utf8");
    chmodSync(join(tarStage, "iwremote.desktop"), 0o644);
    writeFileSync(join(tarStage, "iwremote.png"), iconPng);
    chmodSync(join(tarStage, "iwremote.png"), 0o644);
    if (existsSync(readmePath)) {
      copyFileSync(readmePath, join(tarStage, "README.md"));
      chmodSync(join(tarStage, "README.md"), 0o644);
    } else {
      throw new Error(`README.md not found at ${readmePath}`);
    }

    const tarOut = join(outDir, `iwRemote-linux-${arch}.tar.gz`);
    rmSync(tarOut, { force: true });
    execFileSync(
      "tar",
      ["-czf", tarOut, "-C", tarStage, "iwRemote", "iwremote.desktop", "iwremote.png", "README.md"],
      {
        stdio: "inherit",
        env: { ...process.env, COPYFILE_DISABLE: "1" },
      },
    );

    // 3. Debian package (.deb) if dpkg-deb is available
    if (hasDpkgDeb()) {
      const debArch = arch === "x64" ? "amd64" : "arm64";
      const debRoot = join(stageRoot, "deb-root");
      const binDir = join(debRoot, "usr/bin");
      const appsDir = join(debRoot, "usr/share/applications");
      const iconsDir = join(debRoot, "usr/share/icons/hicolor/256x256/apps");
      const debianDir = join(debRoot, "DEBIAN");

      mkdirSync(binDir, { recursive: true });
      mkdirSync(appsDir, { recursive: true });
      mkdirSync(iconsDir, { recursive: true });
      mkdirSync(debianDir, { recursive: true });

      const debBin = join(binDir, "iwRemote");
      copyFileSync(binPath, debBin);
      chmodSync(debBin, 0o755);

      const debDesktop = join(appsDir, "iwremote.desktop");
      writeFileSync(debDesktop, desktopEntry, "utf8");
      chmodSync(debDesktop, 0o644);

      const debIcon = join(iconsDir, "iwremote.png");
      writeFileSync(debIcon, iconPng);
      chmodSync(debIcon, 0o644);

      const controlPath = join(debianDir, "control");
      writeFileSync(controlPath, buildDebianControl(version, debArch), "utf8");
      chmodSync(controlPath, 0o644);

      const debOut = join(outDir, `iwRemote-linux-${arch}.deb`);
      rmSync(debOut, { force: true });
      execFileSync("dpkg-deb", ["--build", "--root-owner-group", debRoot, debOut], {
        stdio: "inherit",
      });
    } else {
      console.log("dpkg-deb not found on PATH; skipping .deb package creation.");
    }

    console.log(`Packaged Linux (${arch}) v${version} artifacts into ${outDir}`);
  } finally {
    rmSync(stageRoot, { recursive: true, force: true });
  }
}

main();
