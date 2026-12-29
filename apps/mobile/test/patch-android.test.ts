import { spawnSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";
import capacitorConfig from "../capacitor.config";
import mobilePkg from "../package.json";
import {
  ANDROID_CONFIG_CHANGES,
  ANDROID_PACKAGE_PATH,
  ANDROID_PLUGIN_CLASSES,
  ANDROID_PLUGIN_FILES,
  ANDROID_REQUIRED_PERMISSIONS,
  AndroidPatchError,
  computeAndroidVersionCode,
  patchAndroidBuildGradle,
  patchAndroidManifest,
  patchAndroidProject,
  patchMainActivityKotlin,
} from "../scripts/patch-android.mjs";

const GENERATED_MANIFEST = `<?xml version="1.0" encoding="utf-8"?>
<manifest xmlns:android="http://schemas.android.com/apk/res/android">

    <application
        android:allowBackup="true"
        android:icon="@mipmap/ic_launcher"
        android:label="@string/app_name"
        android:roundIcon="@mipmap/ic_launcher_round"
        android:supportsRtl="true"
        android:theme="@style/AppTheme">

        <activity
            android:configChanges="orientation|keyboardHidden|keyboard|screenSize|locale|smallestScreenSize|screenLayout|uiMode|navigation"
            android:name=".MainActivity"
            android:label="@string/title_activity_main"
            android:theme="@style/AppTheme.NoActionBarLaunch"
            android:launchMode="singleTask"
            android:exported="true">

            <intent-filter>
                <action android:name="android.intent.action.MAIN" />
                <category android:name="android.intent.category.LAUNCHER" />
            </intent-filter>

        </activity>
    </application>

    <!-- Permissions -->

    <uses-permission android:name="android.permission.INTERNET" />
</manifest>
`;

const GENERATED_APP_BUILD_GRADLE = `apply plugin: 'com.android.application'

android {
    namespace "com.iwremote.app"
    compileSdk rootProject.ext.compileSdkVersion
    defaultConfig {
        applicationId "com.iwremote.app"
        minSdkVersion rootProject.ext.minSdkVersion
        targetSdkVersion rootProject.ext.targetSdkVersion
        versionCode 1
        versionName "1.0"
    }
}

dependencies {
    implementation project(':capacitor-android')
}
`;

const GENERATED_MAIN_ACTIVITY_KT_MINIMAL = `package com.iwremote.app

import com.getcapacitor.BridgeActivity

class MainActivity : BridgeActivity()
`;

const GENERATED_MAIN_ACTIVITY_KT_WITH_ONCREATE = `package com.iwremote.app

import android.os.Bundle
import com.getcapacitor.BridgeActivity

class MainActivity : BridgeActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
    }
}
`;

const GENERATED_MAIN_ACTIVITY_JAVA = `package com.iwremote.app;

import com.getcapacitor.BridgeActivity;

public class MainActivity extends BridgeActivity {}
`;

describe("patchAndroidManifest", () => {
  it("injects all 7 permissions without duplicates, enables cleartext LAN traffic, normalizes configChanges, and adds iwr:// deep-link intent-filter", () => {
    const out = patchAndroidManifest(GENERATED_MANIFEST);

    for (const perm of ANDROID_REQUIRED_PERMISSIONS) {
      const escaped = perm.replaceAll(".", "\\.");
      expect(out.match(new RegExp(`<uses-permission\\b[^>]*["']${escaped}["']`, "g"))).toHaveLength(1);
    }
    expect(out).toMatch(/<application\b[\s\S]*?\bandroid:usesCleartextTraffic="true"/);
    expect(out).toContain(`android:configChanges="${ANDROID_CONFIG_CHANGES}"`);
    expect(out).toContain('<action android:name="android.intent.action.VIEW" />');
    expect(out).toContain('<category android:name="android.intent.category.DEFAULT" />');
    expect(out).toContain('<category android:name="android.intent.category.BROWSABLE" />');
    expect(out).toContain('<data android:scheme="iwr" />');
    expect(out.toLowerCase()).not.toContain("snug");

    // Idempotent across 3 consecutive runs
    const second = patchAndroidManifest(out);
    const third = patchAndroidManifest(second);
    expect(second).toBe(out);
    expect(third).toBe(out);
  });

  it("upgrades usesCleartextTraffic=false, injects missing configChanges, and strips legacy snug:// schemes", () => {
    const legacy = `<?xml version="1.0" encoding="utf-8"?>
<manifest xmlns:android="http://schemas.android.com/apk/res/android">
    <application android:usesCleartextTraffic="false">
        <activity android:name=".MainActivity" android:exported="true">
            <intent-filter>
                <action android:name="android.intent.action.VIEW" />
                <category android:name="android.intent.category.DEFAULT" />
                <data android:scheme="snug" />
            </intent-filter>
        </activity>
    </application>
</manifest>
`;
    const out = patchAndroidManifest(legacy);
    expect(out).toContain('android:usesCleartextTraffic="true"');
    expect(out).not.toContain('android:usesCleartextTraffic="false"');
    expect(out).toContain(`android:configChanges="${ANDROID_CONFIG_CHANGES}"`);
    expect(out).toContain('<data android:scheme="iwr" />');
    expect(out.toLowerCase()).not.toContain("snug");
    expect(patchAndroidManifest(out)).toBe(out);
  });

  it("throws AndroidPatchError when manifest root or activity tag is missing", () => {
    expect(() => patchAndroidManifest("<not-a-manifest/>")).toThrow(AndroidPatchError);
    expect(() => patchAndroidManifest("<manifest><application></application></manifest>")).toThrow(AndroidPatchError);
  });
});

describe("patchAndroidBuildGradle", () => {
  it("computes deterministic Android versionCode from semantic version", () => {
    expect(computeAndroidVersionCode("3.1.1")).toBe(30101);
    expect(computeAndroidVersionCode("v4.2.0")).toBe(40200);
    expect(computeAndroidVersionCode("3.0.0")).toBe(30000);
    expect(() => computeAndroidVersionCode("invalid")).toThrow(AndroidPatchError);
  });

  it("sets versionCode & versionName from apps/mobile/package.json by default and configures Java 21, lint, jvmToolchain(21), androidx.core, and androidx.biometric idempotently", () => {
    const withRepos = `${GENERATED_APP_BUILD_GRADLE.replace(
      "dependencies {",
      "repositories {\n    google()\n}\n\ndependencies {",
    )}`;
    const out = patchAndroidBuildGradle(withRepos);
    const expectedCode = computeAndroidVersionCode(mobilePkg.version);
    expect(out).toContain(`versionCode ${expectedCode}`);
    expect(out).toContain(`versionName "${mobilePkg.version}"`);
    expect(out).not.toContain('versionName "1.0"');
    expect(out).not.toContain("versionCode 1\n");
    expect(out).toContain("apply plugin: 'kotlin-android'");
    expect(out).toContain("sourceCompatibility JavaVersion.VERSION_21");
    expect(out).toContain("targetCompatibility JavaVersion.VERSION_21");
    expect(out).toContain("abortOnError false");
    expect(out).toContain("checkReleaseBuilds false");
    expect(out).toContain("kotlin {\n    jvmToolchain(21)\n}");
    expect(out.indexOf("jvmToolchain(21)")).toBeLessThan(out.indexOf("repositories {"));
    expect(out).toContain('implementation "androidx.core:core:$androidxCoreVersion"');
    expect(out).toContain('implementation "androidx.biometric:biometric:1.1.0"');

    const second = patchAndroidBuildGradle(out);
    expect(second).toBe(out);
  });

  it("supports custom version argument, Kotlin DSL assignment, and defaultConfig without versionName/versionCode", () => {
    const kts = `android {\n    defaultConfig {\n        versionCode = 1\n        versionName = "1.0"\n    }\n}\n\ndependencies {\n    implementation("androidx.core:core-splashscreen:1.0.1")\n}\n`;
    const patchedKts = patchAndroidBuildGradle(kts, "4.2.0");
    expect(patchedKts).toContain("versionCode = 40200");
    expect(patchedKts).toContain('versionName = "4.2.0"');
    expect(patchedKts.indexOf("jvmToolchain(21)")).toBeLessThan(patchedKts.indexOf("dependencies {"));
    expect(patchedKts).toContain('implementation "androidx.core:core:$androidxCoreVersion"');
    expect(patchAndroidBuildGradle(patchedKts, "4.2.0")).toBe(patchedKts);

    const noVer = `android {\n    defaultConfig {\n        applicationId "com.iwremote.app"\n    }\n}\n`;
    const patchedNoVer = patchAndroidBuildGradle(noVer, "3.1.1");
    expect(patchedNoVer).toContain("versionCode 30101");
    expect(patchedNoVer).toContain('versionName "3.1.1"');
    expect(patchAndroidBuildGradle(patchedNoVer, "3.1.1")).toBe(patchedNoVer);

    expect(() => patchAndroidBuildGradle(GENERATED_APP_BUILD_GRADLE, "   ")).toThrow(AndroidPatchError);
    expect(() => patchAndroidBuildGradle("plugins {}", "3.0.0")).toThrow(AndroidPatchError);
  });
});

describe("patchMainActivityKotlin", () => {
  it("registers all 6 Iwr plugins before super.onCreate(savedInstanceState) in minimal and existing-onCreate Kotlin MainActivity", () => {
    for (const fixture of [GENERATED_MAIN_ACTIVITY_KT_MINIMAL, GENERATED_MAIN_ACTIVITY_KT_WITH_ONCREATE]) {
      const out = patchMainActivityKotlin(fixture);
      expect(out.match(/^\s*import\s+android\.os\.Bundle\b/gm)).toHaveLength(1);
      const superIdx = out.indexOf("super.onCreate(savedInstanceState)");
      expect(superIdx).toBeGreaterThan(0);

      for (const cls of ANDROID_PLUGIN_CLASSES) {
        const call = `registerPlugin(${cls}::class.java)`;
        expect(out.match(new RegExp(`registerPlugin\\(${cls}::class\\.java\\)`, "g"))).toHaveLength(1);
        expect(out.indexOf(call)).toBeLessThan(superIdx);
      }

      expect(patchMainActivityKotlin(out)).toBe(out);
    }
  });

  it("supports Capacitor's generated Java BridgeActivity fallback cleanly and idempotently", () => {
    const out = patchMainActivityKotlin(GENERATED_MAIN_ACTIVITY_JAVA);
    expect(out).toContain("import android.os.Bundle;");
    const superIdx = out.indexOf("super.onCreate(savedInstanceState);");
    expect(superIdx).toBeGreaterThan(0);
    for (const cls of ANDROID_PLUGIN_CLASSES) {
      const call = `registerPlugin(${cls}.class);`;
      expect(out.match(new RegExp(`registerPlugin\\(${cls}\\.class\\);`, "g"))).toHaveLength(1);
      expect(out.indexOf(call)).toBeLessThan(superIdx);
    }
    expect(patchMainActivityKotlin(out)).toBe(out);
  });

  it("throws AndroidPatchError when MainActivity / BridgeActivity is absent", () => {
    expect(() => patchMainActivityKotlin("package com.iwremote.app\nclass Other {}\n")).toThrow(AndroidPatchError);
  });
});

describe("patchAndroidProject & CLI integration", () => {
  it("patches a temporary android/ directory, writes all 6 Kotlin plugins matching capacitor.config.ts & adapter contracts, and is idempotent", () => {
    expect(capacitorConfig.appId).toBe("com.iwremote.app");
    expect(ANDROID_PACKAGE_PATH).toBe("app/src/main/java/com/iwremote/app");
    expect(ANDROID_CONFIG_CHANGES).toContain("|navigation");

    const root = mkdtempSync(join(tmpdir(), "iwr-android-"));
    try {
      const mainDir = join(root, "app/src/main");
      const resDir = join(mainDir, "res");
      const v24Dir = join(resDir, "drawable-v24");
      const pkgDir = join(root, ANDROID_PACKAGE_PATH);
      mkdirSync(pkgDir, { recursive: true });
      mkdirSync(v24Dir, { recursive: true });
      writeFileSync(join(v24Dir, "ic_launcher_foreground.xml"), "<vector/>", "utf8");

      writeFileSync(join(mainDir, "AndroidManifest.xml"), GENERATED_MANIFEST, "utf8");
      writeFileSync(join(root, "app/build.gradle"), GENERATED_APP_BUILD_GRADLE, "utf8");
      writeFileSync(
        join(root, "build.gradle"),
        "buildscript {\n    dependencies {\n        classpath 'com.android.tools.build:gradle:8.7.2'\n    }\n}\n",
        "utf8",
      );
      writeFileSync(join(pkgDir, "MainActivity.kt"), GENERATED_MAIN_ACTIVITY_KT_MINIMAL, "utf8");

      const first = patchAndroidProject(root);
      expect(first).toEqual({ changed: true, skipped: false });

      const expectedPluginContracts: ReadonlyArray<{
        file: string;
        jsName: string;
        methods: readonly string[];
        tokens: readonly string[];
      }> = [
        {
          file: "IwrOrientationPlugin.kt",
          jsName: "IwrOrientation",
          methods: ["setOrientation", "setFullscreen", "setKeepAwake", "getPeripheralState"],
          tokens: [
            "WindowInsetsControllerCompat",
            "FLAG_KEEP_SCREEN_ON",
            "runOnUiThread",
            "InputManager",
            "KEYBOARD_TYPE_ALPHABETIC",
            "window.__IWR_PERIPHERAL_STATE__",
            "iwr:peripheral-change",
            "unregisterInputDeviceListener",
          ],
        },
        {
          file: "IwrHapticsPlugin.kt",
          jsName: "IwrHaptics",
          methods: ["trigger"],
          tokens: ["VibrationEffect", "HapticFeedbackConstants"],
        },
        {
          file: "IwrAudioPlugin.kt",
          jsName: "IwrAudio",
          methods: ["enqueue", "stop"],
          tokens: ["AudioTrack", "PERFORMANCE_MODE_LOW_LATENCY", "ENCODING_PCM_16BIT"],
        },
        {
          file: "IwrLanPlugin.kt",
          jsName: "IwrLan",
          methods: ["probe", "sendWakeOnLan"],
          tokens: [
            "MulticastLock", "IWR_DISCOVER_V1", "iwr-discover", "MAGIC_PACKET_BYTES = 102",
            "sendersByFp.getOrPut(fp)", "for (a in hostAddrs) if (a in senders)",
            "for (a in hostAddrs) if (a !in senders)", "privateSubnet(a) !in subnets",
          ],
        },
        {
          file: "IwrSecureStorePlugin.kt",
          jsName: "IwrSecureStore",
          methods: [
            "get",
            "set",
            "delete",
            "getMeta",
            "readAuthenticated",
            "updateAutoUnlock",
            "removeAuthenticated",
            "authenticate",
            "clearAuthSession",
            "getConnPassword",
            "hasConnPassword",
            "setConnPassword",
            "deleteConnPassword",
          ],
          tokens: ["AndroidKeyStore", "AES/GCM/NoPadding", "BiometricPrompt"],
        },
        {
          file: "IwrClipboardPlugin.kt",
          jsName: "IwrClipboard",
          methods: ["readContent", "peekMeta", "writeImage"],
          tokens: ["ClipboardManager", "ClipData.newUri"],
        },
      ];

      expect(Object.keys(ANDROID_PLUGIN_FILES)).toHaveLength(6);
      for (const spec of expectedPluginContracts) {
        const ktPath = join(pkgDir, spec.file);
        expect(existsSync(ktPath)).toBe(true);
        const kt = readFileSync(ktPath, "utf8");
        expect(kt).toContain("package com.iwremote.app");
        expect(kt).toContain(`@CapacitorPlugin(name = "${spec.jsName}")`);
        expect(kt.toLowerCase()).not.toContain("snug");
        for (const method of spec.methods) {
          expect(kt).toMatch(new RegExp(`@PluginMethod[\\s\\S]*?\\bfun\\s+${method}\\s*\\(\\s*call\\s*:\\s*PluginCall\\s*\\)`));
        }
        for (const token of spec.tokens) {
          expect(kt).toContain(token);
        }
      }

      const rootGradle = readFileSync(join(root, "build.gradle"), "utf8");
      expect(rootGradle).toContain("ext.kotlin_version = '1.9.25'");
      expect(rootGradle).toContain('classpath "org.jetbrains.kotlin:kotlin-gradle-plugin:$kotlin_version"');
      expect(rootGradle).not.toContain("'org.jetbrains.kotlin:kotlin-gradle-plugin:$kotlin_version'");

      const secureStoreKt = readFileSync(join(pkgDir, "IwrSecureStorePlugin.kt"), "utf8");
      expect(secureStoreKt).not.toContain(".removeIf");
      expect(secureStoreKt).toContain(".iterator()");

      // Blinky mipmap PNGs generated across all 5 densities & drawable-v24 vector removed
      expect(existsSync(join(v24Dir, "ic_launcher_foreground.xml"))).toBe(false);
      const expectedMipmaps: ReadonlyArray<readonly [string, number, number]> = [
        ["mipmap-mdpi", 48, 108],
        ["mipmap-hdpi", 72, 162],
        ["mipmap-xhdpi", 96, 216],
        ["mipmap-xxhdpi", 144, 324],
        ["mipmap-xxxhdpi", 192, 432],
      ];
      for (const [folder, launcherSize, fgSize] of expectedMipmaps) {
        for (const [file, size] of [
          ["ic_launcher.png", launcherSize],
          ["ic_launcher_round.png", launcherSize],
          ["ic_launcher_foreground.png", fgSize],
        ] as const) {
          const png = readFileSync(join(resDir, folder, file));
          expect(png.subarray(0, 8)).toEqual(Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]));
          expect(png.readUInt32BE(16)).toBe(size);
          expect(png.readUInt32BE(20)).toBe(size);
        }
      }

      // Optional kotlinc check when kotlinc + Android/Capacitor jars exist; skip cleanly if kotlinc is absent.
      const kotlincCheck = spawnSync("kotlinc", ["-version"], { encoding: "utf8" });
      if (!kotlincCheck.error) {
        expect(kotlincCheck.status).toBe(0);
      } else {
        expect((kotlincCheck.error as NodeJS.ErrnoException).code).toBe("ENOENT");
      }

      const second = patchAndroidProject(root);
      expect(second).toEqual({ changed: false, skipped: false });
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  }, 30_000);

  it("CLI exits cleanly with informative message when android/ has not been generated yet", () => {
    const scriptPath = fileURLToPath(new URL("../scripts/patch-android.mjs", import.meta.url));
    const missingDir = resolve(tmpdir(), `iwr-missing-android-${Date.now()}`);
    const res = spawnSync(process.execPath, [scriptPath, missingDir], { encoding: "utf8" });
    expect(res.status).toBe(0);
    expect(res.stdout).toContain("skipped:");
    expect(res.stdout).toContain("cap add android");
  });
});
