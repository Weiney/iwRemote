import { useCallback, useEffect, useRef, useState, type ChangeEvent } from "react";
import { Camera, ClipboardPaste, ImageUp } from "lucide-react";
import { useAdapter } from "../../../shared/context";
import { useT } from "../../../shared/i18n";
import { ModalPresence } from "../../../shared/primitives";
import { Dialog } from "../../components";

export interface QrScannerModalProps {
  open: boolean;
  onClose(): void;
  onDetected(rawText: string): void;
}

interface DetectedBarcodeLike {
  rawValue?: string;
}

interface BarcodeDetectorLike {
  detect(source: ImageBitmapSource): Promise<DetectedBarcodeLike[]>;
}

type BarcodeDetectorCtor = new (options?: { formats?: string[] }) => BarcodeDetectorLike;

function getBarcodeDetectorCtor(): BarcodeDetectorCtor | undefined {
  return (globalThis as { BarcodeDetector?: BarcodeDetectorCtor }).BarcodeDetector;
}

type CameraState = "starting" | "active" | "unsupported-live" | "denied" | "unavailable";

function isPermissionError(err: unknown): boolean {
  if (!err || typeof err !== "object") return false;
  const name = "name" in err ? String((err as { name?: unknown }).name ?? "") : "";
  if (name === "NotAllowedError" || name === "PermissionDeniedError") return true;
  const message = "message" in err ? String((err as { message?: unknown }).message ?? "") : "";
  return /permission|denied|notallowed/i.test(message);
}

/**
 * Web / Safari fallback QR scanner modal supporting live camera stream (`BarcodeDetector`),
 * photo/screenshot upload, and 1-tap clipboard link paste.
 */
