import { afterEach, describe, expect, it, vi } from "vitest";
import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { createMockAdapter } from "../../src/dev/mock-adapter";
import { cleanupApp, renderApp } from "./helpers";

const originalMediaDevices = Object.getOwnPropertyDescriptor(navigator, "mediaDevices");
const originalBarcodeDetector = (globalThis as { BarcodeDetector?: unknown }).BarcodeDetector;
const originalCreateImageBitmap = (globalThis as { createImageBitmap?: unknown }).createImageBitmap;

function restoreGlobals() {
  if (originalMediaDevices) {
    Object.defineProperty(navigator, "mediaDevices", originalMediaDevices);
  } else {
    delete (navigator as { mediaDevices?: unknown }).mediaDevices;
  }

  if (originalBarcodeDetector === undefined) {
    delete (globalThis as { BarcodeDetector?: unknown }).BarcodeDetector;
  } else {
    (globalThis as { BarcodeDetector?: unknown }).BarcodeDetector = originalBarcodeDetector;
  }

  if (originalCreateImageBitmap === undefined) {
    delete (globalThis as { createImageBitmap?: unknown }).createImageBitmap;
  } else {
    (globalThis as { createImageBitmap?: unknown }).createImageBitmap = originalCreateImageBitmap;
  }
}

afterEach(() => {
  restoreGlobals();
  cleanupApp();
});

