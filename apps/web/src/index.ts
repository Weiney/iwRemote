export {
  createBrowserAdapter,
  blobDownload,
  STORAGE_KEYS,
  type BrowserAdapter,
  type BrowserAdapterOptions,
} from "./browser-adapter";
export {
  createNativeDesktopAdapter,
  type NativeBridge,
  type NativeBridgeEvent,
  type NativeBootInfo,
  type NativeDesktopAdapter,
  type NativeDesktopAdapterOptions,
} from "./native-adapter";
export {
  localStorageKV,
  normalizeOutputScalePermille,
  normalizePersistedViewer,
  normalizeTouchMode,
  type KeyValueStorage,
} from "./storage";
export {
  decodeClipboardDataUrlOrBase64,
  decodeClipboardImageBase64,
  isClipboardImageMime,
  parseNativeClipboardResult,
  readNavigatorClipboardContent,
  readTestClipboardHook,
  writeNavigatorClipboardImage,
  type NativeClipboardParseResult,
  type TestClipboardHookResult,
} from "./clipboard";
export {
  EMPTY_PERIPHERAL_STATE,
  normalizePeripheralState,
  readDomPeripheralState,
  subscribeDomPeripheralState,
} from "./peripherals";
