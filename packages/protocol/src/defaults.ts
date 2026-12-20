import { DEFAULT_DIRECT_PORT } from "./constants.js";
import type { Permissions } from "./core-api.js";
import type { QualityPreset, QualitySettings } from "./datachannel.js";
import type { Settings } from "./platform.js";

/** Encoder parameters per quality preset. */
export interface PresetParams {
  maxBitrateKbps: number;
  maxFps: number;
  jpegQuality: number;
}

export const QUALITY_PRESETS: Record<Exclude<QualityPreset, "custom">, PresetParams> = {
  smooth: { maxBitrateKbps: 3_000, maxFps: 30, jpegQuality: 45 },
  balanced: { maxBitrateKbps: 8_000, maxFps: 60, jpegQuality: 70 },
  hd: { maxBitrateKbps: 20_000, maxFps: 60, jpegQuality: 88 },
};

export const MIN_CUSTOM_FPS = 15;
export const MAX_CUSTOM_FPS = 144;

export const ULTRA_QUALITY: Readonly<QualitySettings> = {
  preset: "custom",
  bitrateKbps: 100_000,
  fps: 120,
  codec: "auto",
} as const;

export function isUltraQuality(q: QualitySettings): boolean {
  return q.preset === "custom" && q.bitrateKbps === 100_000 && q.fps === 120;
}

/** Resolve any QualitySettings (incl. custom) to concrete encoder params. */
export function resolveQuality(q: QualitySettings): PresetParams {
  if (q.preset === "custom") {
    const kbps = Math.min(100_000, Math.max(1_000, Math.round(q.bitrateKbps ?? 8_000)));
    const jpegQuality =
      kbps <= 25_000
        ? 35 + Math.round(((kbps - 1_000) * 53) / 24_000)
        : 88 + Math.round(((kbps - 25_000) * 7) / 75_000);
    return {
      maxBitrateKbps: kbps,
      maxFps: Math.min(MAX_CUSTOM_FPS, Math.max(MIN_CUSTOM_FPS, q.fps ?? 45)),
      jpegQuality: Math.min(95, Math.max(35, jpegQuality)),
    };
  }
  return QUALITY_PRESETS[q.preset];
}

export const DEFAULT_QUALITY: QualitySettings = { preset: "balanced", codec: "auto" };

export const DEFAULT_PERMISSIONS: Permissions = {
  control: true,
  clipboard: true,
  files: true,
  audio: true,
  terminal: true,
};

export function defaultSettings(
  deviceName: string,
  opts?: { mobile?: boolean; listenPort?: number; lanDiscovery?: boolean },
): Settings {
  return {
    listenPort: opts?.listenPort ?? DEFAULT_DIRECT_PORT,
    lanDiscovery: opts?.lanDiscovery ?? true,
    deviceName,
    language: "zh-CN",
    theme: "light",
    allowIncoming: true,
    acceptMethods: { password: true, approve: true },
    tempPasswordPolicy: "after-session",
    permanentPasswordSet: false,
    defaultPermissions: { ...DEFAULT_PERMISSIONS },
    quality: { ...DEFAULT_QUALITY },
    autoStart: false,
    closeBehavior: "ask",
    shareAudio: true,
    clipboardSync: true,
    autoLockOnDisconnect: "auto",
    privacyCurtainPolicy: "auto",
    allowRemoteUnlock: true,
    requireAuthForSavedPassword: true,
    vddGuideSeen: false,
    vddBannerDismissed: false,
    viewer: {
      scaleMode: "fit",
      showStats: false,
      touchMode: opts?.mobile ? "inertial" : "touchpad",
      keyboardPopupMode: "auto",
      outputScalePermille: 1000,
      shortcutGrabEnabled: true,
    },
  };
}
