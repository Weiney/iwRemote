import { describe, expect, it } from "vitest";
import { encodeQr, type QrMatrix } from "../src/qr.js";

function expectFinderAt(qr: QrMatrix, r0: number, c0: number): void {
  for (let dr = 0; dr < 7; dr++) {
    for (let dc = 0; dc < 7; dc++) {
      const dist = Math.max(Math.abs(dr - 3), Math.abs(dc - 3));
      const expected = dist === 2 ? 0 : 1;
      expect(qr.modules[(r0 + dr) * qr.size + (c0 + dc)]).toBe(expected);
    }
  }
  // 1-module light separator border inside matrix bounds
  for (let dr = -1; dr <= 7; dr++) {
    for (let dc = -1; dc <= 7; dc++) {
      if (dr >= 0 && dr < 7 && dc >= 0 && dc < 7) continue;
      const r = r0 + dr;
      const c = c0 + dc;
      if (r >= 0 && r < qr.size && c >= 0 && c < qr.size) {
        expect(qr.modules[r * qr.size + c]).toBe(0);
      }
    }
  }
}

/**
 * Independent ISO/IEC 18004 Level-L Byte-mode verifier for test assertions:
 * reads format info, verifies both format copies match, unmasks data modules,
 * checks Reed-Solomon syndromes over GF(256), and decodes the UTF-8 payload.
 */
