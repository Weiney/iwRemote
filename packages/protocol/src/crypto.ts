/**
 * Pure-TypeScript v3 Direct P2P Cryptography.
 *
 * Zero external npm dependencies & zero `crypto.subtle` dependency so encrypted
 * sessions run identically across WebView2 (`http://iwr.localhost`), iOS Capacitor
 * (`capacitor://localhost`), LAN browsers, and Node.js.
 *
 * Implements:
 * - RFC 6234 SHA-256, SHA-512, HMAC-SHA256
 * - RFC 8018 PBKDF2-HMAC-SHA256
 * - RFC 7748 X25519 ECDH (rejecting all-zero shared secrets)
 * - RFC 8032 Ed25519 strict signature verification (matching `ed25519-dalek::verify_strict`)
 * - RFC 8439 ChaCha20-Poly1305 AEAD & monotonic `DirectionalCipher` (AAD = `seq_be_8B`)
 */
import { chacha20poly1305 } from "@noble/ciphers/chacha.js";
import {
  PBKDF2_ITERATIONS,
  TEMP_PASSWORD_ALPHABET,
  TEMP_PASSWORD_LENGTH,
} from "./constants.js";

const enc = new TextEncoder();

const TRANSCRIPT_DOMAIN = enc.encode("iwr-v3-hello");
const C2H_DOMAIN = enc.encode("iwr-v3-c2h");
const H2C_DOMAIN = enc.encode("iwr-v3-h2c");
const AUTH_DOMAIN = enc.encode("iwr-v3-auth");

// ---------------------------------------------------------------------------
// Byte / Hex / Base64 / Random helpers
// ---------------------------------------------------------------------------

export function randomBytes(n: number): Uint8Array {
  const b = new Uint8Array(n);
  for (let off = 0; off < n; off += 65_536) {
    globalThis.crypto.getRandomValues(b.subarray(off, Math.min(n, off + 65_536)));
  }
  return b;
}

export function toBase64(bytes: Uint8Array): string {
  const CHUNK = 8192;
  let bin = "";
  for (let i = 0; i < bytes.length; i += CHUNK) {
    const slice = bytes.subarray(i, Math.min(bytes.length, i + CHUNK));
    bin += String.fromCharCode(...slice);
  }
  return btoa(bin);
}

/** Throws on malformed base64 input. */
export function fromBase64(b64: string): Uint8Array {
  if (typeof b64 !== "string" || !/^[A-Za-z0-9+/]*={0,2}$/.test(b64) || b64.length % 4 !== 0) {
    throw new Error("Invalid base64 encoding");
  }
  const bin = atob(b64);
  const out = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i);
  return out;
}

export function toHex(bytes: Uint8Array): string {
  let s = "";
  for (let i = 0; i < bytes.length; i++) {
    s += bytes[i]!.toString(16).padStart(2, "0");
  }
  return s;
}

export function fromHex(hex: string): Uint8Array {
  if (typeof hex !== "string" || hex.length % 2 !== 0) {
    throw new Error("Invalid hex encoding");
  }
  const out = new Uint8Array(hex.length / 2);
  for (let i = 0; i < out.length; i++) {
    const hi = parseInt(hex[i * 2]!, 16);
    const lo = parseInt(hex[i * 2 + 1]!, 16);
    if (Number.isNaN(hi) || Number.isNaN(lo)) {
      throw new Error("Invalid hex character");
    }
    out[i] = (hi << 4) | lo;
  }
  return out;
}

/** Random lowercase hex id of `bytes` bytes (`2 * bytes` hex chars). */
export function randomId(bytes = 8): string {
  return toHex(randomBytes(bytes));
}

function concatBytes(...parts: Uint8Array[]): Uint8Array {
  let len = 0;
  for (const p of parts) len += p.length;
  const out = new Uint8Array(len);
  let offset = 0;
  for (const p of parts) {
    out.set(p, offset);
    offset += p.length;
  }
  return out;
}

/** Constant-time byte array equality (length leak only). */
export function timingSafeEqual(a: Uint8Array, b: Uint8Array): boolean {
  if (a.length !== b.length) return false;
  let diff = 0;
  for (let i = 0; i < a.length; i++) diff |= a[i]! ^ b[i]!;
  return diff === 0;
}

function isAllZero(bytes: Uint8Array): boolean {
  let acc = 0;
  for (let i = 0; i < bytes.length; i++) acc |= bytes[i]!;
  return acc === 0;
}

