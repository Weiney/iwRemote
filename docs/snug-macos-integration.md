# Cooperating with `zephyr4123/snug` on macOS

**iwRemote** is a standalone serverless direct P2P remote desktop (`iwr://` deep links only; it intentionally never registers or hijacks `snug://`). When you remote into a **macOS** host that also runs the third-party companion utility **[`zephyr4123/snug`](https://github.com/zephyr4123/snug)**, `iwRemote` automatically cooperates with Snug across input attribution, virtual display hot-plugging, and local observation state.

---

## 1. `CGEventSource` PID Attribution, Retina Mapping & 1:1 Direct Touch

1. **Process-Attributed `CGEvent` Injection (`executableName: "iwRemote"`):**
   - On macOS, `iwRemote` posts synthesized pointer, scroll, and keyboard events with a dedicated `CGEventSource` attributed to the running `iwRemote` host process (`hostPid`, `executableName: "iwRemote"`).
   - This lets Snug reliably distinguish remote input injected by `iwRemote` from local physical trackpad/mouse/keyboard activity.
2. **Retina Logical-Point Coordinate Mapping:**
   - CoreGraphics capture operates on physical framebuffer pixels (`CGDisplayPixelsWide` × `CGDisplayPixelsHigh`), while `CGEvent` pointer locations use global **logical points** (`CGDisplayBounds`).
   - `iwRemote` maps normalized `[0..1]` controller coordinates into each display's logical point origin and size (`width / scaleFactor`, `height / scaleFactor`), ensuring exact cursor hit-testing across Retina HiDPI displays and negative-origin secondary monitors.
3. **Automatic 1:1 Direct Touch (`"touch"`) on Mobile:**
   - When the macOS host detects an active Snug companion / virtual display, it advertises `capabilities.snugCompanion: true` inside `host-info` (`CHAN_CONTROL`, `0x01`).
   - On mobile / touch controllers (`@iwr/mobile` and coarse-pointer web sessions), detecting `snugCompanion: true` automatically switches the active session touch mode to **1:1 Direct Touch (`"touch"`)** so taps, drags, and gestures land directly on Snug-arranged macOS UI elements without cursor offset. Users can still manually switch back to `"inertial"` or `"touchpad"` at any time from the viewer toolbar or Settings.

---

## 2. Real-Time `CGVirtualDisplay` Discovery, 500 ms Hot-Plug & `ClientViewport` Reporting

1. **500 ms Hot-Plug Discovery & Auto-Attach:**
   - During active sessions on macOS, the host continuously observes the CoreGraphics active display list on a **500 ms** polling interval.
   - As soon as Snug creates or resizes a `CGVirtualDisplay` (or another external virtual display attaches/detaches), `iwRemote` updates `displays[]`, pushes a `display-changed` event to the controller, and automatically attaches to the newly plugged virtual display when the session requested an adaptive virtual screen — never altering the physical primary monitor.
2. **`ClientViewport` (`client-viewport`) Reporting:**
   - Controllers implement `IControllerPeer.reportViewport({ width, height, scaleFactor })`, sending `{"t":"client-viewport","width":...,"height":...,"scaleFactor":...}` over `CHAN_CONTROL` (`0x01`) on connect and whenever the viewport resizes or rotates between portrait and landscape.
   - The macOS host stores each connected controller's live viewport metadata and writes it into `snug-observation.json`, enabling Snug to size or select a matching `CGVirtualDisplay` with zero letterboxing.

---

## 3. Local `snug-observation.json` State File (`RemoteObservation` Schema)

To let Snug observe live `iwRemote` remote sessions without requiring network polling or private IPC, the macOS host atomically writes a JSON snapshot whenever sessions authenticate, switch displays, update viewport dimensions, or disconnect.

- **Default Path (macOS):** `~/Library/Application Support/iwRemote/snug-observation.json`
- **Environment Override:** `IWR_SNUG_STATE_PATH` (absolute file path; useful for custom sandboxes or integration tests)

### Schema Mapping to Snug `RemoteObservation`

```json
{
  "schemaVersion": 1,
  "present": true,
  "hostPid": 48210,
  "executableName": "iwRemote",
  "bundleIds": ["com.iwremote.desktop", "com.iwremote.client"],
  "streamedDisplay": 69733382,
  "activeDisplayId": "cg-69733382",
  "controllers": [
    {
      "sessionId": "sess-9a8b7c6d",
      "clientId": "ctl-01234567",
      "name": "iwRemote iOS",
      "platform": "ios",
      "remoteAddr": "192.168.1.42:54312",
      "mode": "control",
      "viewport": {
        "width": 393,
        "height": 852,
        "scaleFactor": 3.0
      }
    }
  ],
  "updatedAtMs": 1733290000000
}
```

| Field | Type | Description |
|---|---|---|
| `schemaVersion` | `number` | Snapshot format version (currently `1`) |
| `present` | `boolean` | `true` while at least one authenticated remote controller session is active; `false` when idle or on clean host shutdown |
| `hostPid` | `number` | OS PID of the running `iwRemote` host process (matches `CGEventSource` event attribution) |
| `executableName` | `string` | Host executable name (`"iwRemote"`) for Snug process matching |
| `bundleIds` | `string[]` | macOS bundle identifiers associated with `iwRemote` (`["com.iwremote.desktop", "com.iwremote.client"]`) |
| `streamedDisplay` | `number \| null` | Numeric `CGDirectDisplayID` parsed from `activeDisplayId` (`cg-<id>`), or `null` when idle or non-CoreGraphics |
| `activeDisplayId` | `string \| null` | Internal `iwRemote` display identifier (e.g., `"cg-69733382"`), or `null` when `present` is `false` |
| `controllers` | `array` | List of active authenticated controllers (`sessionId`, `clientId`, `name`, `platform`, `remoteAddr`, `mode`, and optional latest `viewport` from `client-viewport`) |
| `updatedAtMs` | `number` | Unix epoch timestamp in milliseconds of the atomic snapshot write |

When all remote sessions disconnect or `iwRemote` exits cleanly, the host atomically writes `"present": false`, `"streamedDisplay": null`, `"activeDisplayId": null`, and `"controllers": []` so Snug can immediately restore normal local macOS desktop behavior. For automated tests on non-macOS hosts, `IWR_FAKE_SNUG_COMPANION=1` simulates Snug companion presence alongside `IWR_SNUG_STATE_PATH`.
