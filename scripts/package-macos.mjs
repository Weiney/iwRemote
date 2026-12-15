// allow: SIZE_OK - single-file macOS bundle, DMG, and persistent X.509 codesign packaging script
// Packages the compiled macOS binary into:
//   1. iwRemote-macos-<arch>         (code-signed standalone CLI/desktop executable)
//   2. iwRemote-macos-<arch>.app.zip (code-signed iwRemote.app bundle)
//   3. iwRemote-macos-<arch>.dmg     (drag-and-drop disk image unless --skip-dmg)
//
// Usage:
//   node scripts/package-macos.mjs --bin <path-to-iwRemote> --arch <arm64|x64> --out-dir <dir> [--version <3.0.0>] [--skip-dmg]

import { execFileSync, spawnSync } from "node:child_process";
import { randomBytes } from "node:crypto";
import {
  chmodSync,
  copyFileSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  realpathSync,
  rmSync,
  statSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import { homedir, tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { renderBlinkyPng } from "./generate-blinky-icon.mjs";

const __dirname = dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = resolve(__dirname, "..");
const BUNDLE_ID = "com.iwremote.desktop";
const LOCAL_SIGNING_CN = "iwRemote Code Signing";

const OPENSSL_CODESIGN_CNF = `[req]
distinguished_name = dn
x509_extensions = v3_cs
prompt = no
[dn]
CN = ${LOCAL_SIGNING_CN}
O = iwRemote
[v3_cs]
basicConstraints = critical,CA:FALSE
keyUsage = critical,digitalSignature
extendedKeyUsage = critical,codeSigning
subjectKeyIdentifier = hash
`;

class CodesignError extends Error {
  constructor(step, detail) {
    super(`macOS code signing failed at ${step}: ${detail}`);
    this.name = "CodesignError";
    this.step = step;
  }
}

function runSecureTool(bin, args, step) {
  const res = spawnSync(bin, args, { encoding: "utf8" });
  if (res.error) {
    throw new CodesignError(step, res.error.message);
  }
  if (res.status !== 0) {
    const output = `${res.stderr ?? ""}\n${res.stdout ?? ""}`.trim();
    throw new CodesignError(step, output || `exit status ${res.status}`);
  }
  return res.stdout ?? "";
}

function findAppleKeychainIdentity() {
  const res = spawnSync("/usr/bin/security", ["find-identity", "-v", "-p", "codesigning"], {
    encoding: "utf8",
  });
  if (res.status !== 0 || !res.stdout) {
    return null;
  }
  const lines = res.stdout.split(/\r?\n/);
  for (const prefix of ["Developer ID Application", "Apple Development"]) {
    const matchLine = lines.find((line) => line.includes(`"${prefix}`));
    if (matchLine) {
      const identity = matchLine.match(/\b([0-9A-F]{40})\b/i)?.[1] ?? matchLine.match(/"([^"]+)"/)?.[1];
      if (identity) {
        return identity;
      }
    }
  }
  return null;
}

function findImportedKeychainIdentity(keychainPath) {
  const stdout = runSecureTool(
    "/usr/bin/security",
    ["find-identity", "-p", "codesigning", keychainPath],
    "security find-identity",
  );
  for (const line of stdout.split(/\r?\n/)) {
    const hashMatch = line.match(/\b([0-9A-F]{40})\b/i);
    if (hashMatch) {
      return hashMatch[1];
    }
  }
  throw new CodesignError(
    "security find-identity",
    `No code-signing identity found in temporary keychain ${keychainPath}`,
  );
}

function signWithP12InTempKeychain(p12Spec, targets) {
  const existingKeychainsStdout = runSecureTool(
    "/usr/bin/security",
    ["list-keychains", "-d", "user"],
    "security list-keychains (read)",
  );
  const existingKeychains = Array.from(
    existingKeychainsStdout.matchAll(/"([^"]+)"/g),
    (match) => match[1],
  );

  const kcDir = realpathSync(mkdtempSync(join(tmpdir(), "iwremote-kc-")));
  const kcName = `iwRemote-cs-${process.pid}-${randomBytes(6).toString("hex")}.keychain-db`;
  const kcPath = join(kcDir, kcName);
  const kcPassword = randomBytes(24).toString("hex");
  let keychainCreated = false;
  let searchListUpdated = false;

  try {
    // Create and unlock a temporary keychain, temporarily appending it to the user keychain
    // search list (required by Security.framework on macOS 15+) and restoring it in `finally`.
    runSecureTool(
      "/usr/bin/security",
      ["create-keychain", "-p", kcPassword, kcPath],
      "security create-keychain",
    );
    keychainCreated = true;
    runSecureTool(
      "/usr/bin/security",
      ["unlock-keychain", "-p", kcPassword, kcPath],
      "security unlock-keychain",
    );
    runSecureTool(
      "/usr/bin/security",
      ["set-keychain-settings", kcPath],
      "security set-keychain-settings",
    );
    searchListUpdated = true;
    runSecureTool(
      "/usr/bin/security",
      ["list-keychains", "-d", "user", "-s", ...existingKeychains, kcPath],
      "security list-keychains (append)",
    );
    runSecureTool(
      "/usr/bin/security",
      ["import", p12Spec.p12Path, "-k", kcPath, "-P", p12Spec.password, "-T", "/usr/bin/codesign", "-A"],
      "security import",
    );
    runSecureTool(
      "/usr/bin/security",
      ["set-key-partition-list", "-S", "apple-tool:,apple:,codesign:", "-s", "-k", kcPassword, kcPath],
      "security set-key-partition-list",
    );

    const detectedIdentity = findImportedKeychainIdentity(kcPath);
    const signIdentity = detectedIdentity;

    for (const targetPath of targets) {
      execFileSync(
        "/usr/bin/codesign",
        [
          "--force",
          "--deep",
          "--keychain",
          kcPath,
          "--identifier",
          BUNDLE_ID,
          "--sign",
          signIdentity,
          targetPath,
        ],
        { stdio: "inherit" },
      );
    }
    console.log(`Signed ${targets.length} artifact(s) with "${signIdentity}" (${BUNDLE_ID})`);
  } finally {
    if (searchListUpdated || keychainCreated) {
      spawnSync("/usr/bin/security", ["list-keychains", "-d", "user", "-s", ...existingKeychains], {
        encoding: "utf8",
      });
    }
    if (keychainCreated) {
      spawnSync("/usr/bin/security", ["delete-keychain", kcPath], { encoding: "utf8" });
    }
    rmSync(kcDir, { recursive: true, force: true });
  }
}