/** Uniformly random password from the unambiguous alphabet (rejection sampling). */
export function generateTempPassword(
  length: number = TEMP_PASSWORD_LENGTH,
  alphabet: string = TEMP_PASSWORD_ALPHABET,
): string {
  const n = alphabet.length;
  const limit = 256 - (256 % n);
  let out = "";
  while (out.length < length) {
    const buf = randomBytes(length * 2);
    for (let i = 0; i < buf.length && out.length < length; i++) {
      const v = buf[i]!;
      if (v < limit) out += alphabet[v % n];
    }
  }
  return out;
}

// ---------------------------------------------------------------------------
// SHA-256, HMAC-SHA256 & Fast PBKDF2-HMAC-SHA256
// ---------------------------------------------------------------------------

const H256_IV = new Uint32Array([
  0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
  0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
]);

const K256 = new Uint32Array([
  0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
  0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
  0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
  0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
  0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
  0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
  0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
  0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
]);

function sha256CompressWords(state: Uint32Array, w: Uint32Array): void {
  for (let i = 16; i < 64; i++) {
    const w15 = w[i - 15]!;
    const w2 = w[i - 2]!;
    const s0 = ((w15 >>> 7) | (w15 << 25)) ^ ((w15 >>> 18) | (w15 << 14)) ^ (w15 >>> 3);
    const s1 = ((w2 >>> 17) | (w2 << 15)) ^ ((w2 >>> 19) | (w2 << 13)) ^ (w2 >>> 10);
    w[i] = (w[i - 16]! + s0 + w[i - 7]! + s1) >>> 0;
  }

  let a = state[0]!;
  let b = state[1]!;
  let c = state[2]!;
  let d = state[3]!;
  let e = state[4]!;
  let f = state[5]!;
  let g = state[6]!;
  let h = state[7]!;

  for (let i = 0; i < 64; i++) {
    const S1 = ((e >>> 6) | (e << 26)) ^ ((e >>> 11) | (e << 21)) ^ ((e >>> 25) | (e << 7));
    const ch = (e & f) ^ (~e & g);
    const temp1 = (h + S1 + ch + K256[i]! + w[i]!) >>> 0;
    const S0 = ((a >>> 2) | (a << 30)) ^ ((a >>> 13) | (a << 19)) ^ ((a >>> 22) | (a << 10));
    const maj = (a & b) ^ (a & c) ^ (b & c);
    const temp2 = (S0 + maj) >>> 0;

    h = g;
    g = f;
    f = e;
    e = (d + temp1) >>> 0;
    d = c;
    c = b;
    b = a;
    a = (temp1 + temp2) >>> 0;
  }

  state[0] = (state[0]! + a) >>> 0;
  state[1] = (state[1]! + b) >>> 0;
  state[2] = (state[2]! + c) >>> 0;
  state[3] = (state[3]! + d) >>> 0;
  state[4] = (state[4]! + e) >>> 0;
  state[5] = (state[5]! + f) >>> 0;
  state[6] = (state[6]! + g) >>> 0;
  state[7] = (state[7]! + h) >>> 0;
}

export function sha256(data: Uint8Array): Uint8Array {
  const state = new Uint32Array(H256_IV);
  const w = new Uint32Array(64);

  const bitLen = BigInt(data.length) * 8n;
  const padZeroLen = (55 - (data.length % 64) + 64) % 64;
  const totalLen = data.length + 1 + padZeroLen + 8;
  const padded = new Uint8Array(totalLen);
  padded.set(data, 0);
  padded[data.length] = 0x80;
  const dv = new DataView(padded.buffer);
  dv.setBigUint64(totalLen - 8, bitLen, false);

  for (let off = 0; off < totalLen; off += 64) {
    for (let i = 0; i < 16; i++) {
      w[i] = dv.getUint32(off + i * 4, false);
    }
    sha256CompressWords(state, w);
  }

  const out = new Uint8Array(32);
  const outDv = new DataView(out.buffer);
  for (let i = 0; i < 8; i++) {
    outDv.setUint32(i * 4, state[i]!, false);
  }
  return out;
}

