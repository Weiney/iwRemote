/**
 * Pure TypeScript ISO/IEC 18004 Byte-mode QR Code encoder (ECC Level L).
 * Supports UTF-8 payloads from 1..295 bytes with zero external dependencies.
 */

export interface QrMatrix {
  size: number;
  /** Row-major `size * size` grid (`1` = dark module, `0` = light module). */
  modules: Uint8Array;
}

const MAX_QR_UTF8_BYTES = 295;

interface VersionSpec {
  version: number;
  totalData: number;
  ecPerBlock: number;
  g1Blocks: number;
  g1Data: number;
  g2Blocks: number;
  g2Data: number;
}

/** ISO/IEC 18004 Table 7 — ECC Level L codeword & Reed-Solomon block definitions. */
const VERSION_SPECS_L: readonly VersionSpec[] = [
  { version: 1, totalData: 19, ecPerBlock: 7, g1Blocks: 1, g1Data: 19, g2Blocks: 0, g2Data: 0 },
  { version: 2, totalData: 34, ecPerBlock: 10, g1Blocks: 1, g1Data: 34, g2Blocks: 0, g2Data: 0 },
  { version: 3, totalData: 55, ecPerBlock: 15, g1Blocks: 1, g1Data: 55, g2Blocks: 0, g2Data: 0 },
  { version: 4, totalData: 80, ecPerBlock: 20, g1Blocks: 1, g1Data: 80, g2Blocks: 0, g2Data: 0 },
  { version: 5, totalData: 108, ecPerBlock: 26, g1Blocks: 1, g1Data: 108, g2Blocks: 0, g2Data: 0 },
  { version: 6, totalData: 136, ecPerBlock: 18, g1Blocks: 2, g1Data: 68, g2Blocks: 0, g2Data: 0 },
  { version: 7, totalData: 156, ecPerBlock: 20, g1Blocks: 2, g1Data: 78, g2Blocks: 0, g2Data: 0 },
  { version: 8, totalData: 194, ecPerBlock: 24, g1Blocks: 2, g1Data: 97, g2Blocks: 0, g2Data: 0 },
  { version: 9, totalData: 232, ecPerBlock: 30, g1Blocks: 2, g1Data: 116, g2Blocks: 0, g2Data: 0 },
  { version: 10, totalData: 274, ecPerBlock: 18, g1Blocks: 2, g1Data: 68, g2Blocks: 2, g2Data: 69 },
  { version: 11, totalData: 324, ecPerBlock: 20, g1Blocks: 4, g1Data: 81, g2Blocks: 0, g2Data: 0 },
];

// GF(256) log/antilog tables modulo primitive polynomial x^8 + x^4 + x^3 + x^2 + 1 (0x11d)
const GF_EXP = new Uint8Array(512);
const GF_LOG = new Uint8Array(256);
{
  let x = 1;
  for (let i = 0; i < 255; i++) {
    GF_EXP[i] = x;
    GF_EXP[i + 255] = x;
    GF_LOG[x] = i;
    x <<= 1;
    if (x & 0x100) x ^= 0x11d;
  }
}

function gfMul(a: number, b: number): number {
  return a === 0 || b === 0 ? 0 : GF_EXP[GF_LOG[a]! + GF_LOG[b]!]!;
}

const generatorCache = new Map<number, Uint8Array>();

function getGeneratorPoly(degree: number): Uint8Array {
  const cached = generatorCache.get(degree);
  if (cached) return cached;
  let poly = new Uint8Array([1]);
  for (let i = 0; i < degree; i++) {
    const next = new Uint8Array(poly.length + 1);
    const root = GF_EXP[i]!;
    for (let j = 0; j < poly.length; j++) {
      next[j]! ^= poly[j]!;
      next[j + 1]! ^= gfMul(poly[j]!, root);
    }
    poly = next;
  }
  const lower = poly.slice(1);
  generatorCache.set(degree, lower);
  return lower;
}