function ensurePersistentX509Pem(codesignDir, stageRoot) {
  mkdirSync(codesignDir, { recursive: true, mode: 0o700 });
  chmodSync(codesignDir, 0o700);

  const certPath = join(codesignDir, "cert.pem");
  const keyPath = join(codesignDir, "key.pem");
  const hasExistingPem =
    existsSync(certPath) &&
    existsSync(keyPath) &&
    statSync(certPath).size > 0 &&
    statSync(keyPath).size > 0;

  if (hasExistingPem) {
    chmodSync(keyPath, 0o600);
    console.log(`Using persistent X.509 code-signing certificate in ${codesignDir}`);
    return { certPath, keyPath };
  }

  const cnfPath = join(stageRoot, "openssl-codesign.cnf");
  writeFileSync(cnfPath, OPENSSL_CODESIGN_CNF, { encoding: "utf8", mode: 0o600 });
  runSecureTool(
    "/usr/bin/openssl",
    [
      "req",
      "-x509",
      "-newkey",
      "rsa:2048",
      "-nodes",
      "-days",
      "3650",
      "-config",
      cnfPath,
      "-keyout",
      keyPath,
      "-out",
      certPath,
    ],
    "openssl req -x509",
  );
  chmodSync(keyPath, 0o600);
  chmodSync(certPath, 0o644);
  console.log(`Generated persistent X.509 code-signing certificate in ${codesignDir}`);
  return { certPath, keyPath };
}

function exportPemToPkcs12(pemPair, p12Spec) {
  const baseArgs = [
    "-inkey",
    pemPair.keyPath,
    "-in",
    pemPair.certPath,
    "-name",
    LOCAL_SIGNING_CN,
    "-passout",
    `pass:${p12Spec.password}`,
    "-out",
    p12Spec.p12Path,
  ];
  const legacyRes = spawnSync("/usr/bin/openssl", ["pkcs12", "-export", "-legacy", ...baseArgs], {
    encoding: "utf8",
  });
  if (legacyRes.status === 0) {
    chmodSync(p12Spec.p12Path, 0o600);
    return;
  }
  runSecureTool("/usr/bin/openssl", ["pkcs12", "-export", ...baseArgs], "openssl pkcs12 -export");
  chmodSync(p12Spec.p12Path, 0o600);
}

