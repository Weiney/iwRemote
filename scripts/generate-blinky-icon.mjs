// Pure Node.js Blinky mascot PNG generator (zero external dependencies).
// Matches the SDF icon geometry and palette in crates/iwr-desktop/build.rs.
//
// Library usage:
//   import { renderBlinkyPng } from "./generate-blinky-icon.mjs";
//   const pngBuffer = renderBlinkyPng(256);
//
// CLI usage:
//   node scripts/generate-blinky-icon.mjs <size> <out.png>

import { mkdirSync, writeFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { deflateSync } from "node:zlib";

const PNG_SIGNATURE = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);

const CRC_TABLE = (() => {
  const table = new Uint32Array(256);
  for (let n = 0; n < 256; n += 1) {
    let c = n;
    for (let k = 0; k < 8; k += 1) {
      c = (c & 1) !== 0 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
    }
    table[n] = c >>> 0;
  }
  return table;
})();

/** @param {Buffer} buf @returns {number} */
function crc32(buf) {
  let c = 0xffffffff;
  for (let i = 0; i < buf.length; i += 1) {
    c = (CRC_TABLE[(c ^ (buf[i] ?? 0)) & 0xff] ?? 0) ^ (c >>> 8);
  }
  return (c ^ 0xffffffff) >>> 0;
}

/** @param {string} type @param {Buffer} data @returns {Buffer} */
function makeChunk(type, data) {
  const typeBytes = Buffer.from(type, "ascii");
  const chunk = Buffer.allocUnsafe(4 + 4 + data.length + 4);
  chunk.writeUInt32BE(data.length, 0);
  typeBytes.copy(chunk, 4);
  data.copy(chunk, 8);
  const crc = crc32(chunk.subarray(4, 8 + data.length));
  chunk.writeUInt32BE(crc, 8 + data.length);
  return chunk;
}

/** @param {number} v @returns {number} */
function clamp01(v) {
  return v < 0 ? 0 : v > 1 ? 1 : v;
}

/** @param {number} px @param {number} py @param {number} cx @param {number} cy @param {number} hw @param {number} hh @param {number} r @returns {number} */
function sdfBox(px, py, cx, cy, hw, hh, r) {
  const qx = Math.abs(px - cx) - (hw - r);
  const qy = Math.abs(py - cy) - (hh - r);
  const ox = Math.max(qx, 0);
  const oy = Math.max(qy, 0);
  return Math.hypot(ox, oy) + Math.min(Math.max(qx, qy), 0) - r;
}

/** @param {number} px @param {number} py @param {number} ax @param {number} ay @param {number} bx @param {number} by @returns {number} */
function sdfSeg(px, py, ax, ay, bx, by) {
  const vx = bx - ax;
  const vy = by - ay;
  const wx = px - ax;
  const wy = py - ay;
  const lenSq = vx * vx + vy * vy;
  const t = lenSq <= 1e-12 ? 0 : clamp01((wx * vx + wy * vy) / lenSq);
  const dx = px - (ax + t * vx);
  const dy = py - (ay + t * vy);
  return Math.hypot(dx, dy);
}

/** @param {[number, number, number, number]} dst @param {number} sr @param {number} sg @param {number} sb @param {number} sa */
function blendPx(dst, sr, sg, sb, sa) {
  const alpha = clamp01(sa);
  if (alpha <= 0.0001) return;
  const outA = alpha + dst[3] * (1 - alpha);
  if (outA <= 0.0001) return;
  dst[0] = (sr * alpha + dst[0] * dst[3] * (1 - alpha)) / outA;
  dst[1] = (sg * alpha + dst[1] * dst[3] * (1 - alpha)) / outA;
  dst[2] = (sb * alpha + dst[2] * dst[3] * (1 - alpha)) / outA;
  dst[3] = outA;
}

/**
 * Renders the Blinky mascot icon into an RGBA PNG buffer of `size x size` pixels.
 * @param {number} size
 * @returns {Buffer}
 */