function reedSolomonRemainder(data: Uint8Array, ecLen: number): Uint8Array {
  const gen = getGeneratorPoly(ecLen);
  const rem = new Uint8Array(ecLen);
  for (let i = 0; i < data.length; i++) {
    const factor = data[i]! ^ rem[0]!;
    rem.copyWithin(0, 1);
    rem[ecLen - 1] = 0;
    if (factor !== 0) {
      for (let j = 0; j < ecLen; j++) {
        rem[j]! ^= gfMul(gen[j]!, factor);
      }
    }
  }
  return rem;
}

function selectVersion(byteLen: number): VersionSpec {
  for (const spec of VERSION_SPECS_L) {
    const countBits = spec.version <= 9 ? 8 : 16;
    if (4 + countBits + byteLen * 8 <= spec.totalData * 8) {
      return spec;
    }
  }
  throw new RangeError(`QR payload too large: ${byteLen} bytes`);
}

function encodeDataCodewords(bytes: Uint8Array, spec: VersionSpec): Uint8Array {
  const capacityBits = spec.totalData * 8;
  const countBits = spec.version <= 9 ? 8 : 16;
  const bits: number[] = [];
  const pushBits = (val: number, len: number) => {
    for (let i = len - 1; i >= 0; i--) bits.push((val >>> i) & 1);
  };

  // Byte mode indicator (0100) + character count + payload bytes
  pushBits(0b0100, 4);
  pushBits(bytes.length, countBits);
  for (let i = 0; i < bytes.length; i++) pushBits(bytes[i]!, 8);

  // Terminator (up to 4 zero bits) + pad to byte boundary
  const term = Math.min(4, capacityBits - bits.length);
  pushBits(0, term);
  const rem = (8 - (bits.length % 8)) % 8;
  pushBits(0, rem);

  const out = new Uint8Array(spec.totalData);
  const usedBytes = bits.length >>> 3;
  for (let i = 0; i < usedBytes; i++) {
    let b = 0;
    for (let k = 0; k < 8; k++) b = (b << 1) | bits[i * 8 + k]!;
    out[i] = b;
  }
  for (let i = usedBytes; i < spec.totalData; i++) {
    out[i] = (i - usedBytes) % 2 === 0 ? 0xec : 0x11;
  }
  return out;
}

function interleaveCodewords(data: Uint8Array, spec: VersionSpec): Uint8Array {
  const dataBlocks: Uint8Array[] = [];
  const ecBlocks: Uint8Array[] = [];
  let offset = 0;
  for (let i = 0; i < spec.g1Blocks; i++) {
    const block = data.subarray(offset, offset + spec.g1Data);
    offset += spec.g1Data;
    dataBlocks.push(block);
    ecBlocks.push(reedSolomonRemainder(block, spec.ecPerBlock));
  }
  for (let i = 0; i < spec.g2Blocks; i++) {
    const block = data.subarray(offset, offset + spec.g2Data);
    offset += spec.g2Data;
    dataBlocks.push(block);
    ecBlocks.push(reedSolomonRemainder(block, spec.ecPerBlock));
  }

  const totalBlocks = dataBlocks.length;
  const out = new Uint8Array(spec.totalData + totalBlocks * spec.ecPerBlock);
  let pos = 0;
  const maxDataLen = Math.max(spec.g1Data, spec.g2Data);
  for (let col = 0; col < maxDataLen; col++) {
    for (let b = 0; b < totalBlocks; b++) {
      const blk = dataBlocks[b]!;
      if (col < blk.length) out[pos++] = blk[col]!;
    }
  }
  for (let col = 0; col < spec.ecPerBlock; col++) {
    for (let b = 0; b < totalBlocks; b++) {
      out[pos++] = ecBlocks[b]![col]!;
    }
  }
  return out;
}

function alignmentCenters(version: number, size: number): number[] {
  if (version === 1) return [];
  if (version <= 6) return [6, size - 7];
  return [6, (6 + size - 7) / 2, size - 7];
}