function codesignTargets(targets, stageRoot) {
  const isCi = Boolean(process.env.CI && process.env.CI !== "false" && process.env.CI !== "0");

  // 1. Explicit base64-encoded PKCS#12 certificate + password
  const explicitP12Base64 = process.env.IWR_CODESIGN_P12_BASE64?.trim();
  if (explicitP12Base64) {
    const p12StageDir = mkdtempSync(join(tmpdir(), "iwremote-p12-"));
    try {
      const p12Bytes = Buffer.from(explicitP12Base64.replace(/\s+/g, ""), "base64");
      if (p12Bytes.length === 0) {
        throw new CodesignError("decode IWR_CODESIGN_P12_BASE64", "Decoded PKCS#12 payload is empty");
      }
      const p12Path = join(p12StageDir, "explicit-codesign.p12");
      writeFileSync(p12Path, p12Bytes, { mode: 0o600 });
      signWithP12InTempKeychain(
        {
          p12Path,
          password: process.env.IWR_CODESIGN_P12_PASSWORD ?? "",
        },
        targets,
      );
      return;
    } finally {
      rmSync(p12StageDir, { recursive: true, force: true });
    }
  }

  // 2. Explicit IWR_CODESIGN_IDENTITY (when set and not "-")
  const explicitIdentity = process.env.IWR_CODESIGN_IDENTITY?.trim();
  if (explicitIdentity && explicitIdentity !== "-") {
    for (const targetPath of targets) {
      execFileSync(
        "/usr/bin/codesign",
        ["--force", "--deep", "--identifier", BUNDLE_ID, "--sign", explicitIdentity, targetPath],
        { stdio: "inherit" },
      );
    }
    console.log(`Signed ${targets.length} artifact(s) with explicit identity "${explicitIdentity}" (${BUNDLE_ID})`);
    return;
  }

  // 3. Valid Apple Developer ID / Apple Development identity in user's Keychain (non-CI)
  if (!isCi) {
    const appleIdentity = findAppleKeychainIdentity();
    if (appleIdentity) {
      const attempt = targets.every((targetPath) => {
        const res = spawnSync(
          "/usr/bin/codesign",
          ["--force", "--deep", "--identifier", BUNDLE_ID, "--sign", appleIdentity, targetPath],
          { stdio: "inherit" },
        );
        return res.status === 0;
      });
      if (attempt) {
        console.log(`Signed ${targets.length} artifact(s) with Apple identity "${appleIdentity}" (${BUNDLE_ID})`);
        return;
      }
      console.warn(
        `Signing with Keychain identity "${appleIdentity}" did not succeed; using persistent local X.509 certificate.`,
      );
    }
  }

  // 4. Persistent local X.509 Code Signing certificate (or temp X.509 cert in CI without P12)
  const customDir = process.env.IWR_CODESIGN_DIR?.trim();
  const codesignDir = customDir
    ? resolve(customDir)
    : isCi
      ? join(stageRoot, "codesign")
      : join(homedir(), "Library", "Application Support", "iwRemote", "codesign");
  const pemPair = ensurePersistentX509Pem(codesignDir, stageRoot);
  const p12StageDir = mkdtempSync(join(tmpdir(), "iwremote-local-p12-"));
  try {
    const p12Path = join(p12StageDir, "local-codesign.p12");
    const p12Password = randomBytes(24).toString("hex");
    exportPemToPkcs12(pemPair, { p12Path, password: p12Password });
    signWithP12InTempKeychain(
      {
        p12Path,
        password: p12Password,
      },
      targets,
    );
  } finally {
    rmSync(p12StageDir, { recursive: true, force: true });
  }
}

function logDesignatedRequirement(appDir) {
  const res = spawnSync("/usr/bin/codesign", ["-d", "-r-", appDir], { encoding: "utf8" });
  if (res.status !== 0) {
    const detail = `${res.stderr ?? ""}\n${res.stdout ?? ""}`.trim();
    throw new CodesignError("codesign -d -r-", detail || `exit status ${res.status}`);
  }
  const combined = `${res.stdout ?? ""}\n${res.stderr ?? ""}`;
  const reqLine = combined
    .split(/\r?\n/)
    .map((line) => line.trim())
    .find((line) => line.startsWith("designated =>"));
  if (!reqLine) {
    throw new CodesignError("codesign -d -r-", `Missing designated requirement in output: ${combined.trim()}`);
  }
  console.log(`Designated requirement (${appDir}): ${reqLine}`);
}