describe("QR Scanner & One-Tap Scan-to-Connect", () => {
  it("invokes adapter.scanQrCode on mobile hero tap, parses iwr:// link, and immediately calls openViewer with all parameters", async () => {
    const user = userEvent.setup();
    const a = createMockAdapter({ kind: "mobile", canHost: false });
    a.mock.setQrScanResult({
      text: "iwr://connect?addr=192.168.6.164:21120&alt=100.88.1.2:21120&fp=0123456789abcdef&pwd=654321&vd=phone",
    });

    await renderApp(a);
    const heroBtn = await screen.findByTestId("mobile-scan-hero");
    expect(heroBtn).toHaveTextContent("扫码一键连电脑");

    await user.click(heroBtn);

    expect(a.mock.scanQrCodeCalls).toBe(1);
    await waitFor(() => expect(a.mock.viewerOpened).toHaveLength(1));
    expect(a.mock.viewerOpened[0]).toMatchObject({
      addr: "192.168.6.164:21120",
      altAddrs: ["100.88.1.2:21120"],
      expectedFingerprint: "0123456789abcdef",
      mode: "control",
      password: "654321",
      virtualDisplay: "phone",
    });
  });

  it("handles { cancelled: true } cleanly without error alerts or navigation", async () => {
    const user = userEvent.setup();
    const a = createMockAdapter({ kind: "mobile", canHost: false });
    a.mock.setQrScanResult({ cancelled: true });

    await renderApp(a);
    await user.click(await screen.findByTestId("mobile-scan-hero"));

    expect(a.mock.scanQrCodeCalls).toBe(1);
    expect(a.mock.viewerOpened).toHaveLength(0);
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });

  it("renders user-facing alerts for camera_permission_denied, qr_not_found, and invalid QR text, and clears on typing", async () => {
    const user = userEvent.setup();
    const a = createMockAdapter({ kind: "mobile", canHost: false });
    a.mock.setQrScanResult({ error: "camera_permission_denied" });

    await renderApp(a);
    await user.click(await screen.findByTestId("mobile-scan-hero"));

    expect(await screen.findByRole("alert")).toHaveTextContent("未获得相机权限");
    expect(a.mock.viewerOpened).toHaveLength(0);

    a.mock.setQrScanResult({ error: "qr_not_found" });
    await user.click(screen.getByTestId("mobile-scan-hero"));
    expect(await screen.findByRole("alert")).toHaveTextContent("未在画面或图片中识别到二维码");

    a.mock.setQrScanResult({ text: "hello world" });
    await user.click(screen.getByTestId("mobile-scan-hero"));
    expect(await screen.findByRole("alert")).toHaveTextContent("未识别到有效的 iwRemote 连接地址或邀请链接");

    // Typing in target address clears the scan alert
    await user.type(screen.getByLabelText("目标地址"), "192.168.1.50");
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });

  it("fills target address and focuses password when scanning a bare host:port QR", async () => {
    const user = userEvent.setup();
    const a = createMockAdapter({ kind: "mobile", canHost: false });
    a.mock.setQrScanResult({ text: "192.168.6.164:21120" });

    await renderApp(a);
    await user.click(await screen.findByTestId("mobile-scan-hero"));

    await waitFor(() => expect(screen.getByLabelText("目标地址")).toHaveValue("192.168.6.164:21120"));
    expect(screen.getByLabelText("连接密码")).toHaveFocus();
    expect(a.mock.viewerOpened).toHaveLength(0);
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });

  it("opens QrScannerModal on Web / Safari when scanQrCode is undefined, detects via BarcodeDetector, auto-connects, and stops MediaStream tracks", async () => {
    const user = userEvent.setup();
    const trackStop = vi.fn();
    const fakeStream = {
      getTracks: () => [{ stop: trackStop }],
    } as unknown as MediaStream;
    const getUserMedia = vi.fn().mockResolvedValue(fakeStream);
    Object.defineProperty(navigator, "mediaDevices", {
      configurable: true,
      value: { getUserMedia },
    });

    const detect = vi.fn().mockResolvedValue([
      {
        rawValue:
          "iwr://connect?addr=192.168.6.164:21120&alt=100.88.1.2:21120&fp=0123456789abcdef&pwd=654321&vd=phone",
      },
    ]);
    (globalThis as { BarcodeDetector?: unknown }).BarcodeDetector = class MockBarcodeDetector {
      detect = detect;
    };

    const a = createMockAdapter({ kind: "mobile", canHost: false });
    await renderApp(a);

    await user.click(await screen.findByTestId("mobile-scan-hero"));
    expect(await screen.findByRole("dialog", { name: "扫描二维码" })).toBeInTheDocument();
    expect(getUserMedia).toHaveBeenCalledWith({
      video: { facingMode: { ideal: "environment" }, width: { ideal: 1280 }, height: { ideal: 720 } },
      audio: false,
    });

    await waitFor(() => expect(a.mock.viewerOpened).toHaveLength(1), { timeout: 1500 });
    expect(detect).toHaveBeenCalled();
    expect(trackStop).toHaveBeenCalled();
    expect(a.mock.viewerOpened[0]).toMatchObject({
      addr: "192.168.6.164:21120",
      altAddrs: ["100.88.1.2:21120"],
      expectedFingerprint: "0123456789abcdef",
      password: "654321",
      virtualDisplay: "phone",
    });
  });

  it("supports Web command-bar scan button, clipboard auto-connect, and stops MediaStream tracks on Escape", async () => {
    const user = userEvent.setup();
    const trackStop = vi.fn();
    const fakeStream = {
      getTracks: () => [{ stop: trackStop }],
    } as unknown as MediaStream;
    Object.defineProperty(navigator, "mediaDevices", {
      configurable: true,
      value: { getUserMedia: vi.fn().mockResolvedValue(fakeStream) },
    });
    delete (globalThis as { BarcodeDetector?: unknown }).BarcodeDetector;

    const a = createMockAdapter({ kind: "web", canHost: false });
    await renderApp(a);

    // Web renders compact scan icon button in command bar
    await user.click(await screen.findByRole("button", { name: "扫码连接" }));
    const dialog = await screen.findByRole("dialog", { name: "扫描二维码" });

    // Live unsupported tip is shown when BarcodeDetector is missing
    expect(
      within(dialog).getByText("当前浏览器内核不支持实时视频流解码，请使用下方「相册选图」或在 iOS 客户端内使用原生扫码"),
    ).toBeInTheDocument();

    // Empty clipboard shows inline feedback without closing modal
    await user.click(within(dialog).getByRole("button", { name: "粘贴剪贴板链接" }));
    expect(await within(dialog).findByRole("alert")).toHaveTextContent("剪贴板暂无连接链接");

    // Picking a photo without BarcodeDetector shows inline unsupported feedback
    const fileInput = within(dialog).getByTestId("qr-photo-input") as HTMLInputElement;
    const imgFile = new File(["fake"], "qr.png", { type: "image/png" });
    fireEvent.change(fileInput, { target: { files: [imgFile] } });
    expect(await within(dialog).findByRole("alert")).toHaveTextContent(
      "当前浏览器不支持离线图片解码，请在 iOS App 内使用相册识码或粘贴连接链接",
    );

    // Escape closes modal and stops active camera stream tracks
    fireEvent.keyDown(window, { key: "Escape" });
    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
    expect(trackStop).toHaveBeenCalled();

    // Re-open with clipboard link and auto-connect
    a.mock.clipboard = "iwr://connect?addr=10.0.0.55:21120&pwd=web777&vd=tablet";
    await user.click(screen.getByRole("button", { name: "扫码连接" }));
    const dialog2 = await screen.findByRole("dialog", { name: "扫描二维码" });
    await user.click(within(dialog2).getByRole("button", { name: "粘贴剪贴板链接" }));

    await waitFor(() => expect(a.mock.viewerOpened).toHaveLength(1));
    expect(a.mock.viewerOpened[0]).toMatchObject({
      addr: "10.0.0.55:21120",
      password: "web777",
      virtualDisplay: "tablet",
    });
  });

  it("handles camera permission denial gracefully in QrScannerModal and decodes uploaded photo via BarcodeDetector", async () => {
    const user = userEvent.setup();
    const deniedErr = new DOMException("Permission denied", "NotAllowedError");
    Object.defineProperty(navigator, "mediaDevices", {
      configurable: true,
      value: { getUserMedia: vi.fn().mockRejectedValue(deniedErr) },
    });

    const bitmapClose = vi.fn();
    (globalThis as { createImageBitmap?: unknown }).createImageBitmap = vi.fn().mockResolvedValue({
      close: bitmapClose,
    });
    const detect = vi
      .fn()
      .mockResolvedValueOnce([])
      .mockResolvedValueOnce([{ rawValue: "iwr://connect?addr=192.168.1.44:21120&pwd=img999" }]);
    (globalThis as { BarcodeDetector?: unknown }).BarcodeDetector = class MockBarcodeDetector {
      detect = detect;
    };

    const a = createMockAdapter({ kind: "web", canHost: false });
    await renderApp(a);

    await user.click(await screen.findByRole("button", { name: "扫码连接" }));
    const dialog = await screen.findByRole("dialog", { name: "扫描二维码" });

    expect(await within(dialog).findByText(/相机权限未开启/)).toBeInTheDocument();

    const fileInput = within(dialog).getByTestId("qr-photo-input") as HTMLInputElement;
    fireEvent.change(fileInput, {
      target: { files: [new File(["no-qr"], "blank.png", { type: "image/png" })] },
    });
    expect(await within(dialog).findByRole("alert")).toHaveTextContent("未在图片中识别到二维码");
    expect(bitmapClose).toHaveBeenCalledTimes(1);

    fireEvent.change(fileInput, {
      target: { files: [new File(["qr"], "code.png", { type: "image/png" })] },
    });
    await waitFor(() => expect(a.mock.viewerOpened).toHaveLength(1));
    expect(a.mock.viewerOpened[0]).toMatchObject({
      addr: "192.168.1.44:21120",
      password: "img999",
    });
    expect(bitmapClose).toHaveBeenCalledTimes(2);
  });
});
