import { afterEach, describe, expect, it } from "vitest";
import type { AuthFailReason, AuthRequiredInfo, PeerState } from "@iwr/protocol";
import { createControllerPeer } from "../src/index.js";
import { TEST_PASSWORD, createMockDirectHost, waitFor } from "./direct-host-harness.js";

const cleanups: Array<() => void> = [];
afterEach(() => {
  while (cleanups.length > 0) cleanups.pop()!();
});

describe("DirectControllerPeer handshake & fingerprint pinning", () => {
  it("completes 1-RTT handshake, falls back from unreachable primary addr to altAddrs, and exposes verified fingerprint", async () => {
    const host = createMockDirectHost({ addr: "100.64.0.8:21120" });

    const peer = createControllerPeer({
      target: {
        addr: "192.168.1.99:21120", // unreachable LAN IP -> falls back to Tailscale altAddrs[0]
        altAddrs: ["100.64.0.8:21120"],
        expectedFingerprint: host.identity.fingerprint.toUpperCase(),
      },
      client: { id: "0123456789abcdef", name: "Laptop", platform: "windows" },
      mode: "control",
      password: TEST_PASSWORD,
      WebSocketImpl: host.WebSocketImpl,
    });
    cleanups.push(() => peer.close());

    const states: PeerState[] = [];
    peer.on("state", (s) => states.push(s));
    peer.start();

    await waitFor(() => peer.state === "connected");
    expect(peer.connectedAddr).toBe("100.64.0.8:21120");
    expect(peer.hostInfo?.fingerprint).toBe(host.identity.fingerprint);
    expect(states).toContain("connecting");
    expect(states).toContain("authenticating");
    expect(states[states.length - 1]).toBe("connected");
  });

  it("Happy-Eyeballs staggered race: connects via altAddrs within ~300ms when primary addr blackholes and closes losing socket", async () => {
    const host = createMockDirectHost({ addr: "100.64.0.8:21120" });
    let blackholeClosed = false;
    const RealImpl = host.WebSocketImpl;
    const StalledPrimaryWs = class {
      url: string;
      private _state = 0;
      binaryType: BinaryType = "blob";
      bufferedAmount = 0;
      private inner: WebSocket | null = null;
      constructor(url: string) {
        this.url = url;
        if (!url.includes("192.168.99.99:21120")) {
          this.inner = new RealImpl(url);
        }
      }
      get readyState(): number {
        return this.inner ? this.inner.readyState : this._state;
      }
      addEventListener(type: string, cb: EventListenerOrEventListenerObject) {
        this.inner?.addEventListener(type, cb);
      }
      removeEventListener(type: string, cb: EventListenerOrEventListenerObject) {
        this.inner?.removeEventListener(type, cb);
      }
      send(data: string | ArrayBufferLike | Blob | ArrayBufferView) {
        this.inner?.send(data);
      }
      close() {
        if (this.inner) {
          this.inner.close();
          return;
        }
        blackholeClosed = true;
        this._state = 3;
      }
    } as unknown as { new (url: string): WebSocket };

    const startedAt = Date.now();
    const peer = createControllerPeer({
      target: {
        addr: "192.168.99.99:21120", // blackholes for 4000ms without Happy-Eyeballs
        altAddrs: ["100.64.0.8:21120"],
      },
      client: { id: "0123456789abcdef", name: "Laptop", platform: "windows" },
      mode: "control",
      password: TEST_PASSWORD,
      connectTimeoutMs: 4_000,
      WebSocketImpl: StalledPrimaryWs,
    });
    cleanups.push(() => peer.close());
    peer.start();

    await waitFor(() => peer.state === "connected", 1_500);
    expect(Date.now() - startedAt).toBeLessThan(1_500);
    expect(peer.connectedAddr).toBe("100.64.0.8:21120");
    expect(blackholeClosed).toBe(true);
  });

  it("Review Focus #1: expectedFingerprint mismatch aborts immediately with fingerprint_mismatch BEFORE sending password proof", async () => {
    const host = createMockDirectHost();

    const peer = createControllerPeer({
      target: {
        addr: host.addr,
        expectedFingerprint: "ffffffffffffffff",
      },
      client: { id: "0123456789abcdef", name: "iPhone", platform: "ios" },
      mode: "control",
      password: TEST_PASSWORD,
      WebSocketImpl: host.WebSocketImpl,
    });
    cleanups.push(() => peer.close());

    const closedReasons: string[] = [];
    peer.on("closed", (r) => closedReasons.push(r));
    peer.start();

    await waitFor(() => closedReasons.length === 1);
    expect(closedReasons).toEqual(["fingerprint_mismatch"]);
    // Zero auth-password or any post-hello control frames sent!
    await new Promise((r) => setTimeout(r, 25));
    expect(host.receivedControl).toEqual([]);
  });

  it("rejects forged HostHello Ed25519 signature or mismatched host.fingerprint with protocol_error", async () => {
    for (const opts of [{ corruptSignature: true }, { mismatchedHelloFingerprint: true }]) {
      const host = createMockDirectHost(opts);
      const peer = createControllerPeer({
        target: { addr: host.addr },
        client: { id: "0123456789abcdef", name: "Laptop", platform: "windows" },
        mode: "control",
        password: TEST_PASSWORD,
        WebSocketImpl: host.WebSocketImpl,
      });
      cleanups.push(() => peer.close());

      const closedReasons: string[] = [];
      peer.on("closed", (r) => closedReasons.push(r));
      peer.start();

      await waitFor(() => closedReasons.length === 1);
      expect(closedReasons).toEqual(["protocol_error"]);
      expect(host.receivedControl).toEqual([]);
    }
  });

  it("handles wrong password retry (bad_password with remaining) and 5-strike lockout", async () => {
    const host = createMockDirectHost();

    const peer = createControllerPeer({
      target: { addr: host.addr },
      client: { id: "0123456789abcdef", name: "Laptop", platform: "windows" },
      mode: "control",
      password: "wrong-password",
      WebSocketImpl: host.WebSocketImpl,
    });
    cleanups.push(() => peer.close());

    const reqPromise = new Promise<AuthRequiredInfo>((r) => peer.on("auth-required", r));
    peer.start();
    const req = await reqPromise;
    expect(req.reason).toBe("bad_password");
    expect(req.remaining).toBe(4);
    expect(req.host.fingerprint).toBe(host.identity.fingerprint);

    peer.submitPassword(TEST_PASSWORD);
    await waitFor(() => peer.state === "connected");

    // Second session: 5 bad passwords -> locked
    const host2 = createMockDirectHost();
    const peer2 = createControllerPeer({
      target: { addr: host2.addr },
      client: { id: "0123456789abcdef", name: "Laptop", platform: "windows" },
      mode: "control",
      password: "",
      WebSocketImpl: host2.WebSocketImpl,
    });
    cleanups.push(() => peer2.close());
    const failed: AuthFailReason[] = [];
    const reqs: AuthRequiredInfo[] = [];
    peer2.on("auth-failed", (f) => failed.push(f));
    peer2.on("auth-required", (info) => {
      reqs.push(info);
      peer2.submitPassword("bad");
    });
    peer2.start();

    await waitFor(() => failed.length === 1);
    expect(failed).toEqual(["locked"]);
    expect(reqs.map((r) => r.reason)).toEqual([
      "initial",
      "bad_password",
      "bad_password",
      "bad_password",
      "bad_password",
    ]);
  });

  it("supports interactive approval flow (accept & reject)", async () => {
    const host = createMockDirectHost({ approve: async () => true });

    const peer = createControllerPeer({
      target: { addr: host.addr },
      client: { id: "0123456789abcdef", name: "iPad", platform: "ios" },
      mode: "control",
      WebSocketImpl: host.WebSocketImpl,
    });
    cleanups.push(() => peer.close());

    peer.on("auth-required", () => peer.requestApproval());
    peer.start();
    await waitFor(() => peer.state === "connected");

    const hostReject = createMockDirectHost({ approve: async () => false });
    const peerReject = createControllerPeer({
      target: { addr: hostReject.addr },
      client: { id: "0123456789abcdef", name: "iPad", platform: "ios" },
      mode: "control",
      WebSocketImpl: hostReject.WebSocketImpl,
    });
    cleanups.push(() => peerReject.close());
    const failed: AuthFailReason[] = [];
    peerReject.on("auth-failed", (r) => failed.push(r));
    peerReject.on("auth-required", () => peerReject.requestApproval());
    peerReject.start();
    await waitFor(() => failed.length === 1);
    expect(failed).toEqual(["rejected"]);
  });

  it("uses single-use resumeToken via auth-resume, rotates on success, and falls back to password or auth-required on rejection", async () => {
    const host = createMockDirectHost();
    const peer1 = createControllerPeer({
      target: { addr: host.addr, expectedFingerprint: host.identity.fingerprint },
      client: { id: "0123456789abcdef", name: "Laptop", platform: "windows" },
      mode: "control",
      password: TEST_PASSWORD,
      WebSocketImpl: host.WebSocketImpl,
    });
    cleanups.push(() => peer1.close());

    let token1: string | undefined;
    peer1.on("resume-token", (tok, fp) => {
      expect(fp).toBe(host.identity.fingerprint);
      token1 = tok;
    });
    peer1.start();
    await waitFor(() => peer1.state === "connected" && Boolean(token1));
    expect(token1).toMatch(/^[0-9a-f]{64}$/);
    peer1.close();

    // Reconnect using token1 -> sends auth-resume (NOT auth-password), gets rotated token2
    host.receivedControl.length = 0;
    const peer2 = createControllerPeer({
      target: { addr: host.addr, expectedFingerprint: host.identity.fingerprint },
      client: { id: "0123456789abcdef", name: "Laptop", platform: "windows" },
      mode: "control",
      password: TEST_PASSWORD,
      resumeToken: token1,
      WebSocketImpl: host.WebSocketImpl,
    });
    cleanups.push(() => peer2.close());

    let token2: string | undefined;
    peer2.on("resume-token", (tok) => {
      token2 = tok;
    });
    peer2.start();
    await waitFor(() => peer2.state === "connected" && Boolean(token2));
    expect(token2).toMatch(/^[0-9a-f]{64}$/);
    expect(token2).not.toBe(token1);
    expect(host.receivedControl.some((m) => m.t === "auth-resume")).toBe(true);
    expect(host.receivedControl.some((m) => m.t === "auth-password")).toBe(false);
    peer2.close();

    // Replaying single-use token1 is rejected with retry:true -> falls back on SAME connection to autoPassword
    host.receivedControl.length = 0;
    const peer3 = createControllerPeer({
      target: { addr: host.addr, expectedFingerprint: host.identity.fingerprint },
      client: { id: "0123456789abcdef", name: "Laptop", platform: "windows" },
      mode: "control",
      password: TEST_PASSWORD,
      resumeToken: token1,
      WebSocketImpl: host.WebSocketImpl,
    });
    cleanups.push(() => peer3.close());
    let rejectedCount = 0;
    peer3.on("resume-rejected", () => {
      rejectedCount += 1;
    });
    peer3.start();
    await waitFor(() => peer3.state === "connected");
    expect(rejectedCount).toBe(1);
    expect(host.connectionCount).toBe(3); // SAME connection as peer3's initial attempt
    expect(host.receivedControl.map((m) => m.t)).toContain("auth-resume");
    expect(host.receivedControl.map((m) => m.t)).toContain("auth-password");
    peer3.close();

    // Without autoPassword, rejected resumeToken emits auth-required on the SAME connection
    host.receivedControl.length = 0;
    const peer4 = createControllerPeer({
      target: { addr: host.addr, expectedFingerprint: host.identity.fingerprint },
      client: { id: "0123456789abcdef", name: "Laptop", platform: "windows" },
      mode: "control",
      resumeToken: token1,
      WebSocketImpl: host.WebSocketImpl,
    });
    cleanups.push(() => peer4.close());
    const authReqs: AuthRequiredInfo[] = [];
    peer4.on("auth-required", (info) => authReqs.push(info));
    peer4.start();
    await waitFor(() => authReqs.length === 1);
    expect(authReqs[0]?.reason).toBe("initial");
    peer4.submitPassword(TEST_PASSWORD);
    await waitFor(() => peer4.state === "connected");
    expect(host.connectionCount).toBe(4);
  });

  it("reports isHandshakeInFlight false before socket open, true during hello/auth-resume, and false once connected or closed", async () => {
    const host = createMockDirectHost();

    // 1. Stalled socket (pre-open) -> state="connecting", isHandshakeInFlight=false
    const StalledWs = class {
      url: string;
      readyState = 0;
      binaryType: BinaryType = "blob";
      bufferedAmount = 0;
      constructor(url: string) {
        this.url = url;
      }
      addEventListener() {}
      removeEventListener() {}
      send() {}
      close() {
        this.readyState = 3;
      }
    } as unknown as { new (url: string): WebSocket };

    const stalledPeer = createControllerPeer({
      target: { addr: host.addr, expectedFingerprint: host.identity.fingerprint },
      client: { id: "0123456789abcdef", name: "iPhone", platform: "ios" },
      mode: "control",
      connectTimeoutMs: 4_000,
      WebSocketImpl: StalledWs,
    });
    cleanups.push(() => stalledPeer.close());
    expect(stalledPeer.isHandshakeInFlight).toBe(false);
    stalledPeer.start();
    await waitFor(() => stalledPeer.state === "connecting");
    expect(stalledPeer.isHandshakeInFlight).toBe(false);
    stalledPeer.close();
    expect(stalledPeer.isHandshakeInFlight).toBe(false);

    // 2. Open socket / authenticating / awaiting-approval -> isHandshakeInFlight=true -> connected=false
    let releaseAuth!: () => void;
    const authGate = new Promise<void>((resolve) => {
      releaseAuth = resolve;
    });
    const approveHost = createMockDirectHost({
      approve: async () => {
        await authGate;
        return true;
      },
    });
    const approvePeer = createControllerPeer({
      target: { addr: approveHost.addr, expectedFingerprint: approveHost.identity.fingerprint },
      client: { id: "0123456789abcdef", name: "iPhone", platform: "ios" },
      mode: "control",
      WebSocketImpl: approveHost.WebSocketImpl,
    });
    cleanups.push(() => approvePeer.close());
    approvePeer.on("auth-required", () => {
      expect(approvePeer.isHandshakeInFlight).toBe(true);
      approvePeer.requestApproval();
    });
    approvePeer.start();
    await waitFor(() => approvePeer.state === "awaiting-approval");
    expect(approvePeer.isHandshakeInFlight).toBe(true);

    releaseAuth();
    await waitFor(() => approvePeer.state === "connected");
    expect(approvePeer.isHandshakeInFlight).toBe(false);
    approvePeer.close();
    expect(approvePeer.isHandshakeInFlight).toBe(false);
  });

  it("never emits resumeToken or sends auth-resume with legacy hosts that omit resumeToken", async () => {
    const legacyHost = createMockDirectHost({ legacyNoResumeTokens: true });
    const peer = createControllerPeer({
      target: { addr: legacyHost.addr, expectedFingerprint: legacyHost.identity.fingerprint },
      client: { id: "0123456789abcdef", name: "Laptop", platform: "windows" },
      mode: "control",
      password: TEST_PASSWORD,
      WebSocketImpl: legacyHost.WebSocketImpl,
    });
    cleanups.push(() => peer.close());
    const tokens: string[] = [];
    peer.on("resume-token", (t) => tokens.push(t));
    peer.start();
    await waitFor(() => peer.state === "connected");
    expect(tokens).toEqual([]);
  });

  it("includes clamped viewport in ctl-hello when initialViewport is supplied and omits it when undefined or invalid", async () => {
    const host = createMockDirectHost();

    // 1. Valid initialViewport -> included & clamped (320..7680 rounded int, scaleFactor 1..4 2-decimal)
    const peerWithVp = createControllerPeer({
      target: { addr: host.addr, expectedFingerprint: host.identity.fingerprint },
      client: { id: "0123456789abcdef", name: "iPhone", platform: "ios" },
      mode: "control",
      password: TEST_PASSWORD,
      initialViewport: { width: 393.4, height: 852.6, scaleFactor: 2.126 },
      WebSocketImpl: host.WebSocketImpl,
    });
    cleanups.push(() => peerWithVp.close());
    peerWithVp.start();
    await waitFor(() => peerWithVp.state === "connected");
    expect(host.receivedCtlHellos[0]?.viewport).toEqual({
      width: 393,
      height: 853,
      scaleFactor: 2.13,
    });
    peerWithVp.close();

    // Out-of-bounds values clamp cleanly to 320..7680 and 1..4
    const peerClamped = createControllerPeer({
      target: { addr: host.addr, expectedFingerprint: host.identity.fingerprint },
      client: { id: "0123456789abcdef", name: "iPhone", platform: "ios" },
      mode: "view",
      password: TEST_PASSWORD,
      initialViewport: { width: 200, height: 9999, scaleFactor: 0.5 },
      WebSocketImpl: host.WebSocketImpl,
    });
    cleanups.push(() => peerClamped.close());
    peerClamped.start();
    await waitFor(() => peerClamped.state === "connected");
    expect(host.receivedCtlHellos[1]?.viewport).toEqual({
      width: 320,
      height: 7680,
      scaleFactor: 1,
    });
    peerClamped.close();

    // 2. Undefined initialViewport -> omitted cleanly
    const peerNoVp = createControllerPeer({
      target: { addr: host.addr, expectedFingerprint: host.identity.fingerprint },
      client: { id: "0123456789abcdef", name: "Laptop", platform: "windows" },
      mode: "control",
      password: TEST_PASSWORD,
      WebSocketImpl: host.WebSocketImpl,
    });
    cleanups.push(() => peerNoVp.close());
    peerNoVp.start();
    await waitFor(() => peerNoVp.state === "connected");
    expect("viewport" in (host.receivedCtlHellos[2] ?? {})).toBe(false);
    peerNoVp.close();

    // 3. Invalid non-positive or non-finite initialViewport -> omitted cleanly
    const peerInvalidVp = createControllerPeer({
      target: { addr: host.addr, expectedFingerprint: host.identity.fingerprint },
      client: { id: "0123456789abcdef", name: "Laptop", platform: "windows" },
      mode: "control",
      password: TEST_PASSWORD,
      initialViewport: { width: 0, height: 852, scaleFactor: Number.NaN },
      WebSocketImpl: host.WebSocketImpl,
    });
    cleanups.push(() => peerInvalidVp.close());
    peerInvalidVp.start();
    await waitFor(() => peerInvalidVp.state === "connected");
    expect("viewport" in (host.receivedCtlHellos[3] ?? {})).toBe(false);
    expect("preferVirtualDisplay" in (host.receivedCtlHellos[3] ?? {})).toBe(false);

    // 4. Explicit preferVirtualDisplay boolean is forwarded in ctl-hello
    const peerVdFalse = createControllerPeer({
      target: { addr: host.addr, expectedFingerprint: host.identity.fingerprint },
      client: { id: "0123456789abcdef", name: "Desktop", platform: "macos" },
      mode: "control",
      password: TEST_PASSWORD,
      preferVirtualDisplay: false,
      WebSocketImpl: host.WebSocketImpl,
    });
    cleanups.push(() => peerVdFalse.close());
    peerVdFalse.start();
    await waitFor(() => peerVdFalse.state === "connected");
    expect(host.receivedCtlHellos[4]?.preferVirtualDisplay).toBe(false);
    peerVdFalse.close();

    const peerVdTrue = createControllerPeer({
      target: { addr: host.addr, expectedFingerprint: host.identity.fingerprint },
      client: { id: "0123456789abcdef", name: "Phone", platform: "ios" },
      mode: "control",
      password: TEST_PASSWORD,
      preferVirtualDisplay: true,
      WebSocketImpl: host.WebSocketImpl,
    });
    cleanups.push(() => peerVdTrue.close());
    peerVdTrue.start();
    await waitFor(() => peerVdTrue.state === "connected");
    expect(host.receivedCtlHellos[5]?.preferVirtualDisplay).toBe(true);
    peerVdTrue.close();
  });

  it("closes with timeout if submitPassword or auth-resume receives no auth-result", async () => {
    // 1. submitPassword drops auth-result
    const silentPwHost = createMockDirectHost({ ignoreAuthPassword: true });
    const pwPeer = createControllerPeer({
      target: { addr: silentPwHost.addr },
      client: { id: "0123456789abcdef", name: "Laptop", platform: "windows" },
      mode: "control",
      password: TEST_PASSWORD,
      authTimeoutMs: 80,
      WebSocketImpl: silentPwHost.WebSocketImpl,
    });
    cleanups.push(() => pwPeer.close());
    const pwClosed: string[] = [];
    pwPeer.on("closed", (r) => pwClosed.push(r));

    pwPeer.start();
    await waitFor(() => silentPwHost.receivedControl.some((m) => m.t === "auth-password"));
    await waitFor(() => pwPeer.state === "closed", 1_000);
    expect(pwClosed).toEqual(["timeout"]);

    // 2. auth-resume drops auth-result
    const silentResumeHost = createMockDirectHost({ ignoreAuthResume: true });
    const resPeer = createControllerPeer({
      target: {
        addr: silentResumeHost.addr,
        expectedFingerprint: silentResumeHost.identity.fingerprint,
      },
      client: { id: "0123456789abcdef", name: "Laptop", platform: "windows" },
      mode: "control",
      resumeToken: "b".repeat(64),
      authTimeoutMs: 80,
      WebSocketImpl: silentResumeHost.WebSocketImpl,
    });
    cleanups.push(() => resPeer.close());
    const resClosed: string[] = [];
    resPeer.on("closed", (r) => resClosed.push(r));

    resPeer.start();
    await waitFor(() => silentResumeHost.receivedControl.some((m) => m.t === "auth-resume"));
    await waitFor(() => resPeer.state === "closed", 1_000);
    expect(resClosed).toEqual(["timeout"]);
  });

  it("dials ws:// and wss:// blind relay endpoints natively (including target.relay fallback) and blocks untrusted relay MITM", async () => {
    // 1. Happy-Eyeballs fallback from unreachable direct LAN IP to target.relay base URL (auto-appending /iwr-relay/connect?fp=<fp>)
    const honestHost = createMockDirectHost({ addr: "192.168.1.50:21120" });
    const relayFullUrl = `wss://relay.example.com:21121/iwr-relay/connect?fp=${honestHost.identity.fingerprint}`;
    const primaryDirectHandler = (
      honestHost.net as unknown as { hosts: Map<string, (p: unknown) => void> }
    ).hosts.get("ws://192.168.1.50:21120/iwr-direct")!;
    honestHost.net.registerHost(relayFullUrl, primaryDirectHandler);

    const peerViaRelay = createControllerPeer({
      target: {
        addr: "192.168.1.99:21120", // unreachable LAN IP
        relay: "wss://relay.example.com:21121",
        expectedFingerprint: honestHost.identity.fingerprint,
      },
      client: { id: "0123456789abcdef", name: "iPhone", platform: "ios" },
      mode: "control",
      password: TEST_PASSWORD,
      WebSocketImpl: honestHost.WebSocketImpl,
    });
    cleanups.push(() => peerViaRelay.close());
    peerViaRelay.start();

    await waitFor(() => peerViaRelay.state === "connected");
    expect(peerViaRelay.connectedAddr).toBe("wss://relay.example.com:21121");
    expect(peerViaRelay.hostInfo?.fingerprint).toBe(honestHost.identity.fingerprint);
    peerViaRelay.close();

    // 2. Untrusted relay MITM: even if expectedFingerprint is omitted from target and fp is only in ?fp= query,
    // a malicious relay substituting its own Ed25519 identity is rejected with fingerprint_mismatch BEFORE sending auth-password!
    const victimFp = "03396219237f75a6";
    const mitmRelayUrl = `ws://evil-relay.example.com:21121/iwr-relay/connect?fp=${victimFp}`;
    const mitmHost = createMockDirectHost({ addr: mitmRelayUrl });
    expect(mitmHost.identity.fingerprint).not.toBe(victimFp);

    const mitmPeer = createControllerPeer({
      target: {
        addr: mitmRelayUrl,
      },
      client: { id: "0123456789abcdef", name: "Laptop", platform: "macos" },
      mode: "control",
      password: TEST_PASSWORD,
      WebSocketImpl: mitmHost.WebSocketImpl,
    });
    cleanups.push(() => mitmPeer.close());
    const mitmClosed: string[] = [];
    mitmPeer.on("closed", (r) => mitmClosed.push(r));
    mitmPeer.start();

    await waitFor(() => mitmClosed.length === 1);
    expect(mitmClosed).toEqual(["fingerprint_mismatch"]);
    await new Promise((r) => setTimeout(r, 20));
    expect(mitmHost.receivedControl).toEqual([]);

    // 3. Relay URL without any pinned fingerprint (no expectedFingerprint and no ?fp= query) refuses MITM with fingerprint_mismatch!
    const unpinnedUrl = "ws://evil-relay.example.com:21121/iwr-relay/connect";
    const unpinnedHost = createMockDirectHost({ addr: unpinnedUrl });
    const unpinnedPeer = createControllerPeer({
      target: { addr: unpinnedUrl },
      client: { id: "0123456789abcdef", name: "Laptop", platform: "macos" },
      mode: "control",
      password: TEST_PASSWORD,
      WebSocketImpl: unpinnedHost.WebSocketImpl,
    });
    cleanups.push(() => unpinnedPeer.close());
    const unpinnedClosed: string[] = [];
    unpinnedPeer.on("closed", (r) => unpinnedClosed.push(r));
    unpinnedPeer.start();

    await waitFor(() => unpinnedClosed.length === 1);
    expect(unpinnedClosed).toEqual(["fingerprint_mismatch"]);
    expect(unpinnedHost.receivedControl).toEqual([]);
  });

  it("Layer 2 pre-password guard: blocks self_connection and reciprocal_control in control/view modes without sending auth frames, while allowing file/terminal", async () => {
    // 1. Self-connection in control & view modes aborts pre-password with zero auth frames
    for (const mode of ["control", "view"] as const) {
      const host = createMockDirectHost();
      const peer = createControllerPeer({
        target: { addr: host.addr },
        client: {
          id: "0123456789abcdef",
          name: "Desktop-Self",
          platform: "macos",
          hostFingerprint: host.identity.fingerprint.toUpperCase(),
        },
        mode,
        password: TEST_PASSWORD,
        WebSocketImpl: host.WebSocketImpl,
      });
      cleanups.push(() => peer.close());

      const authFails: AuthFailReason[] = [];
      const closedReasons: string[] = [];
      const verified: string[] = [];
      peer.on("auth-failed", (r) => authFails.push(r));
      peer.on("closed", (r) => closedReasons.push(r));
      peer.on("host-verified", (h) => verified.push(h.fingerprint));
      peer.start();

      await waitFor(() => closedReasons.length === 1);
      expect(authFails).toEqual(["self_connection"]);
      expect(closedReasons).toEqual(["self_connection"]);
      expect(verified).toEqual([]);
      await new Promise((r) => setTimeout(r, 20));
      expect(host.receivedControl).toEqual([]);
    }

    // 2. Reciprocal-control in control & view modes aborts pre-password with zero auth frames
    for (const mode of ["control", "view"] as const) {
      const host = createMockDirectHost();
      const peer = createControllerPeer({
        target: { addr: host.addr },
        client: {
          id: "0123456789abcdef",
          name: "Desktop-A",
          platform: "windows",
          hostFingerprint: "1122334455667788",
        },
        mode,
        password: TEST_PASSWORD,
        isInboundDesktopController: (fp) => fp === host.identity.fingerprint,
        WebSocketImpl: host.WebSocketImpl,
      });
      cleanups.push(() => peer.close());

      const authFails: AuthFailReason[] = [];
      const closedReasons: string[] = [];
      peer.on("auth-failed", (r) => authFails.push(r));
      peer.on("closed", (r) => closedReasons.push(r));
      peer.start();

      await waitFor(() => closedReasons.length === 1);
      expect(authFails).toEqual(["reciprocal_control"]);
      expect(closedReasons).toEqual(["reciprocal_control"]);
      await new Promise((r) => setTimeout(r, 20));
      expect(host.receivedControl).toEqual([]);
    }

    // 3. File and Terminal modes are NEVER blocked by self_connection or reciprocal_control
    for (const mode of ["file", "terminal"] as const) {
      const host = createMockDirectHost();
      const verifiedFps: string[] = [];
      const peer = createControllerPeer({
        target: { addr: host.addr },
        client: {
          id: "0123456789abcdef",
          name: "Desktop-Self",
          platform: "linux",
          hostFingerprint: host.identity.fingerprint,
        },
        mode,
        password: TEST_PASSWORD,
        isInboundDesktopController: () => true,
        WebSocketImpl: host.WebSocketImpl,
      });
      cleanups.push(() => peer.close());
      peer.on("host-verified", (h) => verifiedFps.push(h.fingerprint));
      peer.start();

      await waitFor(() => peer.state === "connected");
      expect(verifiedFps).toEqual([host.identity.fingerprint]);
    }
  });
});