function escapeXml(value) {
  return String(value)
    .replaceAll("&", "&amp;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;")
    .replaceAll('"', "&quot;")
    .replaceAll("'", "&apos;");
}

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
    skipDmg: false,
  };

  for (let i = 0; i < argv.length; i += 1) {
    const token = argv[i];
    if (token === "--skip-dmg") {
      args.skipDmg = true;
    } else if (token === "--bin") {
      args.bin = argv[++i] ?? "";
    } else if (token === "--arch") {
      args.arch = argv[++i] ?? "";
    } else if (token === "--out-dir") {
      args.outDir = argv[++i] ?? "";
    } else if (token === "--version") {
      args.version = argv[++i] ?? "";
    } else if (token === "-h" || token === "--help") {
      console.log(
        "Usage: node scripts/package-macos.mjs --bin <path-to-iwRemote> --arch <arm64|x64> --out-dir <dir> [--version <3.0.0>] [--skip-dmg]",
      );
      process.exit(0);
    } else {
      throw new Error(`Unknown argument: ${token}`);
    }
  }

  if (!args.bin || !args.arch || !args.outDir) {
    throw new Error(
      "Missing required arguments. Usage: node scripts/package-macos.mjs --bin <path> --arch <arm64|x64> --out-dir <dir> [--version <ver>] [--skip-dmg]",
    );
  }
  if (args.arch !== "arm64" && args.arch !== "x64") {
    throw new Error(`Unsupported --arch "${args.arch}"; expected "arm64" or "x64"`);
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
    skipDmg: args.skipDmg,
  };
}

function buildInfoPlist(version) {
  const escapedVersion = escapeXml(version);
  return `<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
\t<key>CFBundleDevelopmentRegion</key>
\t<string>en</string>
\t<key>CFBundleDisplayName</key>
\t<string>iwRemote</string>
\t<key>CFBundleExecutable</key>
\t<string>iwRemote</string>
\t<key>CFBundleIconFile</key>
\t<string>AppIcon</string>
\t<key>CFBundleIdentifier</key>
\t<string>com.iwremote.desktop</string>
\t<key>CFBundleInfoDictionaryVersion</key>
\t<string>6.0</string>
\t<key>CFBundleName</key>
\t<string>iwRemote</string>
\t<key>CFBundlePackageType</key>
\t<string>APPL</string>
\t<key>CFBundleShortVersionString</key>
\t<string>${escapedVersion}</string>
\t<key>CFBundleSignature</key>
\t<string>????</string>
\t<key>CFBundleVersion</key>
\t<string>${escapedVersion}</string>
\t<key>LSMinimumSystemVersion</key>
\t<string>12.0</string>
\t<key>NSHighResolutionCapable</key>
\t<true/>
\t<key>NSSupportsAutomaticGraphicsSwitching</key>
\t<true/>
\t<key>NSLocalNetworkUsageDescription</key>
\t<string>iwRemote needs local network access to discover and establish direct end-to-end encrypted peer-to-peer remote desktop sessions on your LAN.</string>
\t<key>CFBundleURLTypes</key>
\t<array>
\t\t<dict>
\t\t\t<key>CFBundleTypeRole</key>
\t\t\t<string>Viewer</string>
\t\t\t<key>CFBundleURLName</key>
\t\t\t<string>com.iwremote.desktop.deeplink</string>
\t\t\t<key>CFBundleURLSchemes</key>
\t\t\t<array>
\t\t\t\t<string>iwr</string>
\t\t\t</array>
\t\t</dict>
\t</array>
</dict>
</plist>
`;
}

function buildIcnsBuffer(pngBySize) {
  const entries = [
    ["icp4", 16],
    ["ic11", 32],
    ["icp5", 32],
    ["ic12", 64],
    ["ic07", 128],
    ["ic13", 256],
    ["ic08", 256],
    ["ic14", 512],
    ["ic09", 512],
    ["ic10", 1024],
  ];
  const chunks = [];
  let totalSize = 8;
  for (const [osType, px] of entries) {
    const png = pngBySize.get(px) ?? renderBlinkyPng(px);
    const header = Buffer.allocUnsafe(8);
    header.write(osType, 0, 4, "ascii");
    header.writeUInt32BE(8 + png.length, 4);
    chunks.push(header, png);
    totalSize += 8 + png.length;
  }
  const rootHeader = Buffer.allocUnsafe(8);
  rootHeader.write("icns", 0, 4, "ascii");
  rootHeader.writeUInt32BE(totalSize, 4);
  return Buffer.concat([rootHeader, ...chunks]);
}