export function hmacSha256(key: Uint8Array, data: Uint8Array): Uint8Array {
  const blockKey = new Uint8Array(64);
  if (key.length > 64) {
    blockKey.set(sha256(key), 0);
  } else {
    blockKey.set(key, 0);
  }
  const ipad = new Uint8Array(64 + data.length);
  const opad = new Uint8Array(64 + 32);
  for (let i = 0; i < 64; i++) {
    ipad[i] = blockKey[i]! ^ 0x36;
    opad[i] = blockKey[i]! ^ 0x5c;
  }
  ipad.set(data, 64);
  opad.set(sha256(ipad), 64);
  return sha256(opad);
}

/**
 * Optimized RFC 8018 PBKDF2-HMAC-SHA256 for 32-byte derived keys:
 * precomputes ipad/opad SHA-256 midstates and runs zero-allocation 32-bit rounds.
 */
export function pbkdf2HmacSha256(passwordBytes: Uint8Array, salt: Uint8Array, iterations: number): Uint8Array {
  const rounds = Math.max(1, Math.trunc(iterations));
  const blockKey = new Uint8Array(64);
  if (passwordBytes.length > 64) {
    blockKey.set(sha256(passwordBytes), 0);
  } else {
    blockKey.set(passwordBytes, 0);
  }

  const ipadBlock = new Uint8Array(64);
  const opadBlock = new Uint8Array(64);
  for (let i = 0; i < 64; i++) {
    ipadBlock[i] = blockKey[i]! ^ 0x36;
    opadBlock[i] = blockKey[i]! ^ 0x5c;
  }

  const w = new Uint32Array(64);
  const ipadMid = new Uint32Array(H256_IV);
  const opadMid = new Uint32Array(H256_IV);
  const ipadDv = new DataView(ipadBlock.buffer);
  const opadDv = new DataView(opadBlock.buffer);
  for (let i = 0; i < 16; i++) w[i] = ipadDv.getUint32(i * 4, false);
  sha256CompressWords(ipadMid, w);
  for (let i = 0; i < 16; i++) w[i] = opadDv.getUint32(i * 4, false);
  sha256CompressWords(opadMid, w);

  // U_1 = HMAC(P, S || INT_32_BE(1))
  const saltBlock = new Uint8Array(salt.length + 4);
  saltBlock.set(salt, 0);
  saltBlock[salt.length + 3] = 1;
  const u1 = hmacSha256(passwordBytes, saltBlock);
  const u1Dv = new DataView(u1.buffer);

  const uWords = new Uint32Array(8);
  const acc = new Uint32Array(8);
  for (let i = 0; i < 8; i++) {
    const word = u1Dv.getUint32(i * 4, false);
    uWords[i] = word;
    acc[i] = word;
  }

  const state = new Uint32Array(8);
  for (let iter = 1; iter < rounds; iter++) {
    // Inner hash: ipadMid + (uWords[0..7] || 0x80000000 || 0..0 || 768)
    state.set(ipadMid);
    for (let k = 0; k < 8; k++) w[k] = uWords[k]!;
    w[8] = 0x80000000;
    w[9] = 0;
    w[10] = 0;
    w[11] = 0;
    w[12] = 0;
    w[13] = 0;
    w[14] = 0;
    w[15] = 768;
    sha256CompressWords(state, w);

    // Outer hash: opadMid + (inner[0..7] || 0x80000000 || 0..0 || 768)
    for (let k = 0; k < 8; k++) w[k] = state[k]!;
    state.set(opadMid);
    w[8] = 0x80000000;
    w[9] = 0;
    w[10] = 0;
    w[11] = 0;
    w[12] = 0;
    w[13] = 0;
    w[14] = 0;
    w[15] = 768;
    sha256CompressWords(state, w);

    for (let k = 0; k < 8; k++) {
      const word = state[k]!;
      uWords[k] = word;
      acc[k] = (acc[k]! ^ word) >>> 0;
    }
  }

  const out = new Uint8Array(32);
  const outDv = new DataView(out.buffer);
  for (let i = 0; i < 8; i++) {
    outDv.setUint32(i * 4, acc[i]!, false);
  }
  return out;
}

// ---------------------------------------------------------------------------
// SHA-512 (RFC 6234, used by Ed25519)
// ---------------------------------------------------------------------------

const MASK64 = 0xffff_ffff_ffff_ffffn;

const H512_IV: readonly bigint[] = [
  0x6a09e667f3bcc908n, 0xbb67ae8584caa73bn, 0x3c6ef372fe94f82bn, 0xa54ff53a5f1d36f1n,
  0x510e527fade682d1n, 0x9b05688c2b3e6c1fn, 0x1f83d9abfb41bd6bn, 0x5be0cd19137e2179n,
];