function writeFormatInfo(modules: Uint8Array, reserved: Uint8Array | null, size: number, mask: number): void {
  // ECC Level L = 0b01; BCH(15, 5) with generator 0x537 and XOR mask 0x5412
  const data5 = (0b01 << 3) | mask;
  let rem = data5 << 10;
  for (let i = 14; i >= 10; i--) {
    if ((rem >>> i) & 1) rem ^= 0x537 << (i - 10);
  }
  const bits = ((data5 << 10) | rem) ^ 0x5412;

  const set = (r: number, c: number, bit: number) => {
    modules[r * size + c] = bit;
    if (reserved) reserved[r * size + c] = 1;
  };

  // Top-left copy
  for (let i = 0; i <= 5; i++) set(i, 8, (bits >>> i) & 1);
  set(7, 8, (bits >>> 6) & 1);
  set(8, 8, (bits >>> 7) & 1);
  set(8, 7, (bits >>> 8) & 1);
  for (let i = 9; i <= 14; i++) set(8, 14 - i, (bits >>> i) & 1);

  // Split top-right & bottom-left copy
  for (let i = 0; i <= 7; i++) set(8, size - 1 - i, (bits >>> i) & 1);
  for (let i = 8; i <= 14; i++) set(size - 15 + i, 8, (bits >>> i) & 1);
}

function writeVersionInfo(modules: Uint8Array, reserved: Uint8Array, size: number, version: number): void {
  if (version < 7) return;
  let rem = version << 12;
  for (let i = 17; i >= 12; i--) {
    if ((rem >>> i) & 1) rem ^= 0x1f25 << (i - 12);
  }
  const bits = (version << 12) | rem;
  for (let i = 0; i < 18; i++) {
    const bit = (bits >>> i) & 1;
    const a = Math.floor(i / 3);
    const b = i % 3;
    const idx1 = (size - 11 + b) * size + a;
    const idx2 = a * size + (size - 11 + b);
    modules[idx1] = bit;
    modules[idx2] = bit;
    reserved[idx1] = 1;
    reserved[idx2] = 1;
  }
}

function placeFunctionPatterns(version: number, size: number): { modules: Uint8Array; reserved: Uint8Array } {
  const modules = new Uint8Array(size * size);
  const reserved = new Uint8Array(size * size);

  const setFn = (r: number, c: number, dark: boolean) => {
    if (r < 0 || r >= size || c < 0 || c >= size) return;
    const idx = r * size + c;
    modules[idx] = dark ? 1 : 0;
    reserved[idx] = 1;
  };

  // Finder patterns (7x7) + 1-module white separators at three corners
  for (const [r0, c0] of [
    [0, 0],
    [0, size - 7],
    [size - 7, 0],
  ] as const) {
    for (let dr = -1; dr <= 7; dr++) {
      for (let dc = -1; dc <= 7; dc++) {
        const inFinder = dr >= 0 && dr < 7 && dc >= 0 && dc < 7;
        const dark = inFinder && Math.max(Math.abs(dr - 3), Math.abs(dc - 3)) !== 2;
        setFn(r0 + dr, c0 + dc, dark);
      }
    }
  }

  // Timing patterns along row 6 and col 6
  for (let i = 8; i < size - 8; i++) {
    setFn(6, i, i % 2 === 0);
    setFn(i, 6, i % 2 === 0);
  }

  // Alignment patterns (5x5), skipping finder-overlapping corners
  const centers = alignmentCenters(version, size);
  for (const cr of centers) {
    for (const cc of centers) {
      if ((cr === 6 && cc === 6) || (cr === 6 && cc === size - 7) || (cr === size - 7 && cc === 6)) continue;
      for (let dr = -2; dr <= 2; dr++) {
        for (let dc = -2; dc <= 2; dc++) {
          setFn(cr + dr, cc + dc, Math.max(Math.abs(dr), Math.abs(dc)) !== 1);
        }
      }
    }
  }

  // Dark module + reserve format/version areas
  setFn(size - 8, 8, true);
  writeFormatInfo(modules, reserved, size, 0);
  writeVersionInfo(modules, reserved, size, version);

  return { modules, reserved };
}

function placeCodewordsZigzag(modules: Uint8Array, reserved: Uint8Array, size: number, codewords: Uint8Array): void {
  let bitIdx = 0;
  const totalBits = codewords.length * 8;
  let upward = true;

  for (let col = size - 1; col > 0; col -= 2) {
    if (col === 6) col = 5; // skip vertical timing column
    for (let step = 0; step < size; step++) {
      const row = upward ? size - 1 - step : step;
      for (let dx = 0; dx < 2; dx++) {
        const c = col - dx;
        const idx = row * size + c;
        if (!reserved[idx]) {
          let bit = 0;
          if (bitIdx < totalBits) {
            bit = (codewords[bitIdx >>> 3]! >>> (7 - (bitIdx & 7))) & 1;
            bitIdx++;
          }
          modules[idx] = bit;
        }
      }
    }
    upward = !upward;
  }
}