function generateAppIcon(iconsetDir, icnsPath) {
  mkdirSync(iconsetDir, { recursive: true });
  const specs = [
    ["icon_16x16.png", 16],
    ["icon_16x16@2x.png", 32],
    ["icon_32x32.png", 32],
    ["icon_32x32@2x.png", 64],
    ["icon_128x128.png", 128],
    ["icon_128x128@2x.png", 256],
    ["icon_256x256.png", 256],
    ["icon_256x256@2x.png", 512],
    ["icon_512x512.png", 512],
    ["icon_512x512@2x.png", 1024],
  ];
  const pngCache = new Map();
  for (const [filename, px] of specs) {
    let png = pngCache.get(px);
    if (!png) {
      png = renderBlinkyPng(px);
      pngCache.set(px, png);
    }
    writeFileSync(join(iconsetDir, filename), png);
  }
  const res = spawnSync("/usr/bin/iconutil", ["-c", "icns", iconsetDir, "-o", icnsPath], {
    encoding: "utf8",
  });
  if (res.status !== 0 || !existsSync(icnsPath)) {
    console.warn(
      `iconutil -c icns unavailable in current environment (status ${res.status}); writing Apple ICNS directly.`,
    );
    writeFileSync(icnsPath, buildIcnsBuffer(pngCache));
  }
}

function main() {
  const { binPath, arch, outDir, version, skipDmg } = parseArgs(process.argv.slice(2));
  mkdirSync(outDir, { recursive: true });

  const stageRoot = mkdtempSync(join(tmpdir(), "iwremote-macos-"));
  try {
    const appDir = join(stageRoot, "iwRemote.app");
    const contentsDir = join(appDir, "Contents");
    const macosDir = join(contentsDir, "MacOS");
    const resourcesDir = join(contentsDir, "Resources");

    mkdirSync(macosDir, { recursive: true });
    mkdirSync(resourcesDir, { recursive: true });

    const appExec = join(macosDir, "iwRemote");
    copyFileSync(binPath, appExec);
    chmodSync(appExec, 0o755);

    writeFileSync(join(contentsDir, "PkgInfo"), "APPL????", "ascii");

    const plistPath = join(contentsDir, "Info.plist");
    writeFileSync(plistPath, buildInfoPlist(version), "utf8");
    execFileSync("/usr/bin/plutil", ["-lint", plistPath], { stdio: "inherit" });

    const iconsetDir = join(stageRoot, "AppIcon.iconset");
    const icnsPath = join(resourcesDir, "AppIcon.icns");
    generateAppIcon(iconsetDir, icnsPath);

    // 1. Standalone binary (prepared before signing so both .app and standalone share the exact same identity)
    const standaloneOut = join(outDir, `iwRemote-macos-${arch}`);
    copyFileSync(binPath, standaloneOut);
    chmodSync(standaloneOut, 0o755);

    codesignTargets([appDir, standaloneOut], stageRoot);
    execFileSync("/usr/bin/codesign", ["--verify", "--deep", "--strict", appDir], {
      stdio: "inherit",
    });
    execFileSync("/usr/bin/codesign", ["--verify", "--deep", "--strict", standaloneOut], {
      stdio: "inherit",
    });
    logDesignatedRequirement(appDir);

    // 2. Zipped .app bundle
    const appZipOut = join(outDir, `iwRemote-macos-${arch}.app.zip`);
    rmSync(appZipOut, { force: true });
    execFileSync(
      "/usr/bin/ditto",
      ["-c", "-k", "--sequesterRsrc", "--keepParent", appDir, appZipOut],
      { stdio: "inherit" },
    );

    // 3. DMG disk image
    if (!skipDmg) {
      const dmgStage = join(stageRoot, "dmg-stage");
      mkdirSync(dmgStage, { recursive: true });
      execFileSync("/usr/bin/ditto", [appDir, join(dmgStage, "iwRemote.app")], {
        stdio: "inherit",
      });
      symlinkSync("/Applications", join(dmgStage, "Applications"));

      const dmgOut = join(outDir, `iwRemote-macos-${arch}.dmg`);
      const maxAttempts = 4;
      for (let attempt = 1; attempt <= maxAttempts; attempt += 1) {
        rmSync(dmgOut, { force: true });
        try {
          execFileSync(
            "/usr/bin/hdiutil",
            ["create", "-volname", "iwRemote", "-srcfolder", dmgStage, "-ov", "-format", "UDZO", dmgOut],
            { stdio: "inherit" },
          );
          break;
        } catch (err) {
          rmSync(dmgOut, { force: true });
          if (attempt >= maxAttempts) {
            throw err;
          }
          // macOS Spotlight/XProtect can briefly lock staging mounts on CI runners ("Resource busy").
          const delayMs = 1500 * attempt;
          console.warn(
            `hdiutil create failed (attempt ${attempt}/${maxAttempts}), retrying in ${delayMs}ms: ${err instanceof Error ? err.message : String(err)}`,
          );
          Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, delayMs);
        }
      }
    }

    console.log(`Packaged macOS (${arch}) v${version} artifacts into ${outDir}`);
  } finally {
    rmSync(stageRoot, { recursive: true, force: true });
  }
}

main();