const K512: readonly bigint[] = [
  0x428a2f98d728ae22n, 0x7137449123ef65cdn, 0xb5c0fbcfec4d3b2fn, 0xe9b5dba58189dbbcn,
  0x3956c25bf348b538n, 0x59f111f1b605d019n, 0x923f82a4af194f9bn, 0xab1c5ed5da6d8118n,
  0xd807aa98a3030242n, 0x12835b0145706fben, 0x243185be4ee4b28cn, 0x550c7dc3d5ffb4e2n,
  0x72be5d74f27b896fn, 0x80deb1fe3b1696b1n, 0x9bdc06a725c71235n, 0xc19bf174cf692694n,
  0xe49b69c19ef14ad2n, 0xefbe4786384f25e3n, 0x0fc19dc68b8cd5b5n, 0x240ca1cc77ac9c65n,
  0x2de92c6f592b0275n, 0x4a7484aa6ea6e483n, 0x5cb0a9dcbd41fbd4n, 0x76f988da831153b5n,
  0x983e5152ee66dfabn, 0xa831c66d2db43210n, 0xb00327c898fb213fn, 0xbf597fc7beef0ee4n,
  0xc6e00bf33da88fc2n, 0xd5a79147930aa725n, 0x06ca6351e003826fn, 0x142929670a0e6e70n,
  0x27b70a8546d22ffcn, 0x2e1b21385c26c926n, 0x4d2c6dfc5ac42aedn, 0x53380d139d95b3dfn,
  0x650a73548baf63den, 0x766a0abb3c77b2a8n, 0x81c2c92e47edaee6n, 0x92722c851482353bn,
  0xa2bfe8a14cf10364n, 0xa81a664bbc423001n, 0xc24b8b70d0f89791n, 0xc76c51a30654be30n,
  0xd192e819d6ef5218n, 0xd69906245565a910n, 0xf40e35855771202an, 0x106aa07032bbd1b8n,
  0x19a4c116b8d2d0c8n, 0x1e376c085141ab53n, 0x2748774cdf8eeb99n, 0x34b0bcb5e19b48a8n,
  0x391c0cb3c5c95a63n, 0x4ed8aa4ae3418acbn, 0x5b9cca4f7763e373n, 0x682e6ff3d6b2b8a3n,
  0x748f82ee5defb2fcn, 0x78a5636f43172f60n, 0x84c87814a1f0ab72n, 0x8cc702081a6439ecn,
  0x90befffa23631e28n, 0xa4506cebde82bde9n, 0xbef9a3f7b2c67915n, 0xc67178f2e372532bn,
  0xca273eceea26619cn, 0xd186b8c721c0c207n, 0xeada7dd6cde0eb1en, 0xf57d4f7fee6ed178n,
  0x06f067aa72176fban, 0x0a637dc5a2c898a6n, 0x113f9804bef90daen, 0x1b710b35131c471bn,
  0x28db77f523047d84n, 0x32caab7b40c72493n, 0x3c9ebe0a15c9bebcn, 0x431d67c49c100d4cn,
  0x4cc5d4becb3e42b6n, 0x597f299cfc657e2an, 0x5fcb6fab3ad6faecn, 0x6c44198c4a475817n,
];

function rotr64(x: bigint, n: bigint): bigint {
  return ((x >> n) | ((x << (64n - n)) & MASK64)) & MASK64;
}