export function renderBlinkyPng(size) {
  if (!Number.isInteger(size) || size < 1 || size > 4096) {
    throw new RangeError(`Icon size must be an integer between 1 and 4096, received ${size}`);
  }

  const s = size;
  const inv = 1 / s;
  const stride = 1 + size * 4;
  const raw = Buffer.allocUnsafe(stride * size);
  /** @type {[number, number, number, number]} */
  const acc = [0, 0, 0, 0];

  for (let y = 0; y < size; y += 1) {
    const rowOffset = y * stride;
    raw[rowOffset] = 0; // PNG filter type 0 (None)
    const ny = (y + 0.5) * inv;

    for (let x = 0; x < size; x += 1) {
      const nx = (x + 0.5) * inv;
      acc[0] = 0;
      acc[1] = 0;
      acc[2] = 0;
      acc[3] = 0;

      // Outer rounded squircle (#fafaf9) with subtle dark border, transparent outside
      const sqD = sdfBox(nx, ny, 0.5, 0.5, 0.46, 0.46, 0.22) * s;
      const sqA = clamp01(0.5 - sqD);
      if (sqA > 0.001) {
        const border = sqD > -1.3 && sqD < 0 ? 0.12 * clamp01((1.3 + sqD) / 1.3) : 0;
        blendPx(
          acc,
          250 * (1 - border) + 24 * border,
          250 * (1 - border) + 24 * border,
          249 * (1 - border) + 27 * border,
          sqA,
        );
      }

      // Antenna stem (#18181b)
      const stemD = (sdfSeg(nx, ny, 0.5, 0.22, 0.5, 0.39) - 0.024) * s;
      blendPx(acc, 24, 24, 27, clamp01(0.5 - stemD));

      // Blinky body (#18181b)
      const bodyD = sdfBox(nx, ny, 0.5, 0.6, 0.31, 0.22, 0.19) * s;
      blendPx(acc, 24, 24, 27, clamp01(0.5 - bodyD));

      // Two capsule eyes (#fafaf9)
      const leftEye = sdfBox(nx, ny, 0.39, 0.59, 0.046, 0.095, 0.046) * s;
      const rightEye = sdfBox(nx, ny, 0.61, 0.59, 0.046, 0.095, 0.046) * s;
      blendPx(acc, 250, 250, 249, clamp01(0.5 - Math.min(leftEye, rightEye)));

      // Emerald antenna orb (#10b981)
      const orbD = (Math.hypot(nx - 0.5, ny - 0.19) - 0.068) * s;
      blendPx(acc, 16, 185, 129, clamp01(0.5 - orbD));

      const pxOffset = rowOffset + 1 + x * 4;
      raw[pxOffset] = Math.min(255, Math.max(0, Math.round(acc[0])));
      raw[pxOffset + 1] = Math.min(255, Math.max(0, Math.round(acc[1])));
      raw[pxOffset + 2] = Math.min(255, Math.max(0, Math.round(acc[2])));
      raw[pxOffset + 3] = Math.min(255, Math.max(0, Math.round(acc[3] * 255)));
    }
  }

  const ihdr = Buffer.allocUnsafe(13);
  ihdr.writeUInt32BE(size, 0);
  ihdr.writeUInt32BE(size, 4);
  ihdr[8] = 8; // bit depth
  ihdr[9] = 6; // RGBA
  ihdr[10] = 0; // compression method
  ihdr[11] = 0; // filter method
  ihdr[12] = 0; // interlace method

  const compressed = deflateSync(raw, { level: 9 });
  return Buffer.concat([
    PNG_SIGNATURE,
    makeChunk("IHDR", ihdr),
    makeChunk("IDAT", compressed),
    makeChunk("IEND", Buffer.alloc(0)),
  ]);
}

const isMain =
  process.argv[1] !== undefined && import.meta.url === pathToFileURL(resolve(process.argv[1])).href;

if (isMain) {
  const [, , sizeArg, outArg] = process.argv;
  if (!sizeArg || !outArg) {
    console.error("Usage: node scripts/generate-blinky-icon.mjs <size> <out.png>");
    process.exit(1);
  }
  const size = Number(sizeArg);
  const outPath = resolve(outArg);
  mkdirSync(dirname(outPath), { recursive: true });
  const png = renderBlinkyPng(size);
  writeFileSync(outPath, png);
  console.log(`Generated ${size}x${size} Blinky PNG (${png.length} bytes) -> ${outPath}`);
}
