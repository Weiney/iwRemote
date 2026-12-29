// Pure idempotent text transforms for AndroidManifest.xml, app/build.gradle, and MainActivity.
import { existsSync, readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";

export class AndroidPatchError extends Error {
  /** @param {string} target @param {string} reason */
  constructor(target, reason) {
    super(`${target}: ${reason}`);
    this.name = "AndroidPatchError";
    this.target = target;
  }
}

export const ANDROID_PACKAGE_PATH = "app/src/main/java/com/iwremote/app";
export const ANDROID_CONFIG_CHANGES =
  "orientation|keyboardHidden|keyboard|screenSize|locale|smallestScreenSize|screenLayout|uiMode|navigation";

export const ANDROID_REQUIRED_PERMISSIONS = Object.freeze([
  "android.permission.INTERNET",
  "android.permission.ACCESS_NETWORK_STATE",
  "android.permission.ACCESS_WIFI_STATE",
  "android.permission.CHANGE_WIFI_MULTICAST_STATE",
  "android.permission.VIBRATE",
  "android.permission.USE_BIOMETRIC",
  "android.permission.CAMERA",
]);

export const ANDROID_PLUGIN_CLASSES = Object.freeze([
  "IwrOrientationPlugin",
  "IwrHapticsPlugin",
  "IwrAudioPlugin",
  "IwrLanPlugin",
  "IwrSecureStorePlugin",
  "IwrClipboardPlugin",
]);

const IWR_INTENT_FILTER_XML = [
  "            <intent-filter>",
  '                <action android:name="android.intent.action.VIEW" />',
  '                <category android:name="android.intent.category.DEFAULT" />',
  '                <category android:name="android.intent.category.BROWSABLE" />',
  '                <data android:scheme="iwr" />',
  "            </intent-filter>",
].join("\n");

/** @returns {string} */
export function readMobileAppVersion() {
  const pkgPath = fileURLToPath(new URL("../package.json", import.meta.url));
  if (existsSync(pkgPath)) {
    const parsed = /** @type {{ version?: unknown }} */ (JSON.parse(readFileSync(pkgPath, "utf8")));
    if (typeof parsed.version === "string" && parsed.version.trim().length > 0) {
      return parsed.version.trim();
    }
  }
  return "3.1.10";
}

/** @param {string} xml @returns {string} */
export function patchAndroidManifest(xml) {
  if (typeof xml !== "string" || !xml.includes("<manifest") || !xml.includes("</manifest>")) {
    throw new AndroidPatchError("AndroidManifest.xml", "no <manifest> root element found");
  }
  let out = xml;
  out = out.replace(
    /^[ \t]*<intent-filter>\s*<action[^>]*\/>\s*(?:<category[^>]*\/>\s*)*<data\b[^>]*\bandroid:scheme\s*=\s*["']snug["'][^>]*\/>\s*<\/intent-filter>\r?\n?/gm,
    "",
  );
  out = out.replace(/^[ \t]*<data\b[^>]*\bandroid:scheme\s*=\s*["']snug["'][^>]*\/>\r?\n?/gm, "");

  const missingPerms = ANDROID_REQUIRED_PERMISSIONS.filter((perm) => {
    const escaped = perm.replaceAll(".", "\\.");
    return !new RegExp(`<uses-permission\\b[^>]*\\bandroid:name\\s*=\\s*["']${escaped}["']`).test(out);
  });
  if (missingPerms.length > 0) {
    const permBlock = missingPerms.map((p) => `    <uses-permission android:name="${p}" />\n`).join("");
    const endIdx = out.lastIndexOf("</manifest>");
    out = `${out.slice(0, endIdx)}${permBlock}${out.slice(endIdx)}`;
  }

  out = out.replace(/<application\b[^>]*>/, (tag) =>
    /\bandroid:usesCleartextTraffic\s*=/.test(tag)
      ? tag.replace(/\bandroid:usesCleartextTraffic\s*=\s*["'][^"']*["']/, 'android:usesCleartextTraffic="true"')
      : `${tag.slice(0, -1)} android:usesCleartextTraffic="true">`,
  );

  out = out.replace(/<activity\b[^>]*>/, (tag) =>
    /\bandroid:configChanges\s*=/.test(tag)
      ? tag.replace(/\bandroid:configChanges\s*=\s*["'][^"']*["']/, `android:configChanges="${ANDROID_CONFIG_CHANGES}"`)
      : `${tag.slice(0, -1)} android:configChanges="${ANDROID_CONFIG_CHANGES}">`,
  );

  if (!/<data\b[^>]*\bandroid:scheme\s*=\s*["']iwr["']/.test(out)) {
    const activityCloseIdx = out.indexOf("</activity>");
    if (activityCloseIdx < 0) throw new AndroidPatchError("AndroidManifest.xml", "no closing </activity> tag found");
    out = `${out.slice(0, activityCloseIdx)}${IWR_INTENT_FILTER_XML}\n        ${out.slice(activityCloseIdx).trimStart()}`;
  }
  return out;
}

/** @param {string} version @returns {number} */
export function computeAndroidVersionCode(version) {
  const m = /^v?(\d+)\.(\d+)(?:\.(\d+))?/.exec(typeof version === "string" ? version.trim() : "");
  if (!m) {
    throw new AndroidPatchError("app/build.gradle", `invalid semantic version "${version}" for versionCode`);
  }
  return Number(m[1]) * 10000 + Number(m[2]) * 100 + Number(m[3] ?? 0);
}

/** @param {string} gradleText @param {string} [version] @returns {string} */
export function patchAndroidBuildGradle(gradleText, version = readMobileAppVersion()) {
  const cleanVersion = typeof version === "string" ? version.trim() : "";
  if (!cleanVersion) throw new AndroidPatchError("app/build.gradle", "version must be a non-empty string");
  if (typeof gradleText !== "string" || (!/\bversionName\b/.test(gradleText) && !/\bdefaultConfig\b/.test(gradleText))) {
    throw new AndroidPatchError("app/build.gradle", "defaultConfig or versionName not found");
  }
  const versionCode = computeAndroidVersionCode(cleanVersion);
  let out = gradleText;
  if (/\bversionCode\s*=/.test(out)) {
    out = out.replace(/(\bversionCode\s*=\s*)\d+/g, `$1${versionCode}`);
  } else if (/\bversionCode\s+\d+/.test(out)) {
    out = out.replace(/(\bversionCode\s+)\d+/g, `$1${versionCode}`);
  } else if (/\bdefaultConfig\s*\{/.test(out)) {
    out = out.replace(/(\bdefaultConfig\s*\{)/, `$1\n        versionCode ${versionCode}`);
  }
  if (/\bversionName\s*=/.test(out)) {
    out = out.replace(/(\bversionName\s*=\s*)(["'])[^"']*\2/g, `$1"${cleanVersion}"`);
  } else if (/\bversionName\s+["']/.test(out)) {
    out = out.replace(/(\bversionName\s+)(["'])[^"']*\2/g, `$1"${cleanVersion}"`);
  } else {
    out = out.replace(/(\bdefaultConfig\s*\{)/, `$1\n        versionName "${cleanVersion}"`);
  }
  if (/apply\s+plugin:\s*["']com\.android\.application["']/.test(out) && !/kotlin-android|org\.jetbrains\.kotlin\.android/.test(out)) {
    out = out.replace(/(apply\s+plugin:\s*["']com\.android\.application["'])/, "$1\napply plugin: 'kotlin-android'");
  }
  if (/\bandroid\s*\{/.test(out)) {
    if (!/\b(?:lint|lintOptions)\s*\{/.test(out)) {
      out = out.replace(
        /(\bandroid\s*\{)/,
        "$1\n    lint {\n        abortOnError false\n        checkReleaseBuilds false\n    }",
      );
    }
    if (!/\bcompileOptions\s*\{/.test(out)) {
      out = out.replace(
        /(\bandroid\s*\{)/,
        "$1\n    compileOptions {\n        sourceCompatibility JavaVersion.VERSION_21\n        targetCompatibility JavaVersion.VERSION_21\n    }",
      );
    }
  }
  if (!/\bjvmToolchain\b/.test(out)) {
    const kotlinBlock = "kotlin {\n    jvmToolchain(21)\n}\n\n";
    if (/^[ \t]*repositories\s*\{/m.test(out)) {
      out = out.replace(/^[ \t]*repositories\s*\{/m, (m) => `${kotlinBlock}${m}`);
    } else if (/^[ \t]*dependencies\s*\{/m.test(out)) {
      out = out.replace(/^[ \t]*dependencies\s*\{/m, (m) => `${kotlinBlock}${m}`);
    } else {
      out = `${out.trimEnd()}\n\n${kotlinBlock}`;
    }
  }
  if (/\bdependencies\s*\{/.test(out)) {
    const deps = [];
    if (!/["']androidx\.core:core:/.test(out)) {
      deps.push('    implementation "androidx.core:core:$androidxCoreVersion"');
    }
    if (!out.includes("androidx.biometric:biometric")) {
      deps.push('    implementation "androidx.biometric:biometric:1.1.0"');
    }
    if (deps.length > 0) {
      out = out.replace(/(\bdependencies\s*\{)/, `$1\n${deps.join("\n")}`);
    }
  }
  return out;
}

/** @param {string} ktSource @returns {string} */
export function patchMainActivityKotlin(ktSource) {
  if (typeof ktSource !== "string" || !/\bclass\s+MainActivity\b/.test(ktSource) || !ktSource.includes("BridgeActivity")) {
    throw new AndroidPatchError("MainActivity", "class MainActivity extending BridgeActivity not found");
  }
  const isJava = /\bclass\s+MainActivity\s+extends\s+BridgeActivity\b/.test(ktSource);
  const semi = isJava ? ";" : "";
  const refSuffix = isJava ? ".class" : "::class.java";
  let out = ktSource;

  if (!/^\s*import\s+android\.os\.Bundle\b/m.test(out)) {
    out = /^\s*package\s+[^\r\n]+/m.test(out)
      ? out.replace(/^(\s*package\s+[^\r\n]+)/m, `$1\n\nimport android.os.Bundle${semi}`)
      : `import android.os.Bundle${semi}\n${out}`;
  }

  if (!/\bsuper\.onCreate\s*\(\s*savedInstanceState\s*\)/.test(out)) {
    const onCreateBody = isJava
      ? [
          "    @Override",
          "    public void onCreate(Bundle savedInstanceState) {",
          ...ANDROID_PLUGIN_CLASSES.map((cls) => `        registerPlugin(${cls}.class);`),
          "        super.onCreate(savedInstanceState);",
          "    }",
        ].join("\n")
      : [
          "    override fun onCreate(savedInstanceState: Bundle?) {",
          ...ANDROID_PLUGIN_CLASSES.map((cls) => `        registerPlugin(${cls}::class.java)`),
          "        super.onCreate(savedInstanceState)",
          "    }",
        ].join("\n");

    if (/\bBridgeActivity(?:\(\))?\s*\{\s*\}/.test(out)) {
      return out.replace(/(\bBridgeActivity(?:\(\))?\s*)\{\s*\}/, `$1{\n${onCreateBody}\n}`);
    }
    if (!isJava && /\bclass\s+MainActivity\s*:\s*BridgeActivity\(\)\s*$/m.test(out)) {
      return out.replace(/(\bclass\s+MainActivity\s*:\s*BridgeActivity\(\))/, `$1 {\n${onCreateBody}\n}`);
    }
    const lastBrace = out.lastIndexOf("}");
    if (lastBrace < 0) throw new AndroidPatchError("MainActivity", "missing closing brace");
    return `${out.slice(0, lastBrace)}${onCreateBody}\n${out.slice(lastBrace)}`;
  }

  const missing = ANDROID_PLUGIN_CLASSES.filter(
    (cls) => !new RegExp(`\\bregisterPlugin\\s*\\(\\s*${cls}(?:::class\\.java|\\.class)\\s*\\)`).test(out),
  );
  if (missing.length > 0) {
    out = out.replace(/^([ \t]*)(super\.onCreate\s*\(\s*savedInstanceState\s*\))/m, (_m, indent, superCall) => {
      const lines = missing.map((cls) => `${indent}registerPlugin(${cls}${refSuffix})${semi}`).join("\n");
      return `${lines}\n${indent}${superCall}`;
    });
  }
  return out;
}