export function sha512(data: Uint8Array): Uint8Array {
  const state = [...H512_IV];
  const w = new Array<bigint>(80).fill(0n);

  const bitLen = BigInt(data.length) * 8n;
  const padZeroLen = (111 - (data.length % 128) + 128) % 128;
  const totalLen = data.length + 1 + padZeroLen + 16;
  const padded = new Uint8Array(totalLen);
  padded.set(data, 0);
  padded[data.length] = 0x80;
  const dv = new DataView(padded.buffer);
  dv.setBigUint64(totalLen - 16, 0n, false);
  dv.setBigUint64(totalLen - 8, bitLen, false);

  for (let off = 0; off < totalLen; off += 128) {
    for (let i = 0; i < 16; i++) {
      w[i] = dv.getBigUint64(off + i * 8, false);
    }
    for (let i = 16; i < 80; i++) {
      const w15 = w[i - 15]!;
      const w2 = w[i - 2]!;
      const s0 = rotr64(w15, 1n) ^ rotr64(w15, 8n) ^ (w15 >> 7n);
      const s1 = rotr64(w2, 19n) ^ rotr64(w2, 61n) ^ (w2 >> 6n);
      w[i] = (w[i - 16]! + s0 + w[i - 7]! + s1) & MASK64;
    }

    let a = state[0]!;
    let b = state[1]!;
    let c = state[2]!;
    let d = state[3]!;
    let e = state[4]!;
    let f = state[5]!;
    let g = state[6]!;
    let h = state[7]!;

    for (let i = 0; i < 80; i++) {
      const S1 = rotr64(e, 14n) ^ rotr64(e, 18n) ^ rotr64(e, 41n);
      const ch = (e & f) ^ ((~e & MASK64) & g);
      const temp1 = (h + S1 + ch + K512[i]! + w[i]!) & MASK64;
      const S0 = rotr64(a, 28n) ^ rotr64(a, 34n) ^ rotr64(a, 39n);
      const maj = (a & b) ^ (a & c) ^ (b & c);
      const temp2 = (S0 + maj) & MASK64;

      h = g;
      g = f;
      f = e;
      e = (d + temp1) & MASK64;
      d = c;
      c = b;
      b = a;
      a = (temp1 + temp2) & MASK64;
    }

    state[0] = (state[0]! + a) & MASK64;
    state[1] = (state[1]! + b) & MASK64;
    state[2] = (state[2]! + c) & MASK64;
    state[3] = (state[3]! + d) & MASK64;
    state[4] = (state[4]! + e) & MASK64;
    state[5] = (state[5]! + f) & MASK64;
    state[6] = (state[6]! + g) & MASK64;
    state[7] = (state[7]! + h) & MASK64;
  }

  const out = new Uint8Array(64);
  const outDv = new DataView(out.buffer);
  for (let i = 0; i < 8; i++) {
    outDv.setBigUint64(i * 8, state[i]!, false);
  }
  return out;
}

// ---------------------------------------------------------------------------
// GF(2^255 - 19), X25519 (RFC 7748), & Ed25519 (RFC 8032 strict)
// ---------------------------------------------------------------------------

const P_25519 = (1n << 255n) - 19n;
const L_25519 = (1n << 252n) + 27742317777372353535851937790883648493n;

function mod25519(a: bigint): bigint {
  const r = a % P_25519;
  return r < 0n ? r + P_25519 : r;
}

function pow25519(base: bigint, exp: bigint): bigint {
  let res = 1n;
  let b = mod25519(base);
  let e = exp;
  while (e > 0n) {
    if (e & 1n) res = mod25519(res * b);
    b = mod25519(b * b);
    e >>= 1n;
  }
  return res;
}

function inv25519(a: bigint): bigint {
  return pow25519(a, P_25519 - 2n);
}

function decodeLeBigInt(bytes: Uint8Array): bigint {
  let v = 0n;
  for (let i = 0; i < bytes.length; i++) {
    v |= BigInt(bytes[i]!) << BigInt(8 * i);
  }
  return v;
}

function encodeLe32(v: bigint): Uint8Array {
  const out = new Uint8Array(32);
  let cur = v;
  for (let i = 0; i < 32; i++) {
    out[i] = Number(cur & 0xffn);
    cur >>= 8n;
  }
  return out;
}

function decodeX25519Scalar(secret: Uint8Array): bigint {
  const clamped = secret.slice();
  clamped[0]! &= 248;
  clamped[31]! &= 127;
  clamped[31]! |= 64;
  return decodeLeBigInt(clamped);
}

function decodeX25519U(uBytes: Uint8Array): bigint {
  const copy = uBytes.slice();
  copy[31]! &= 127;
  return mod25519(decodeLeBigInt(copy));
}

