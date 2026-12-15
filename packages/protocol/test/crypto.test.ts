import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it } from "vitest";
import {
  DirectionalCipher,
  TEMP_PASSWORD_ALPHABET,
  computePasswordProof,
  computeTranscriptHash,
  derivePasswordKey,
  derivePasswordKeyAsync,
  deriveSessionKeys,
  fingerprintOfPublicKey,
  fromBase64,
  fromHex,
  generateTempPassword,
  randomBytes,
  timingSafeEqual,
  toBase64,
  toHex,
  verifyEd25519,
  x25519Keypair,
  x25519PublicKey,
  x25519SharedSecret,
} from "../src/index.js";

interface TestFrameVector {
  seq: number;
  channel: number;
  plaintextUtf8: string | null;
  plaintextHex: string;
  frameHex: string;
  frameB64: string;
}

interface V3TestVectors {
  ctlEphemeralSkHex: string;
  ctlEphemeralPkHex: string;
  ctlEphemeralPkB64: string;
  ctlNonceHex: string;
  ctlNonceB64: string;
  hostEphemeralSkHex: string;
  hostEphemeralPkHex: string;
  hostEphemeralPkB64: string;
  hostNonceHex: string;
  hostNonceB64: string;
  hostIdentitySkHex: string;
  hostIdentityPkHex: string;
  hostIdentityPkB64: string;
  hostFingerprint: string;
  sharedSecretHex: string;
  transcriptHashHex: string;
  hostSignatureHex: string;
  hostSignatureB64: string;
  c2hKeyHex: string;
  h2cKeyHex: string;
  authTokenHex: string;
  password: string;
  passwordSaltHex: string;
  passwordSaltB64: string;
  passwordIterations: number;
  passwordKeyHex: string;
  passwordProofHex: string;
  passwordProofB64: string;
  c2hFrames: TestFrameVector[];
  h2cFrames: TestFrameVector[];
}

const vectors: V3TestVectors = JSON.parse(
  readFileSync(
    resolve(import.meta.dirname, "../../../crates/iwr-protocol/fixtures/v3-test-vectors.json"),
    "utf8",
  ),
) as V3TestVectors;

