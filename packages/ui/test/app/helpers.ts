import { act } from "@testing-library/react";
import type { PlatformAdapter } from "@iwr/protocol";
import { mountIwrApp, type MountOptions } from "../../src/app/mount";

const cleanups: (() => void)[] = [];

/** Mounts the whole app (the real mountIwrApp) at `hash` and waits for the first render. */
export async function renderApp(adapter: PlatformAdapter, hash = "#/", opts?: MountOptions): Promise<void> {
  window.location.hash = hash;
  const root = document.createElement("div");
  document.body.appendChild(root);
  let unmount: () => void = () => {};
  await act(async () => {
    unmount = mountIwrApp(root, adapter, opts);
  });
  cleanups.push(() => {
    act(() => unmount());
    root.remove();
  });
}

export function cleanupApp(): void {
  for (const fn of cleanups.splice(0)) fn();
  window.location.hash = "";
  document.documentElement.removeAttribute("data-theme");
}