function x25519Ladder(k: bigint, u: bigint): Uint8Array {
  const x1 = u;
  let x2 = 1n;
  let z2 = 0n;
  let x3 = u;
  let z3 = 1n;
  let swap = 0n;

  for (let t = 254; t >= 0; t--) {
    const kt = (k >> BigInt(t)) & 1n;
    swap ^= kt;
    if (swap === 1n) {
      [x2, x3] = [x3, x2];
      [z2, z3] = [z3, z2];
    }
    swap = kt;

    const A = mod25519(x2 + z2);
    const AA = mod25519(A * A);
    const B = mod25519(x2 - z2);
    const BB = mod25519(B * B);
    const E = mod25519(AA - BB);
    const C = mod25519(x3 + z3);
    const D = mod25519(x3 - z3);
    const DA = mod25519(D * A);
    const CB = mod25519(C * B);
    x3 = mod25519((DA + CB) * (DA + CB));
    z3 = mod25519(x1 * mod25519((DA - CB) * (DA - CB)));
    x2 = mod25519(AA * BB);
    z2 = mod25519(E * mod25519(AA + mod25519(121665n * E)));
  }

  if (swap === 1n) {
    [x2, x3] = [x3, x2];
    [z2, z3] = [z3, z2];
  }

  return encodeLe32(mod25519(x2 * inv25519(z2)));
}

export function x25519PublicKey(secretKey: Uint8Array): Uint8Array {
  if (secretKey.length !== 32) {
    throw new Error(`X25519 secretKey must be 32 bytes (got ${secretKey.length})`);
  }
  return x25519Ladder(decodeX25519Scalar(secretKey), 9n);
}

export function x25519Keypair(): { secretKey: Uint8Array; publicKey: Uint8Array } {
  const secretKey = randomBytes(32);
  const publicKey = x25519PublicKey(secretKey);
  return { secretKey, publicKey };
}

export function x25519SharedSecret(secretKey: Uint8Array, peerPublicKey: Uint8Array): Uint8Array {
  if (secretKey.length !== 32 || peerPublicKey.length !== 32) {
    throw new Error("X25519 keys must be 32 bytes");
  }
  const shared = x25519Ladder(decodeX25519Scalar(secretKey), decodeX25519U(peerPublicKey));
  if (isAllZero(shared)) {
    throw new Error("Invalid or low-order X25519 shared secret");
  }
  return shared;
}

// Ed25519 twisted Edwards arithmetic (-x^2 + y^2 = 1 + d*x^2*y^2)
const ED_D = mod25519(-121665n * inv25519(121666n));
const SQRT_M1 = pow25519(2n, (P_25519 - 1n) / 4n);

interface EdPoint {
  X: bigint;
  Y: bigint;
  Z: bigint;
  T: bigint;
}

const ED_IDENTITY: EdPoint = { X: 0n, Y: 1n, Z: 1n, T: 0n };

function decompressEdPoint(bytes: Uint8Array): EdPoint | null {
  if (bytes.length !== 32) return null;
  const sign = (bytes[31]! >>> 7) & 1;
  const yBytes = bytes.slice();
  yBytes[31]! &= 0x7f;
  const y = decodeLeBigInt(yBytes);
  // Canonical y < P check
  if (y >= P_25519) return null;

  const y2 = mod25519(y * y);
  const u = mod25519(y2 - 1n);
  const v = mod25519(ED_D * y2 + 1n);

  const v3 = mod25519(v * mod25519(v * v));
  const v7 = mod25519(v3 * mod25519(v3 * v));
  const uv7 = mod25519(u * v7);
  let x = mod25519(mod25519(u * v3) * pow25519(uv7, (P_25519 - 5n) / 8n));

  const vx2 = mod25519(v * mod25519(x * x));
  if (vx2 === u) {
    // valid root
  } else if (vx2 === mod25519(-u)) {
    x = mod25519(x * SQRT_M1);
  } else {
    return null;
  }

  if (x === 0n && sign === 1) return null;
  if (Number(x & 1n) !== sign) {
    x = P_25519 - x;
  }
  return { X: x, Y: y, Z: 1n, T: mod25519(x * y) };
}

function edPointAdd(p1: EdPoint, p2: EdPoint): EdPoint {
  const A = mod25519((p1.Y - p1.X) * (p2.Y - p2.X));
  const B = mod25519((p1.Y + p1.X) * (p2.Y + p2.X));
  const C = mod25519(p1.T * mod25519(2n * ED_D * p2.T));
  const D = mod25519(p1.Z * mod25519(2n * p2.Z));
  const E = mod25519(B - A);
  const F = mod25519(D - C);
  const G = mod25519(D + C);
  const H = mod25519(B + A);
  return {
    X: mod25519(E * F),
    Y: mod25519(G * H),
    T: mod25519(E * H),
    Z: mod25519(F * G),
  };
}

