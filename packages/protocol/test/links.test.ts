import { describe, expect, it } from "vitest";
import {
  buildConnectLink,
  buildRelayConnectEndpoint,
  normalizeHostAddr,
  normalizeRelayBaseUrl,
  normalizeWsEndpoint,
  parseConnectLink,
  type ConnectLinkData,
} from "../src/index.js";

describe("links: normalizeHostAddr, buildConnectLink & parseConnectLink", () => {
  const fullData: ConnectLinkData = {
    addr: "192.168.1.50:21120",
    altAddrs: ["100.64.0.8:21120"],
    fingerprint: "03396219237f75a6",
    password: "ab12cd",
    mode: "control",
    virtualDisplay: "phone",
    privacy: true,
  };

  it("normalizes IPv4, IPv6, and hostname endpoints with default port 21120", () => {
    expect(normalizeHostAddr("192.168.1.50:21120")).toBe("192.168.1.50:21120");
    expect(normalizeHostAddr("192.168.1.50")).toBe("192.168.1.50:21120");
    expect(normalizeHostAddr("[::1]:21120")).toBe("[::1]:21120");
    expect(normalizeHostAddr("[::1]")).toBe("[::1]:21120");
    expect(normalizeHostAddr("::1")).toBe("[::1]:21120");
    expect(normalizeHostAddr("Desktop-PC.local:21125")).toBe("desktop-pc.local:21125");
    expect(normalizeHostAddr("localhost")).toBe("localhost:21120");

    expect(normalizeHostAddr("")).toBeNull();
    expect(normalizeHostAddr("hello")).toBeNull();
    expect(normalizeHostAddr("123456789")).toBeNull();
    expect(normalizeHostAddr("999.168.1.1:21120")).toBeNull();
    expect(normalizeHostAddr("192.168.1.50:0")).toBeNull();
    expect(normalizeHostAddr("192.168.1.50:70000")).toBeNull();
    expect(normalizeHostAddr("javascript:alert(1)")).toBeNull();
  });

  it("round-trips iwr:// and webOrigin links with all v3 direct fields and rejects snug://", () => {
    const defaultLink = buildConnectLink(fullData);
    expect(defaultLink.startsWith("iwr://connect?")).toBe(true);
    expect(parseConnectLink(defaultLink)).toEqual(fullData);

    const iwrLink = buildConnectLink(fullData, "iwr");
    expect(iwrLink.startsWith("iwr://connect?")).toBe(true);
    expect(parseConnectLink(iwrLink)).toEqual(fullData);

    const webLink = buildConnectLink(fullData, { webOrigin: "https://rc.example.com/" });
    expect(webLink.startsWith("https://rc.example.com/#/connect?")).toBe(true);
    expect(parseConnectLink(webLink)).toEqual(fullData);

    expect(parseConnectLink("snug://connect?addr=192.168.1.50:21120")).toBeNull();
  });

  it("parses bare IPv4, IPv4:port, [::1]:21120, and #/connect?... hash routes", () => {
    expect(parseConnectLink("192.168.1.50:21120")).toEqual({ addr: "192.168.1.50:21120" });
    expect(parseConnectLink("192.168.1.50")).toEqual({ addr: "192.168.1.50:21120" });
    expect(parseConnectLink("[::1]:21120")).toEqual({ addr: "[::1]:21120" });

    expect(
      parseConnectLink(
        "#/connect?addr=10.0.0.8:21120&fp=03396219237F75A6&pwd=sec999&mode=view&vd=tablet&privacy=0",
      ),
    ).toEqual({
      addr: "10.0.0.8:21120",
      fingerprint: "03396219237f75a6",
      password: "sec999",
      mode: "view",
      virtualDisplay: "tablet",
      privacy: false,
    });
  });

  it("extracts direct invite snippets from pasted plain text", () => {
    const snippet =
      "iwRemote 直连邀请\n直连地址: 192.168.1.50:21120\n备用地址: 100.64.0.8:21120\n指纹: 03396219237f75a6\n密码: ab12cd";
    expect(parseConnectLink(snippet)).toEqual({
      addr: "192.168.1.50:21120",
      altAddrs: ["100.64.0.8:21120"],
      fingerprint: "03396219237f75a6",
      password: "ab12cd",
    });

    const embeddedUri =
      "点击连接我的电脑：iwr://connect?addr=192.168.1.50:21120&fp=03396219237f75a6&pwd=xyz789&vd=auto。";
    expect(parseConnectLink(embeddedUri)).toEqual({
      addr: "192.168.1.50:21120",
      fingerprint: "03396219237f75a6",
      password: "xyz789",
      virtualDisplay: "auto",
    });
  });

  it("rejects dangerous schemes, malformed addresses, invalid fingerprints, and oversized inputs", () => {
    expect(parseConnectLink("")).toBeNull();
    expect(parseConnectLink("   ")).toBeNull();
    expect(parseConnectLink("javascript:alert(1)")).toBeNull();
    expect(parseConnectLink("javascript:192.168.1.50:21120")).toBeNull();
    expect(parseConnectLink("data:text/html,192.168.1.50")).toBeNull();
    expect(parseConnectLink("file:///etc/passwd?addr=192.168.1.50:21120")).toBeNull();
    expect(parseConnectLink("iwr://connect?addr=192.168.1.50:21120&fp=nothex")).toBeNull();
    expect(parseConnectLink("123456789")).toBeNull();
    expect(parseConnectLink(`iwr://connect?addr=192.168.1.50&extra=${"a".repeat(2050)}`)).toBeNull();
  });

  it("supports ws:// and wss:// relay endpoints and relay= query parameter while rejecting credentials and unsafe schemes", () => {
    expect(
      normalizeHostAddr("WSS://Relay.Example.COM:21121/iwr-relay/connect?fp=03396219237F75A6"),
    ).toBe("wss://relay.example.com:21121/iwr-relay/connect?fp=03396219237f75a6");
    expect(normalizeHostAddr("ws://[::1]:21121/iwr-direct?fp=03396219237f75a6")).toBe(
      "ws://[::1]:21121/iwr-direct?fp=03396219237f75a6",
    );
    expect(
      normalizeRelayBaseUrl("wss://Relay.Example.COM:21121/iwr-relay/connect?fp=03396219237f75a6"),
    ).toBe("wss://relay.example.com:21121");
    expect(buildRelayConnectEndpoint("ws://127.0.0.1:21121/", "03396219237F75A6")).toBe(
      "ws://127.0.0.1:21121/iwr-relay/connect?fp=03396219237f75a6",
    );

    for (const bad of [
      "http://relay.example.com:21121",
      "https://relay.example.com:21121",
      "javascript:alert(1)",
      "ws://admin:secret@relay.example.com:21121",
      "wss://user@relay.example.com:21121/iwr-direct",
      "ws://relay.example.com:21121#fragment",
      "ws://relay.example.com:21121/../escape",
      "ws://relay.example.com:21121/iwr-direct?fp=not-valid-hex",
      "ws://123456789:21121",
    ]) {
      expect(normalizeWsEndpoint(bad)).toBeNull();
      expect(normalizeHostAddr(bad)).toBeNull();
    }

    const relayLinkData: ConnectLinkData = {
      addr: "192.168.1.50:21120",
      altAddrs: ["ws://127.0.0.1:21121/iwr-direct?fp=03396219237f75a6"],
      relay: "wss://relay.example.com:21121/iwr-relay/connect?fp=03396219237f75a6",
      fingerprint: "03396219237f75a6",
      password: "ab12cd",
      mode: "control",
    };
    const iwrRelayLink = buildConnectLink(relayLinkData, "iwr");
    expect(iwrRelayLink).toContain("relay=wss%3A%2F%2Frelay.example.com%3A21121");
    expect(parseConnectLink(iwrRelayLink)).toEqual(relayLinkData);

    const webRelayLink = buildConnectLink(relayLinkData, { webOrigin: "https://rc.example.com" });
    expect(parseConnectLink(webRelayLink)).toEqual(relayLinkData);

    expect(() =>
      buildConnectLink({
        addr: "192.168.1.50:21120",
        relay: "http://relay.example.com:21121",
      }),
    ).toThrow(RangeError);
    expect(() =>
      buildConnectLink({
        addr: "192.168.1.50:21120",
        relay: "ws://user:pass@relay.example.com:21121",
      }),
    ).toThrow(RangeError);
    expect(
      parseConnectLink("iwr://connect?addr=192.168.1.50:21120&relay=http://evil.com:21121"),
    ).toBeNull();

    expect(
      parseConnectLink("wss://relay.example.com:21121/iwr-relay/connect?fp=03396219237F75A6"),
    ).toEqual({
      addr: "wss://relay.example.com:21121/iwr-relay/connect?fp=03396219237f75a6",
      fingerprint: "03396219237f75a6",
    });

    const inviteWithRelay =
      "iwRemote 直连邀请\n直连地址: 192.168.1.50:21120\n中继地址: wss://relay.example.com:21121/iwr-relay/connect?fp=03396219237f75a6\n指纹: 03396219237f75a6";
    expect(parseConnectLink(inviteWithRelay)).toEqual({
      addr: "192.168.1.50:21120",
      relay: "wss://relay.example.com:21121/iwr-relay/connect?fp=03396219237f75a6",
      fingerprint: "03396219237f75a6",
    });
    expect(
      parseConnectLink("点击连接：snug://connect?addr=192.168.1.50:21120"),
    ).toBeNull();
  });
});
