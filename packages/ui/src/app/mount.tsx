/**
 * Public entry of the UI shell: renders the whole app (providers, theme, hash router) into `root`.
 * Routes: #/ home, #/devices, #/settings, #/view/:sessionId (viewer, chrome-less),
 * #/approve/:sessionId (desktop approval window), #/control-bar (desktop control-bar window).
 */
import { createRoot } from "react-dom/client";
import type { PlatformAdapter } from "@iwr/protocol";
import { createControllerPeer } from "@iwr/core";
import type { PeerFactory } from "../shared/context";
import { App } from "./App";

export interface MountOptions {
  /** Override how the viewer creates ControllerPeers (dev/tests). */
  peerFactory?: PeerFactory;
}

/** Returns an unmount function. */
export function mountIwrApp(root: HTMLElement, adapter: PlatformAdapter, opts: MountOptions = {}): () => void {
  // No <StrictMode>: its double-invoked effects would consume one-shot APIs such as takeViewerParams twice in dev.
  const reactRoot = createRoot(root);
  reactRoot.render(<App adapter={adapter} peerFactory={opts.peerFactory ?? createControllerPeer} />);
  return () => reactRoot.unmount();
}