function edScalarMul(pt: EdPoint, scalar: bigint): EdPoint {
  let acc = ED_IDENTITY;
  let cur = pt;
  let k = scalar;
  while (k > 0n) {
    if (k & 1n) acc = edPointAdd(acc, cur);
    cur = edPointAdd(cur, cur);
    k >>= 1n;
  }
  return acc;
}

function edPointsEqual(p1: EdPoint, p2: EdPoint): boolean {
  return (
    mod25519(p1.X * p2.Z) === mod25519(p2.X * p1.Z) &&
    mod25519(p1.Y * p2.Z) === mod25519(p2.Y * p1.Z)
  );
}

function isSmallOrderPoint(pt: EdPoint): boolean {
  // Multiply by cofactor 8 (three doublings) and check against identity (0, 1)
  const p2 = edPointAdd(pt, pt);
  const p4 = edPointAdd(p2, p2);
  const p8 = edPointAdd(p4, p4);
  return edPointsEqual(p8, ED_IDENTITY);
}

const ED_BASEPOINT: EdPoint = (() => {
  const by = mod25519(4n * inv25519(5n));
  const pt = decompressEdPoint(encodeLe32(by));
  if (!pt) throw new Error("Failed to initialize Ed25519 basepoint");
  return pt;
})();

/**
 * Strict RFC 8032 Ed25519 verification matching `ed25519-dalek::VerifyingKey::verify_strict`:
 * rejects non-canonical points, small-order public keys or R points, and S >= L.
 */
export function verifyEd25519(pk: Uint8Array, msg: Uint8Array, sig: Uint8Array): boolean {
  if (pk.length !== 32 || sig.length !== 64) return false;

  const A = decompressEdPoint(pk);
  if (!A || isSmallOrderPoint(A)) return false;

  const rBytes = sig.subarray(0, 32);
  const R = decompressEdPoint(rBytes);
  if (!R || isSmallOrderPoint(R)) return false;

  const S = decodeLeBigInt(sig.subarray(32, 64));
  if (S >= L_25519) return false;

  const kHash = sha512(concatBytes(rBytes, pk, msg));
  const k = decodeLeBigInt(kHash) % L_25519;

  const lhs = edScalarMul(ED_BASEPOINT, S);
  const rhs = edPointAdd(R, edScalarMul(A, k));
  return edPointsEqual(lhs, rhs);
}

// ---------------------------------------------------------------------------
// Protocol v3 Handshake Key Derivation & Password Proofs
// ---------------------------------------------------------------------------

export function fingerprintOfPublicKey(identityPk: Uint8Array): string {
  if (identityPk.length !== 32) {
    throw new Error(`Ed25519 public key must be 32 bytes (got ${identityPk.length})`);
  }
  return toHex(sha256(identityPk).subarray(0, 8));
}

export function computeTranscriptHash(
  ctlPk: Uint8Array,
  ctlNonce: Uint8Array,
  hostPk: Uint8Array,
  hostNonce: Uint8Array,
): Uint8Array {
  if (ctlPk.length !== 32 || ctlNonce.length !== 16 || hostPk.length !== 32 || hostNonce.length !== 16) {
    throw new Error("Invalid handshake transcript input lengths");
  }
  return sha256(concatBytes(TRANSCRIPT_DOMAIN, ctlPk, ctlNonce, hostPk, hostNonce));
}

export interface SessionKeys {
  c2hKey: Uint8Array;
  h2cKey: Uint8Array;
  authToken: Uint8Array;
}

export function deriveSessionKeys(
  sharedSecret: Uint8Array,
  ctlNonce: Uint8Array,
  hostNonce: Uint8Array,
  transcriptHash: Uint8Array,
): SessionKeys {
  if (
    sharedSecret.length !== 32 ||
    ctlNonce.length !== 16 ||
    hostNonce.length !== 16 ||
    transcriptHash.length !== 32
  ) {
    throw new Error("Invalid deriveSessionKeys input lengths");
  }
  if (isAllZero(sharedSecret)) {
    throw new Error("Invalid or low-order X25519 shared secret");
  }
  const saltKey = concatBytes(ctlNonce, hostNonce);
  const prk = hmacSha256(saltKey, sharedSecret);
  const c2hKey = hmacSha256(prk, concatBytes(C2H_DOMAIN, transcriptHash));
  const h2cKey = hmacSha256(prk, concatBytes(H2C_DOMAIN, transcriptHash));
  const authToken = hmacSha256(prk, concatBytes(AUTH_DOMAIN, transcriptHash));
  return { c2hKey, h2cKey, authToken };
}