describe("v3 pure-TS crypto interoperability with Rust test vectors", () => {
  it("matches X25519 public keys and shared secret byte-for-byte", () => {
    const ctlSk = fromHex(vectors.ctlEphemeralSkHex);
    const ctlPk = x25519PublicKey(ctlSk);
    expect(toHex(ctlPk)).toBe(vectors.ctlEphemeralPkHex);
    expect(toBase64(ctlPk)).toBe(vectors.ctlEphemeralPkB64);

    const hostSk = fromHex(vectors.hostEphemeralSkHex);
    const hostPk = x25519PublicKey(hostSk);
    expect(toHex(hostPk)).toBe(vectors.hostEphemeralPkHex);
    expect(toBase64(hostPk)).toBe(vectors.hostEphemeralPkB64);

    const shared1 = x25519SharedSecret(ctlSk, hostPk);
    const shared2 = x25519SharedSecret(hostSk, ctlPk);
    expect(toHex(shared1)).toBe(vectors.sharedSecretHex);
    expect(toHex(shared2)).toBe(vectors.sharedSecretHex);

    // Rejects all-zero / low-order public keys
    expect(() => x25519SharedSecret(ctlSk, new Uint8Array(32))).toThrow();

    const kp = x25519Keypair();
    expect(kp.secretKey).toHaveLength(32);
    expect(kp.publicKey).toHaveLength(32);
  });

  it("matches Ed25519 fingerprint, transcript hash, and strict signature verification", () => {
    const identityPk = fromHex(vectors.hostIdentityPkHex);
    expect(toBase64(identityPk)).toBe(vectors.hostIdentityPkB64);
    expect(fingerprintOfPublicKey(identityPk)).toBe(vectors.hostFingerprint);

    const transcript = computeTranscriptHash(
      fromHex(vectors.ctlEphemeralPkHex),
      fromHex(vectors.ctlNonceHex),
      fromHex(vectors.hostEphemeralPkHex),
      fromHex(vectors.hostNonceHex),
    );
    expect(toHex(transcript)).toBe(vectors.transcriptHashHex);

    const sig = fromHex(vectors.hostSignatureHex);
    expect(toBase64(sig)).toBe(vectors.hostSignatureB64);
    expect(verifyEd25519(identityPk, transcript, sig)).toBe(true);

    // Rejects tampered message
    const badMsg = transcript.slice();
    badMsg[0]! ^= 0x01;
    expect(verifyEd25519(identityPk, badMsg, sig)).toBe(false);

    // Rejects tampered signature
    const badSig = sig.slice();
    badSig[63]! ^= 0x01;
    expect(verifyEd25519(identityPk, transcript, badSig)).toBe(false);

    // Rejects non-canonical S >= L (adding L to S)
    const L = (1n << 252n) + 27742317777372353535851937790883648493n;
    let sVal = 0n;
    for (let i = 0; i < 32; i++) {
      sVal |= BigInt(sig[32 + i]!) << BigInt(8 * i);
    }
    const nonCanonicalS = sVal + L;
    const malleated = sig.slice();
    for (let i = 0; i < 32; i++) {
      malleated[32 + i] = Number((nonCanonicalS >> BigInt(8 * i)) & 0xffn);
    }
    expect(verifyEd25519(identityPk, transcript, malleated)).toBe(false);

    // Rejects small-order identity point public key [1, 0, ..., 0]
    const identityPoint = new Uint8Array(32);
    identityPoint[0] = 1;
    const zeroSig = new Uint8Array(64);
    zeroSig[0] = 1;
    expect(verifyEd25519(identityPoint, transcript, zeroSig)).toBe(false);
  });

  it("matches HKDF/HMAC session keys and PBKDF2-HMAC-SHA256 password proof", () => {
    const keys = deriveSessionKeys(
      fromHex(vectors.sharedSecretHex),
      fromHex(vectors.ctlNonceHex),
      fromHex(vectors.hostNonceHex),
      fromHex(vectors.transcriptHashHex),
    );
    expect(toHex(keys.c2hKey)).toBe(vectors.c2hKeyHex);
    expect(toHex(keys.h2cKey)).toBe(vectors.h2cKeyHex);
    expect(toHex(keys.authToken)).toBe(vectors.authTokenHex);

    expect(() =>
      deriveSessionKeys(
        new Uint8Array(32),
        fromHex(vectors.ctlNonceHex),
        fromHex(vectors.hostNonceHex),
        fromHex(vectors.transcriptHashHex),
      ),
    ).toThrow();

    const pwKey = derivePasswordKey(
      vectors.password,
      fromHex(vectors.passwordSaltHex),
      vectors.passwordIterations,
    );
    expect(toHex(pwKey)).toBe(vectors.passwordKeyHex);

    const proof = computePasswordProof(pwKey, keys.authToken);
    expect(toHex(proof)).toBe(vectors.passwordProofHex);
    expect(toBase64(proof)).toBe(vectors.passwordProofB64);
  });

  it("derivePasswordKeyAsync matches derivePasswordKey byte-for-byte via WebCrypto subtle and fallback", async () => {
    const salt = fromHex(vectors.passwordSaltHex);
    const viaSubtle = await derivePasswordKeyAsync(vectors.password, salt, vectors.passwordIterations);
    expect(toHex(viaSubtle)).toBe(vectors.passwordKeyHex);

    const origSubtle = Object.getOwnPropertyDescriptor(globalThis.crypto, "subtle");
    Object.defineProperty(globalThis.crypto, "subtle", {
      configurable: true,
      get: () => undefined,
    });
    try {
      const viaFallback = await derivePasswordKeyAsync(vectors.password, salt, vectors.passwordIterations);
      expect(toHex(viaFallback)).toBe(vectors.passwordKeyHex);
    } finally {
      if (origSubtle) {
        Object.defineProperty(globalThis.crypto, "subtle", origSubtle);
      }
    }
  });

  it("matches DirectionalCipher ChaCha20-Poly1305 frames (with seq_be_8B AAD) and rejects tampering/replay", () => {
    const c2hKey = fromHex(vectors.c2hKeyHex);
    const c2hSeal = new DirectionalCipher(c2hKey);
    const c2hOpen = new DirectionalCipher(c2hKey);

    for (const vec of vectors.c2hFrames) {
      const payload = fromHex(vec.plaintextHex);
      const sealed = c2hSeal.seal(vec.channel, payload);
      expect(toHex(sealed)).toBe(vec.frameHex);
      expect(toBase64(sealed)).toBe(vec.frameB64);

      const opened = c2hOpen.open(fromHex(vec.frameHex));
      expect(opened.channel).toBe(vec.channel);
      expect(toHex(opened.payload)).toBe(vec.plaintextHex);
    }

    const h2cKey = fromHex(vectors.h2cKeyHex);
    const h2cSeal = new DirectionalCipher(h2cKey);
    const h2cOpen = new DirectionalCipher(h2cKey);

    for (const vec of vectors.h2cFrames) {
      const payload = fromHex(vec.plaintextHex);
      const sealed = h2cSeal.seal(vec.channel, payload);
      expect(toHex(sealed)).toBe(vec.frameHex);
      expect(toBase64(sealed)).toBe(vec.frameB64);

      const opened = h2cOpen.open(fromHex(vec.frameHex));
      expect(opened.channel).toBe(vec.channel);
      expect(toHex(opened.payload)).toBe(vec.plaintextHex);
    }

    // Rejects replay of seq 0 when expecting seq 2
    expect(() => h2cOpen.open(fromHex(vectors.h2cFrames[0]!.frameHex))).toThrow();

    // Rejects skipped sequence (sending seq 1 when expecting seq 0)
    const freshOpen = new DirectionalCipher(c2hKey);
    expect(() => freshOpen.open(fromHex(vectors.c2hFrames[1]!.frameHex))).toThrow();

    // Rejects tampered Poly1305 tag
    const tampered = fromHex(vectors.c2hFrames[0]!.frameHex);
    tampered[tampered.length - 1]! ^= 0x80;
    expect(() => freshOpen.open(tampered)).toThrow();
  });

  it("round-trips base64/hex helpers and generates unambiguous temp passwords without crypto.subtle", () => {
    const b = randomBytes(257);
    expect(fromBase64(toBase64(b))).toEqual(b);
    expect(fromHex(toHex(b))).toEqual(b);
    expect(timingSafeEqual(b, b.slice())).toBe(true);

    for (let i = 0; i < 100; i++) {
      const p = generateTempPassword();
      expect(p).toHaveLength(6);
      for (const ch of p) expect(TEMP_PASSWORD_ALPHABET).toContain(ch);
    }
  });
});