function maskBit(mask: number, r: number, c: number): boolean {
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
}

function computePenalty(modules: Uint8Array, size: number): number {
  let penalty = 0;

  // N1 (runs >= 5) + N3 (1:1:3:1:1 finder-like with 4 light margin) across rows & cols
  for (let i = 0; i < size; i++) {
    let rowRunColor = -1;
    let rowRunLen = 0;
    let colRunColor = -1;
    let colRunLen = 0;
    let rowWindow = 0;
    let colWindow = 0;

    for (let j = 0; j < size; j++) {
      const rv = modules[i * size + j]!;
      if (rv === rowRunColor) {
        rowRunLen++;
        if (rowRunLen === 5) penalty += 3;
        else if (rowRunLen > 5) penalty += 1;
      } else {
        rowRunColor = rv;
        rowRunLen = 1;
      }
      rowWindow = ((rowWindow << 1) & 0x7ff) | rv;
      if (j >= 10 && (rowWindow === 0x05d || rowWindow === 0x5d0)) penalty += 40;

      const cv = modules[j * size + i]!;
      if (cv === colRunColor) {
        colRunLen++;
        if (colRunLen === 5) penalty += 3;
        else if (colRunLen > 5) penalty += 1;
      } else {
        colRunColor = cv;
        colRunLen = 1;
      }
      colWindow = ((colWindow << 1) & 0x7ff) | cv;
      if (j >= 10 && (colWindow === 0x05d || colWindow === 0x5d0)) penalty += 40;
    }
  }

  // N2: 2x2 same-color blocks
  for (let r = 0; r < size - 1; r++) {
    for (let c = 0; c < size - 1; c++) {
      const v = modules[r * size + c]!;
      if (
        v === modules[r * size + c + 1] &&
        v === modules[(r + 1) * size + c] &&
        v === modules[(r + 1) * size + c + 1]
      ) {
        penalty += 3;
      }
    }
  }

  // N4: dark module balance
  let dark = 0;
  const total = size * size;
  for (let i = 0; i < total; i++) dark += modules[i]!;
  const k = Math.floor(Math.abs(dark * 20 - total * 10) / total);
  penalty += k * 10;

  return penalty;
}

export function encodeQr(text: string): QrMatrix {
  if (typeof text !== "string") {
    throw new RangeError("QR input must be a string");
  }
  const bytes = new TextEncoder().encode(text);
  if (bytes.length === 0 || bytes.length > MAX_QR_UTF8_BYTES) {
    throw new RangeError(`QR UTF-8 payload length must be 1..${MAX_QR_UTF8_BYTES} bytes (got ${bytes.length})`);
  }

  const spec = selectVersion(bytes.length);
  const size = 17 + spec.version * 4;
  const dataCodewords = encodeDataCodewords(bytes, spec);
  const interleaved = interleaveCodewords(dataCodewords, spec);

  const { modules: baseModules, reserved } = placeFunctionPatterns(spec.version, size);
  placeCodewordsZigzag(baseModules, reserved, size, interleaved);

  let bestMask = 0;
  let bestPenalty = Number.POSITIVE_INFINITY;
  let bestModules = baseModules;

  for (let mask = 0; mask < 8; mask++) {
    const candidate = new Uint8Array(baseModules);
    for (let r = 0; r < size; r++) {
      for (let c = 0; c < size; c++) {
        const idx = r * size + c;
        if (!reserved[idx] && maskBit(mask, r, c)) {
          candidate[idx]! ^= 1;
        }
      }
    }
    writeFormatInfo(candidate, null, size, mask);
    const score = computePenalty(candidate, size);
    if (score < bestPenalty) {
      bestPenalty = score;
      bestMask = mask;
      bestModules = candidate;
    }
  }

  writeFormatInfo(bestModules, null, size, bestMask);
  return { size, modules: bestModules };
}