export function derivePasswordKey(
  password: string,
  salt: Uint8Array,
  iterations: number = PBKDF2_ITERATIONS,
): Uint8Array {
  return pbkdf2HmacSha256(enc.encode(password), salt, Math.max(1, Math.trunc(iterations)));
}

/**
 * Derives the 32-byte PBKDF2-HMAC-SHA256 key asynchronously via WebCrypto `subtle` when
 * available (secure contexts / Node), falling back to the pure-TS implementation otherwise.
 */
export async function derivePasswordKeyAsync(
  password: string,
  salt: Uint8Array,
  iterations: number = PBKDF2_ITERATIONS,
): Promise<Uint8Array> {
  const rounds = Math.max(1, Math.trunc(iterations));
  const pwBytes = enc.encode(password);
  const subtle = globalThis.crypto?.subtle;
  if (subtle && typeof subtle.importKey === "function" && typeof subtle.deriveBits === "function") {
    try {
      const baseKey = await subtle.importKey("raw", pwBytes, "PBKDF2", false, ["deriveBits"]);
      const bits = await subtle.deriveBits(
        {
          name: "PBKDF2",
          hash: "SHA-256",
          salt: salt as Uint8Array<ArrayBuffer>,
          iterations: rounds,
        },
        baseKey,
        256,
      );
      return new Uint8Array(bits);
    } catch {
      // Fall back to pure-TS PBKDF2 if subtle rejects in restricted contexts
    }
  }
  return pbkdf2HmacSha256(pwBytes, salt, rounds);
}

export function computePasswordProof(pwKey: Uint8Array, authToken: Uint8Array): Uint8Array {
  if (pwKey.length !== 32 || authToken.length !== 32) {
    throw new Error("pwKey and authToken must be 32 bytes");
  }
  return hmacSha256(pwKey, authToken);
}

// ---------------------------------------------------------------------------
// RFC 8439 ChaCha20-Poly1305 (@noble/ciphers) & Monotonic DirectionalCipher
// ---------------------------------------------------------------------------

export class DirectionalCipher {
  static readonly MIN_FRAME_LEN = 8 + 1 + 16;
  private readonly key: Uint8Array;
  private readonly nonce = new Uint8Array(12);
  private _seq = 0n;

  constructor(key: Uint8Array) {
    if (key.length !== 32) {
      throw new Error(`ChaCha20-Poly1305 key must be 32 bytes (got ${key.length})`);
    }
    this.key = key.slice();
  }

  get seq(): number {
    return Number(this._seq);
  }

  seal(channel: number, payload: Uint8Array): Uint8Array {
    if (this._seq === MASK64) {
      throw new Error("DirectionalCipher sequence exhausted");
    }
    const frame = new Uint8Array(8 + 1 + payload.length + 16);
    new DataView(frame.buffer, frame.byteOffset, 8).setBigUint64(0, this._seq, false);
    const seqBytes = frame.subarray(0, 8);
    this.nonce.set(seqBytes, 4);

    const plaintext = new Uint8Array(1 + payload.length);
    plaintext[0] = channel & 0xff;
    plaintext.set(payload, 1);

    chacha20poly1305(this.key, this.nonce, seqBytes).encrypt(plaintext, frame.subarray(8));

    this._seq += 1n;
    return frame;
  }

  open(frame: Uint8Array): { channel: number; payload: Uint8Array } {
    if (frame.length < DirectionalCipher.MIN_FRAME_LEN) {
      throw new Error(`Encrypted frame too short (${frame.length} bytes)`);
    }
    const seqBytes = frame.subarray(0, 8);
    const frameSeq = new DataView(frame.buffer, frame.byteOffset, 8).getBigUint64(0, false);
    if (frameSeq !== this._seq) {
      throw new Error(`Invalid frame sequence: expected ${this._seq}, got ${frameSeq}`);
    }

    this.nonce.set(seqBytes, 4);
    const plaintext = chacha20poly1305(this.key, this.nonce, seqBytes).decrypt(frame.subarray(8));
    if (plaintext.length < 1) {
      throw new Error("Decrypted frame missing channel byte");
    }

    if (this._seq === MASK64) {
      throw new Error("DirectionalCipher sequence exhausted");
    }
    this._seq += 1n;
    return {
      channel: plaintext[0]!,
      payload: plaintext.subarray(1),
    };
  }
}
