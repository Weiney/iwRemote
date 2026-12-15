import { describe, expect, it } from "vitest";
import {
  MAGIC_PACKET_BYTES,
  buildMagicPacket,
  deriveWolBroadcastAddr,
  isValidMacAddr,
  normalizeMacAddr,
  parseMacBytes,
} from "../src/index.js";

describe("Wake-on-LAN protocol helpers", () => {
  it("parses and canonicalizes colon, hyphen, and 12-hex MAC formats while rejecting zero/broadcast/malformed inputs", () => {
    const expected = new Uint8Array([0xa0, 0xb1, 0xc2, 0xd3, 0xe4, 0xf5]);
    for (const input of [
      "a0:b1:c2:d3:e4:f5",
      "A0:B1:C2:D3:E4:F5",
      "a0-b1-c2-d3-e4-f5",
      "A0-B1-C2-D3-E4-F5",
      "a0b1c2d3e4f5",
      "A0B1C2D3E4F5",
      "  a0:b1:c2:d3:e4:f5  ",
    ]) {
      expect(parseMacBytes(input)).toEqual(expected);
      expect(normalizeMacAddr(input)).toBe("A0:B1:C2:D3:E4:F5");
      expect(isValidMacAddr(input)).toBe(true);
    }

    for (const invalid of [
      "",
      null,
      undefined,
      123,
      "00:00:00:00:00:00",
      "00-00-00-00-00-00",
      "000000000000",
      "ff:ff:ff:ff:ff:ff",
      "FF:FF:FF:FF:FF:FF",
      "A0:B1-C2:D3:E4:F5",
      "A0:B1:C2:D3:E4",
      "A0:B1:C2:D3:E4:F5:00",
      "GG:B1:C2:D3:E4:F5",
    ]) {
      expect(parseMacBytes(invalid)).toBeNull();
      expect(normalizeMacAddr(invalid)).toBeUndefined();
      expect(isValidMacAddr(invalid)).toBe(false);
    }
  });

  it("constructs a 102-byte Magic Packet with 6x0xFF header and 16 MAC repetitions", () => {
    const mac = new Uint8Array([0x12, 0x34, 0x56, 0x78, 0x9a, 0xbc]);
    const pkt = buildMagicPacket(mac);
    expect(pkt.byteLength).toBe(MAGIC_PACKET_BYTES);
    expect([...pkt.subarray(0, 6)]).toEqual([0xff, 0xff, 0xff, 0xff, 0xff, 0xff]);
    for (let i = 0; i < 16; i++) {
      expect(pkt.subarray(6 + i * 6, 12 + i * 6)).toEqual(mac);
    }
  });

  it("derives IPv4 /24 directed broadcast for RFC1918 endpoints and ignores non-IPv4 targets", () => {
    expect(deriveWolBroadcastAddr("192.168.1.88:21120")).toBe("192.168.1.255");
    expect(deriveWolBroadcastAddr("10.12.34.56")).toBe("10.12.34.255");
    expect(deriveWolBroadcastAddr("172.16.5.9:21120")).toBe("172.16.5.255");
    expect(deriveWolBroadcastAddr("192.168.1.255")).toBe("192.168.1.255");
    expect(deriveWolBroadcastAddr("127.0.0.1:21120")).toBe("127.0.0.1");
    expect(deriveWolBroadcastAddr("[::1]:21120")).toBeUndefined();
    expect(deriveWolBroadcastAddr("studio-mac.local:21120")).toBeUndefined();
    expect(deriveWolBroadcastAddr("0.0.0.0")).toBeUndefined();
    expect(deriveWolBroadcastAddr("239.255.77.88")).toBeUndefined();
  });
});
