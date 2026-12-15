// Idempotent Capacitor 7 Android project patcher & Kotlin native plugin generator.
// Run after `cap add android` (or via `pnpm patch:android`):
//   node scripts/patch-android.mjs [path/to/android]
import { existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { renderBlinkyPng } from "../../../scripts/generate-blinky-icon.mjs";
import { IWR_AUDIO_PLUGIN_KT } from "./android-audio-plugin.mjs";
import { IWR_CLIPBOARD_PLUGIN_KT } from "./android-clipboard-plugin.mjs";
import { IWR_HAPTICS_PLUGIN_KT } from "./android-haptics-plugin.mjs";
import { IWR_LAN_PLUGIN_KT } from "./android-lan-plugin.mjs";
import { IWR_ORIENTATION_PLUGIN_KT } from "./android-orientation-plugin.mjs";
import {
  ANDROID_CONFIG_CHANGES,
  ANDROID_PACKAGE_PATH,
  ANDROID_PLUGIN_CLASSES,
  ANDROID_REQUIRED_PERMISSIONS,
  AndroidPatchError,
  computeAndroidVersionCode,
  patchAndroidBuildGradle,
  patchAndroidManifest,
  patchMainActivityKotlin,
  readMobileAppVersion,
} from "./android-project-transforms.mjs";
import { IWR_SECURE_STORE_PLUGIN_KT } from "./android-secure-store-plugin.mjs";

export {
  ANDROID_CONFIG_CHANGES,
  ANDROID_PACKAGE_PATH,
  ANDROID_PLUGIN_CLASSES,
  ANDROID_REQUIRED_PERMISSIONS,
  AndroidPatchError,
  IWR_AUDIO_PLUGIN_KT,
  IWR_CLIPBOARD_PLUGIN_KT,
  IWR_HAPTICS_PLUGIN_KT,
  IWR_LAN_PLUGIN_KT,
  IWR_ORIENTATION_PLUGIN_KT,
  IWR_SECURE_STORE_PLUGIN_KT,
  computeAndroidVersionCode,
  patchAndroidBuildGradle,
  patchAndroidManifest,
  patchMainActivityKotlin,
  readMobileAppVersion,
};

/** @type {Readonly<Record<string, string>>} */
export const ANDROID_PLUGIN_FILES = Object.freeze({
  "IwrOrientationPlugin.kt": IWR_ORIENTATION_PLUGIN_KT,
  "IwrHapticsPlugin.kt": IWR_HAPTICS_PLUGIN_KT,
  "IwrAudioPlugin.kt": IWR_AUDIO_PLUGIN_KT,
  "IwrLanPlugin.kt": IWR_LAN_PLUGIN_KT,
  "IwrSecureStorePlugin.kt": IWR_SECURE_STORE_PLUGIN_KT,
  "IwrClipboardPlugin.kt": IWR_CLIPBOARD_PLUGIN_KT,
});

/** @type {ReadonlyArray<readonly [string, number, number]>} */
const ANDROID_MIPMAP_SPECS = [
  ["mipmap-mdpi", 48, 108],
  ["mipmap-hdpi", 72, 162],
  ["mipmap-xhdpi", 96, 216],
  ["mipmap-xxhdpi", 144, 324],
  ["mipmap-xxxhdpi", 192, 432],
];

/** @param {string} androidRootDir @param {{ version?: string }} [opts] @returns {{ changed: boolean; skipped: boolean }} */
export function patchAndroidProject(androidRootDir, opts = {}) {
  const appDir = resolve(androidRootDir, "app");
  if (!existsSync(androidRootDir) || !existsSync(appDir)) {
    return { changed: false, skipped: true };
  }
  let changed = false;
  /** @param {string} path @param {string} next */
  const writeIfChanged = (path, next) => {
    const prev = existsSync(path) ? readFileSync(path, "utf8") : null;
    if (prev !== next) {
      writeFileSync(path, next, "utf8");
      changed = true;
    }
  };
  /** @param {string} path @param {Buffer} next */
  const writeBytesIfChanged = (path, next) => {
    const prev = existsSync(path) ? readFileSync(path) : null;
    if (!prev || !prev.equals(next)) {
      writeFileSync(path, next);
      changed = true;
    }
  };

  const manifestPath = resolve(appDir, "src/main/AndroidManifest.xml");
  if (existsSync(manifestPath)) {
    writeIfChanged(manifestPath, patchAndroidManifest(readFileSync(manifestPath, "utf8")));
  }

  for (const gradleRel of ["build.gradle", "build.gradle.kts"]) {
    const gradlePath = resolve(appDir, gradleRel);
    if (existsSync(gradlePath)) {
      writeIfChanged(gradlePath, patchAndroidBuildGradle(readFileSync(gradlePath, "utf8"), opts.version));
    }
  }

  const rootGradlePath = resolve(androidRootDir, "build.gradle");
  if (existsSync(rootGradlePath)) {
    let nextRoot = readFileSync(rootGradlePath, "utf8");
    if (/\bbuildscript\s*\{/.test(nextRoot) && !/\bkotlin_version\b/.test(nextRoot)) {
      nextRoot = nextRoot.replace(/(\bbuildscript\s*\{)/, "$1\n    ext.kotlin_version = '1.9.25'");
    }
    if (/com\.android\.tools\.build:gradle:/.test(nextRoot) && !nextRoot.includes("kotlin-gradle-plugin")) {
      nextRoot = nextRoot.replace(
        /(classpath\s+["']com\.android\.tools\.build:gradle:[^"']+["'])/,
        '$1\n        classpath "org.jetbrains.kotlin:kotlin-gradle-plugin:$kotlin_version"',
      );
    }
    writeIfChanged(rootGradlePath, nextRoot);
  }

  const resDir = resolve(appDir, "src/main/res");
  if (existsSync(resDir)) {
    for (const [folder, launcherSize, foregroundSize] of ANDROID_MIPMAP_SPECS) {
      const mipmapDir = resolve(resDir, folder);
      mkdirSync(mipmapDir, { recursive: true });
      const launcherPng = renderBlinkyPng(launcherSize);
      const foregroundPng = renderBlinkyPng(foregroundSize);
      writeBytesIfChanged(resolve(mipmapDir, "ic_launcher.png"), launcherPng);
      writeBytesIfChanged(resolve(mipmapDir, "ic_launcher_round.png"), launcherPng);
      writeBytesIfChanged(resolve(mipmapDir, "ic_launcher_foreground.png"), foregroundPng);
    }
    const v24Fg = resolve(resDir, "drawable-v24/ic_launcher_foreground.xml");
    if (existsSync(v24Fg)) {
      rmSync(v24Fg, { force: true });
      changed = true;
    }
  }

  const pkgDir = resolve(androidRootDir, ANDROID_PACKAGE_PATH);
  mkdirSync(pkgDir, { recursive: true });
  for (const [filename, content] of Object.entries(ANDROID_PLUGIN_FILES)) {
    writeIfChanged(resolve(pkgDir, filename), content);
  }

  const ktActivity = resolve(pkgDir, "MainActivity.kt");
  const javaActivity = resolve(pkgDir, "MainActivity.java");
  const targetActivity = existsSync(ktActivity) ? ktActivity : existsSync(javaActivity) ? javaActivity : null;
  if (targetActivity !== null) {
    writeIfChanged(targetActivity, patchMainActivityKotlin(readFileSync(targetActivity, "utf8")));
  }

  return { changed, skipped: false };
}

export const injectAndroidNativePlugins = patchAndroidProject;

const isMain = process.argv[1] !== undefined && import.meta.url === pathToFileURL(resolve(process.argv[1])).href;
if (isMain) {
  const mobileRoot = fileURLToPath(new URL("..", import.meta.url));
  const androidDir = resolve(process.argv[2] ?? resolve(mobileRoot, "android"));
  const result = patchAndroidProject(androidDir);
  if (result.skipped) {
    console.log(`skipped: Android project not found at ${androidDir} (run \`cap add android\` first)`);
  } else {
    console.log(`${result.changed ? "patched" : "unchanged"}: Android native plugins & manifest in ${androidDir}`);
  }
}
