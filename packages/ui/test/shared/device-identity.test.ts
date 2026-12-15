import { describe, expect, it } from "vitest";
import type { AddressBookEntry } from "@iwr/protocol";
import { findMatchingBookEntry, resolvePeerDisplayName } from "../../src/shared/deviceIdentity";

describe("deviceIdentity", () => {
  it("prioritizes exact fingerprint match across DHCP IP changes over an earlier IP-only entry", () => {
    const book: readonly AddressBookEntry[] = [
      { id: "ip-only", addr: "192.168.1.88:21120", alias: "Stale IP Bookmark" },
      {
        id: "fp-match",
        addr: "192.168.1.40:21120",
        fingerprint: "F1E2D3C4B5A69788",
        alias: "办公室主力机",
      },
    ];

    const matched = findMatchingBookEntry(book, {
      fingerprint: "f1e2d3c4b5a69788",
      addrs: ["192.168.1.88:21120"],
    });
    expect(matched?.id).toBe("fp-match");
  });

  it("blocks address fallback when both target and book entry have distinct non-empty fingerprints", () => {
    const book: readonly AddressBookEntry[] = [
      {
        id: "machine-a",
        addr: "192.168.1.88:21120",
        fingerprint: "1111222233334444",
        alias: "Machine A",
      },
    ];

    const matched = findMatchingBookEntry(book, {
      fingerprint: "aaaa222233334444",
      addr: "192.168.1.88:21120",
    });
    expect(matched).toBeUndefined();
  });

  it("matches by normalized addr or altAddrs when at least one side lacks a fingerprint", () => {
    const book: readonly AddressBookEntry[] = [
      {
        id: "unfingerprinted-book",
        addr: "192.168.1.50",
        altAddrs: ["[fd7a:115c:a1e0:0:0:0:0:8]:21120"],
        alias: "Home NAS",
      },
      {
        id: "fingerprinted-book",
        addr: "100.64.0.10:21120",
        fingerprint: "abcdef0123456789",
        alias: "Tailscale Box",
      },
    ];

    expect(
      findMatchingBookEntry(book, {
        fingerprint: "9999888877776666",
        addr: "[fd7a:115c:a1e0::8]:21120",
      })?.id,
    ).toBe("unfingerprinted-book");

    expect(
      findMatchingBookEntry(book, {
        addr: "100.64.0.10",
      })?.id,
    ).toBe("fingerprinted-book");
  });

  it("resolvePeerDisplayName prefers trimmed alias, then fallbackName, then addr/addrs", () => {
    const book: readonly AddressBookEntry[] = [
      { id: "blank", addr: "10.0.0.1:21120", alias: "   " },
      { id: "named", addr: "10.0.0.2:21120", fingerprint: "f1e2d3c4b5a69788", alias: "  Studio PC  " },
    ];

    expect(
      resolvePeerDisplayName(book, {
        fingerprint: "f1e2d3c4b5a69788",
        addr: "10.0.0.99:21120",
        fallbackName: "Office-PC",
      }),
    ).toEqual({
      displayName: "Studio PC",
      matchedBook: book[1],
    });

    expect(
      resolvePeerDisplayName(book, {
        addr: "10.0.0.1:21120",
        fallbackName: "Broadcast-Host",
      }).displayName,
    ).toBe("Broadcast-Host");

    expect(
      resolvePeerDisplayName(book, {
        addrs: ["10.0.0.3:21120"],
      }).displayName,
    ).toBe("10.0.0.3:21120");
  });
});
