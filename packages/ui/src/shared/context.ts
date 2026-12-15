import { createContext, useContext } from "react";
import type { ControllerPeerOptions, IControllerPeer, PlatformAdapter } from "@iwr/protocol";
import { createControllerPeer } from "@iwr/core";

/** Provided once at the root by mountIwrApp. */
export const AdapterContext = createContext<PlatformAdapter | null>(null);

export function useAdapter(): PlatformAdapter {
  const a = useContext(AdapterContext);
  if (!a) throw new Error("AdapterContext missing: render inside mountIwrApp / <AdapterContext.Provider>");
  return a;
}

export type PeerFactory = (opts: ControllerPeerOptions) => IControllerPeer;

/** The viewer creates its ControllerPeer through this (tests/dev inject a fake). */
export const PeerFactoryContext = createContext<PeerFactory>(createControllerPeer);

export function usePeerFactory(): PeerFactory {
  return useContext(PeerFactoryContext);
}