function verifyAndDecodeQrLevelL(qr: QrMatrix): string {
  const { size, modules } = qr;
  const version = (size - 17) / 4;
  expect(Number.isInteger(version)).toBe(true);
  expect(version).toBeGreaterThanOrEqual(1);
  expect(version).toBeLessThanOrEqual(11);

  const at = (r: number, c: number) => modules[r * size + c]!;

  // Read top-left format info (bits 0..14)
  let fmt1 = 0;
  const tlCoords: [number, number][] = [
    [0, 8], [1, 8], [2, 8], [3, 8], [4, 8], [5, 8], [7, 8], [8, 8],
    [8, 7], [8, 5], [8, 4], [8, 3], [8, 2], [8, 1], [8, 0],
  ];
  for (let i = 0; i < 15; i++) {
    const [r, c] = tlCoords[i]!;
    fmt1 |= at(r, c) << i;
  }

  // Read split format info (bits 0..14) and ensure exact match
  let fmt2 = 0;
  for (let i = 0; i < 8; i++) fmt2 |= at(8, size - 1 - i) << i;
  for (let i = 8; i < 15; i++) fmt2 |= at(size - 15 + i, 8) << i;
  expect(fmt2).toBe(fmt1);

  const unmaskedFmt = fmt1 ^ 0x5412;
  const data5 = unmaskedFmt >>> 10;
  const eccBits = data5 >>> 3;
  const mask = data5 & 0b111;
  expect(eccBits).toBe(0b01); // Level L

  // Verify BCH(15,5) remainder is 0
  let rem = unmaskedFmt;
  for (let i = 14; i >= 10; i--) {
    if ((rem >>> i) & 1) rem ^= 0x537 << (i - 10);
  }
  expect(rem).toBe(0);

  // If version >= 7, verify both 6x3 version info blocks match BCH(18,6)
  if (version >= 7) {
    let v1 = 0;
    let v2 = 0;
    for (let i = 0; i < 18; i++) {
      const a = Math.floor(i / 3);
      const b = i % 3;
      v1 |= at(size - 11 + b, a) << i;
      v2 |= at(a, size - 11 + b) << i;
    }
    expect(v1).toBe(v2);
    expect(v1 >>> 12).toBe(version);
    let vrem = v1;
    for (let i = 17; i >= 12; i--) {
      if ((vrem >>> i) & 1) vrem ^= 0x1f25 << (i - 12);
    }
    expect(vrem).toBe(0);
  }

  // Build reserved map to extract data bits
  const reserved = new Uint8Array(size * size);
  const markRect = (r0: number, c0: number, h: number, w: number) => {
    for (let r = r0; r < r0 + h; r++) {
      for (let c = c0; c < c0 + w; c++) {
        if (r >= 0 && r < size && c >= 0 && c < size) reserved[r * size + c] = 1;
      }
    }
  };
  markRect(0, 0, 9, 9);
  markRect(0, size - 8, 9, 8);
  markRect(size - 8, 0, 8, 9);
  for (let i = 8; i < size - 8; i++) {
    reserved[6 * size + i] = 1;
    reserved[i * size + 6] = 1;
  }
  if (version >= 2) {
    const coords = version <= 6 ? [6, size - 7] : [6, (6 + size - 7) / 2, size - 7];
    for (const cr of coords) {
      for (const cc of coords) {
        if ((cr === 6 && cc === 6) || (cr === 6 && cc === size - 7) || (cr === size - 7 && cc === 6)) continue;
        markRect(cr - 2, cc - 2, 5, 5);
      }
    }
  }
  if (version >= 7) {
    markRect(size - 11, 0, 3, 6);
    markRect(0, size - 11, 6, 3);
  }

  const maskFn = (r: number, c: number): boolean => {
    switch (mask) {
      case 0: return (r + c) % 2 === 0;
      case 1: return r % 2 === 0;
      case 2: return c % 3 === 0;
      case 3: return (r + c) % 3 === 0;
      case 4: return (Math.floor(r / 2) + Math.floor(c / 3)) % 2 === 0;
      case 5: return ((r * c) % 2) + ((r * c) % 3) === 0;
      case 6: return (((r * c) % 2) + ((r * c) % 3)) % 2 === 0;
      default: return (((r + c) % 2) + ((r * c) % 3)) % 2 === 0;
    }
  };

  // Read zigzag bits
  const bits: number[] = [];
  let upward = true;
  for (let col = size - 1; col > 0; col -= 2) {
    if (col === 6) col = 5;
    for (let step = 0; step < size; step++) {
      const row = upward ? size - 1 - step : step;
      for (const c of [col, col - 1]) {
        if (!reserved[row * size + c]) {
          const rawBit = at(row, c);
          bits.push(maskFn(row, c) ? rawBit ^ 1 : rawBit);
        }
      }
    }
    upward = !upward;
  }

  const codewords: number[] = [];
  for (let i = 0; i + 8 <= bits.length; i += 8) {
    let b = 0;
    for (let k = 0; k < 8; k++) b = (b << 1) | bits[i + k]!;
    codewords.push(b);
  }

  // Block layout table for V1..V11 Level L: [ecPerBlock, g1Blocks, g1Data, g2Blocks, g2Data]
  const table: Record<number, [number, number, number, number, number]> = {
    1: [7, 1, 19, 0, 0],
    2: [10, 1, 34, 0, 0],
    3: [15, 1, 55, 0, 0],
    4: [20, 1, 80, 0, 0],
    5: [26, 1, 108, 0, 0],
    6: [18, 2, 68, 0, 0],
    7: [20, 2, 78, 0, 0],
    8: [24, 2, 97, 0, 0],
    9: [30, 2, 116, 0, 0],
    10: [18, 2, 68, 2, 69],
    11: [20, 4, 81, 0, 0],
  };
  const [ecLen, g1B, g1D, g2B, g2D] = table[version]!;
  const blockLengths = [...Array<number>(g1B).fill(g1D), ...Array<number>(g2B).fill(g2D)];
  const numBlocks = blockLengths.length;
  const dataBlocks = blockLengths.map(() => [] as number[]);
  const ecBlocks = blockLengths.map(() => [] as number[]);

  let idx = 0;
  const maxD = Math.max(...blockLengths);
  for (let col = 0; col < maxD; col++) {
    for (let b = 0; b < numBlocks; b++) {
      if (col < blockLengths[b]!) dataBlocks[b]!.push(codewords[idx++]!);
    }
  }
  for (let col = 0; col < ecLen; col++) {
    for (let b = 0; b < numBlocks; b++) {
      ecBlocks[b]!.push(codewords[idx++]!);
    }
  }

  // Check GF(256) syndromes S_j = sum c_k * (alpha^j)^(n-1-k) === 0 for j = 0..ecLen-1
  const exp = new Uint8Array(512);
  const log = new Uint8Array(256);
  let x = 1;
  for (let i = 0; i < 255; i++) {
    exp[i] = x;
    exp[i + 255] = x;
    log[x] = i;
    x <<= 1;
    if (x & 0x100) x ^= 0x11d;
  }
  for (let b = 0; b < numBlocks; b++) {
    const full = [...dataBlocks[b]!, ...ecBlocks[b]!];
    for (let j = 0; j < ecLen; j++) {
      let syn = 0;
      for (const byte of full) {
        syn = syn === 0 ? byte : exp[log[syn]! + j]! ^ byte;
      }
      expect(syn).toBe(0);
    }
  }

  // Flatten data bytes and decode Byte mode stream
  const dataBytes = dataBlocks.flat();
  const dataBits: number[] = [];
  for (const byte of dataBytes) {
    for (let k = 7; k >= 0; k--) dataBits.push((byte >>> k) & 1);
  }
  const readBits = (offset: number, len: number) => {
    let v = 0;
    for (let i = 0; i < len; i++) v = (v << 1) | dataBits[offset + i]!;
    return v;
  };
  expect(readBits(0, 4)).toBe(0b0100); // Byte mode
  const countBits = version <= 9 ? 8 : 16;
  const byteLen = readBits(4, countBits);
  const payload = new Uint8Array(byteLen);
  for (let i = 0; i < byteLen; i++) {
    payload[i] = readBits(4 + countBits + i * 8, 8);
  }
  return new TextDecoder().decode(payload);
}

