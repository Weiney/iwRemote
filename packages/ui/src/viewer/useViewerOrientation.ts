import { useCallback, useEffect, useRef, useState } from "react";
import type { PlatformAdapter, SessionMode } from "@iwr/protocol";
import { isIPadDevice } from "./device";

function readWindowLandscape(): boolean {
  if (typeof window === "undefined") return false;
  return window.innerWidth > window.innerHeight;
}

export interface ViewerOrientationOptions {
  readonly adapter: PlatformAdapter;
  readonly loading: boolean;
  readonly mode: SessionMode | undefined;
  readonly isClosed: boolean;
  readonly active?: boolean;
}

export function useViewerOrientation({
  adapter,
  loading,
  mode,
  isClosed,
  active = true,
}: ViewerOrientationOptions): {
  readonly isLandscape: boolean;
  readonly toggleOrientation: () => void;
} {
  const isPhone = adapter.kind === "mobile" && !isIPadDevice();
  const [isLandscape, setIsLandscape] = useState<boolean>(() => (isPhone ? false : readWindowLandscape()));
  const isLandscapeRef = useRef(isLandscape);
  isLandscapeRef.current = isLandscape;
  const activeRef = useRef(active);
  activeRef.current = active;

  useEffect(() => {
    if (isPhone || !active) return;
    const syncLandscape = () => {
      setIsLandscape(readWindowLandscape());
    };
    syncLandscape();
    window.addEventListener("resize", syncLandscape);
    window.addEventListener("orientationchange", syncLandscape);
    return () => {
      window.removeEventListener("resize", syncLandscape);
      window.removeEventListener("orientationchange", syncLandscape);
    };
  }, [active, isPhone]);

  useEffect(() => {
    if (!active || loading) return;
    if (!mode || mode === "file" || isClosed) {
      void adapter.setScreenOrientation?.("portrait");
      return;
    }
    if (isPhone) {
      void adapter.setScreenOrientation?.(isLandscapeRef.current ? "landscape" : "portrait");
      return;
    }
    void adapter.setScreenOrientation?.("auto");
  }, [active, adapter, isClosed, isPhone, loading, mode]);

  useEffect(() => {
    return () => {
      if (activeRef.current) {
        void adapter.setScreenOrientation?.("portrait");
      }
    };
  }, [adapter]);

  const toggleOrientation = useCallback(() => {
    setIsLandscape((prev) => {
      const next = !prev;
      isLandscapeRef.current = next;
      if (activeRef.current) {
        void adapter.setScreenOrientation?.(next ? "landscape" : "portrait");
      }
      return next;
    });
  }, [adapter]);

  return { isLandscape, toggleOrientation };
}