export function QrScannerModal({ open, onClose, onDetected }: QrScannerModalProps) {
  const adapter = useAdapter();
  const t = useT();
  const videoRef = useRef<HTMLVideoElement | null>(null);
  const fileInputRef = useRef<HTMLInputElement | null>(null);
  const streamRef = useRef<MediaStream | null>(null);
  const detectedRef = useRef(false);
  const onDetectedRef = useRef(onDetected);
  onDetectedRef.current = onDetected;

  const [cameraState, setCameraState] = useState<CameraState>("starting");
  const [feedback, setFeedback] = useState<string | null>(null);

  const stopCamera = useCallback(() => {
    const stream = streamRef.current;
    if (stream) {
      for (const track of stream.getTracks()) {
        try {
          track.stop();
        } catch {
          // ignore track stop errors
        }
      }
      streamRef.current = null;
    }
    if (videoRef.current) {
      videoRef.current.srcObject = null;
    }
  }, []);

  useEffect(() => {
    if (!open) {
      stopCamera();
      return;
    }

    let alive = true;
    let intervalId: number | null = null;
    let detecting = false;
    detectedRef.current = false;
    setFeedback(null);

    const getUserMedia = navigator.mediaDevices?.getUserMedia?.bind(navigator.mediaDevices);
    if (!getUserMedia) {
      setCameraState("unavailable");
      return () => {
        alive = false;
        stopCamera();
      };
    }

    setCameraState("starting");

    void getUserMedia({
      video: {
        facingMode: { ideal: "environment" },
        width: { ideal: 1280 },
        height: { ideal: 720 },
      },
      audio: false,
    })
      .then((stream) => {
        if (!alive) {
          for (const track of stream.getTracks()) {
            try {
              track.stop();
            } catch {
              // ignore
            }
          }
          return;
        }

        streamRef.current = stream;
        const videoEl = videoRef.current;
        if (videoEl) {
          try {
            videoEl.srcObject = stream;
            const playRes = videoEl.play?.();
            if (playRes && typeof playRes.catch === "function") {
              void playRes.catch(() => {});
            }
          } catch {
            // Ignore synchronous play/srcObject quirks (e.g. JSDOM or autoplay restrictions)
          }
        }

        const DetectorCtor = getBarcodeDetectorCtor();
        if (!DetectorCtor) {
          setCameraState("unsupported-live");
          return;
        }

        setCameraState("active");
        const detector = new DetectorCtor({ formats: ["qr_code"] });
        intervalId = window.setInterval(() => {
          const targetVideo = videoRef.current;
          if (!alive || detectedRef.current || detecting || !targetVideo) return;
          detecting = true;
          void detector
            .detect(targetVideo)
            .then((codes) => {
              if (!alive || detectedRef.current) return;
              const hit = codes.find((c) => typeof c.rawValue === "string" && c.rawValue.trim().length > 0);
              if (hit?.rawValue) {
                detectedRef.current = true;
                if (intervalId !== null) {
                  window.clearInterval(intervalId);
                  intervalId = null;
                }
                stopCamera();
                onDetectedRef.current(hit.rawValue.trim());
              }
            })
            .catch(() => {
              // Ignore transient frame decode errors while video stream warms up
            })
            .finally(() => {
              detecting = false;
            });
        }, 140);
      })
      .catch((err: unknown) => {
        if (!alive) return;
        setCameraState(isPermissionError(err) ? "denied" : "unavailable");
      });

    return () => {
      alive = false;
      if (intervalId !== null) {
        window.clearInterval(intervalId);
      }
      stopCamera();
    };
  }, [open, stopCamera]);

  const handleClose = useCallback(() => {
    stopCamera();
    onClose();
  }, [onClose, stopCamera]);

  const handleFileChange = async (e: ChangeEvent<HTMLInputElement>) => {
    const file = e.target.files?.[0];
    e.target.value = "";
    if (!file) return;

    setFeedback(null);
    const DetectorCtor = getBarcodeDetectorCtor();
    if (!DetectorCtor) {
      setFeedback(t("app.qrScanner.photoUnsupported"));
      return;
    }

    let bitmap: ImageBitmap | null = null;
    let objectUrl: string | null = null;
    try {
      const detector = new DetectorCtor({ formats: ["qr_code"] });
      let source: ImageBitmapSource;
      if (typeof createImageBitmap === "function") {
        bitmap = await createImageBitmap(file);
        source = bitmap;
      } else {
        objectUrl = URL.createObjectURL(file);
        const img = new Image();
        await new Promise<void>((resolve, reject) => {
          img.onload = () => resolve();
          img.onerror = () => reject(new Error("image load failed"));
          img.src = objectUrl!;
        });
        source = img;
      }
      const codes = await detector.detect(source);
      const hit = codes.find((c) => typeof c.rawValue === "string" && c.rawValue.trim().length > 0);
      if (hit?.rawValue) {
        detectedRef.current = true;
        stopCamera();
        onDetectedRef.current(hit.rawValue.trim());
        return;
      }
      setFeedback(t("app.qrScanner.photoNotFound"));
    } catch {
      setFeedback(t("app.qrScanner.photoNotFound"));
    } finally {
      bitmap?.close?.();
      if (objectUrl) URL.revokeObjectURL(objectUrl);
    }
  };

  const handlePasteClipboard = async () => {
    setFeedback(null);
    try {
      const raw = await adapter.readClipboard();
      const trimmed = raw.trim();
      if (!trimmed) {
        setFeedback(t("app.qrScanner.clipboardEmpty"));
        return;
      }
      detectedRef.current = true;
      stopCamera();
      onDetectedRef.current(trimmed);
    } catch {
      setFeedback(t("app.qrScanner.clipboardEmpty"));
    }
  };

  const statusText = (() => {
    switch (cameraState) {
      case "starting":
        return t("app.qrScanner.starting");
      case "active":
        return t("app.qrScanner.scanning");
      case "unsupported-live":
        return t("app.qrScanner.liveUnsupported");
      case "denied":
        return t("app.qrScanner.cameraDenied");
      case "unavailable":
        return t("app.qrScanner.cameraUnavailable");
    }
  })();

  const showLiveVideo = cameraState === "active" || cameraState === "unsupported-live";

  return (
    <ModalPresence open={open}>
      <Dialog
        title={t("app.qrScanner.title")}
        subtitle={t("app.qrScanner.subtitle")}
        width={420}
        onClose={handleClose}
      >
        <div className="iwr-qr-scanner">
          <div className="iwr-qr-scanner__viewport">
            <video
              ref={videoRef}
              playsInline
              muted
              autoPlay
              className={
                showLiveVideo
                  ? "iwr-qr-scanner__video"
                  : "iwr-qr-scanner__video iwr-qr-scanner__video--hidden"
              }
            />
            <div className="iwr-qr-scanner__reticle" aria-hidden="true">
              <span className="iwr-qr-scanner__corner iwr-qr-scanner__corner--tl" />
              <span className="iwr-qr-scanner__corner iwr-qr-scanner__corner--tr" />
              <span className="iwr-qr-scanner__corner iwr-qr-scanner__corner--bl" />
              <span className="iwr-qr-scanner__corner iwr-qr-scanner__corner--br" />
            </div>
            {showLiveVideo ? (
              <div className="iwr-qr-scanner__status-pill" role="status">
                {statusText}
              </div>
            ) : (
              <div className="iwr-qr-scanner__placeholder" role="status">
                <Camera size={26} aria-hidden />
                <p className="iwr-qr-scanner__status-text">{statusText}</p>
              </div>
            )}
          </div>

          {feedback ? (
            <div className="iwr-banner iwr-banner--warning iwr-qr-scanner__feedback" role="alert">
              {feedback}
            </div>
          ) : null}

          <input
            ref={fileInputRef}
            type="file"
            accept="image/*"
            className="iwr-sr-only"
            data-testid="qr-photo-input"
            onChange={(e) => void handleFileChange(e)}
          />

          <div className="iwr-qr-scanner__actions">
            <button type="button" className="iwr-btn" onClick={() => fileInputRef.current?.click()}>
              <ImageUp size={15} aria-hidden />
              <span>{t("app.qrScanner.pickPhoto")}</span>
            </button>
            <button type="button" className="iwr-btn iwr-btn--primary" onClick={() => void handlePasteClipboard()}>
              <ClipboardPaste size={15} aria-hidden />
              <span>{t("app.qrScanner.pasteClipboard")}</span>
            </button>
          </div>
        </div>
      </Dialog>
    </ModalPresence>
  );
}