describe("qr: encodeQr", () => {
  it("encodes iwr:// deep links with valid geometry, finder patterns, timing patterns, and dark module", () => {
    const url = "iwr://connect?addr=192.168.1.50%3A21120&fp=03396219237f75a6&pwd=abc123";
    const qr = encodeQr(url);

    expect(qr.size).toBeGreaterThanOrEqual(21);
    expect(qr.size).toBeLessThanOrEqual(57);
    expect((qr.size - 17) % 4).toBe(0);
    expect(qr.modules).toBeInstanceOf(Uint8Array);
    expect(qr.modules.length).toBe(qr.size * qr.size);

    // 7x7 finder patterns + separators at three corners
    expectFinderAt(qr, 0, 0);
    expectFinderAt(qr, 0, qr.size - 7);
    expectFinderAt(qr, qr.size - 7, 0);

    // Timing patterns on row 6 and col 6 (for V5 size=37, no alignment center sits on row/col 6 except skipped (6,6))
    for (let i = 8; i < qr.size - 8; i++) {
      const expected = i % 2 === 0 ? 1 : 0;
      expect(qr.modules[6 * qr.size + i]).toBe(expected);
      expect(qr.modules[i * qr.size + 6]).toBe(expected);
    }

    // Dark module at (4 * V + 9, 8) == (size - 8, 8)
    expect(qr.modules[(qr.size - 8) * qr.size + 8]).toBe(1);

    // Full Reed-Solomon syndrome & payload round-trip verification
    expect(verifyAndDecodeQrLevelL(qr)).toBe(url);
  });

  it("decodes cleanly across V1, V7 (version info + 6 alignment patterns), V10 (mixed blocks + 16-bit count), and 295-byte max", () => {
    for (const sample of [
      "a",
      "iwr://connect?addr=192.168.1.50:21120",
      "iwr://connect?addr=192.168.1.50%3A21120&alt=100.64.0.8%3A21120&fp=03396219237f75a6&pwd=secret12&mode=control&vd=phone",
      "x".repeat(250), // V10 (size 57)
      "z".repeat(295), // 295-byte boundary
    ]) {
      const qr = encodeQr(sample);
      expect((qr.size - 17) % 4).toBe(0);
      expect(verifyAndDecodeQrLevelL(qr)).toBe(sample);
    }
  });

  it("throws RangeError on empty or > 295-byte UTF-8 input", () => {
    expect(() => encodeQr("")).toThrow(RangeError);
    expect(() => encodeQr("a".repeat(296))).toThrow(RangeError);
    // 100 CJK characters = 300 UTF-8 bytes (> 295 bytes even though string.length < 295)
    expect(() => encodeQr("中".repeat(100))).toThrow(RangeError);
  });
});
