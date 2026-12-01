import {readFileSync, writeFileSync} from 'node:fs';
import {pathToFileURL} from 'node:url';

const [encoder, settings, mesh, image, output] = process.argv.slice(2);
if (process.argv.length !== 7)
  throw Error('Usage: node bake_shield_light.mjs effect_texture.mjs render-settings.json live-ability-meshes.json helix.rgba output.json');

const {encodeEnergy, effectStyle} = await import(pathToFileURL(encoder));
const profile = JSON.parse(readFileSync(settings)).effects;
const recipe = effectStyle(profile, 'shield', 400 * 240);
const shape = JSON.parse(readFileSync(mesh)).models.shield;
const pixels = readFileSync(image);
if (pixels.length !== 64 * 64 * 4) throw Error('Expected the source 64×64 RGBA HELIX image');
for (let i = 0; i < pixels.length; i += 4)
  for (let c = 0; c < 3; c++) pixels[i + c] = Math.round(pixels[i + c] * pixels[i + 3] / 255);

function sampleTriangle(uv) {
  const samples = [];
  for (let y = 0; y < 16; y++) for (let x = 0; x < 16; x++) {
    const denominator = Math.max(15, x + y);
    const u = x / denominator, v = y / denominator;
    const weights = [1 - u - v, u, v];
    const position = [0, 1].map(c => Math.min(63, Math.max(0,
      uv.reduce((sum, corner, i) => sum + weights[i] * corner[c] / 4, 0) - .5)));
    const ix = Math.floor(position[0]), iy = Math.floor(position[1]);
    const dx = position[0] - ix, dy = position[1] - iy;
    const rgb = [0, 0, 0];
    for (let j = 0; j < 2; j++) for (let i = 0; i < 2; i++) {
      const at = (Math.min(63, iy + j) * 64 + Math.min(63, ix + i)) * 4;
      const weight = (i ? dx : 1 - dx) * (j ? dy : 1 - dy);
      for (let c = 0; c < 3; c++) rgb[c] += weight * pixels[at + c];
    }
    samples.push(rgb);
  }
  return samples;
}

// The original encoder assigns transparent texels their nearest visible RGB.
function edgeFill(indices, mask) {
  const nearest = new Int16Array(256).fill(-1);
  const queue = [];
  for (let i = 0; i < 256; i++) if (mask >> BigInt(i) & 1n) {
    nearest[i] = i;
    queue.push(i);
  }
  for (let head = 0; head < queue.length; head++) {
    const i = queue[head], x = i % 16, y = i >> 4;
    for (const j of [x ? i - 1 : -1, x < 15 ? i + 1 : -1, y ? i - 16 : -1, y < 15 ? i + 16 : -1]) {
      if (j < 0 || nearest[j] >= 0) continue;
      nearest[j] = nearest[i];
      queue.push(j);
    }
  }
  return Array.from(nearest, (source, i) => indices[source] | (source === i ? 0 : 32768));
}

const tints = Array.from({length: 17}, (_, i) => Math.fround((i === 16 ? 255 : 16 * i) / 255));
const paletteRows = [], layouts = [];
const paletteIndex = new Map(), layoutIndex = new Map();
const faceIndex = shape.faces.map(face => {
  const indices = sampleTriangle(face.uv).map(rgb => {
    const response = rgb.flatMap(c => tints.map(t => Math.round(c * t)));
    const key = response.join(',');
    if (!paletteIndex.has(key)) {
      paletteIndex.set(key, paletteRows.length);
      paletteRows.push(response);
    }
    return paletteIndex.get(key);
  });
  const key = indices.join(',');
  if (layoutIndex.has(key)) return layoutIndex.get(key);
  const active = [0, 1, 2].map(channel => tints.map((_, level) =>
    indices.reduce((mask, sample, i) => paletteRows[sample][channel * 17 + level]
      ? mask | (1n << BigInt(i)) : mask, 0n)));
  const masks = new Set();
  for (const r of active[0]) for (const g of active[1]) for (const b of active[2])
    if (r | g | b) masks.add(r | g | b);
  const ordered = [...masks].sort((a, b) => a < b ? -1 : 1);
  if (ordered.length > 2 || (ordered.length === 2 && (ordered[1] & ordered[0]) !== ordered[0]))
    throw Error('Shield UV triangle requires more than two nested alpha masks');
  let previous = 0n;
  const versions = [];
  for (const mask of ordered) {
    const changed = mask ^ previous;
    const witness = indices[indices.findIndex((_, i) => changed >> BigInt(i) & 1n)];
    versions.push({witness, indices: edgeFill(indices, mask)});
    previous = mask;
  }
  const index = layouts.length;
  layoutIndex.set(key, index);
  layouts.push(versions);
  return index;
});

// At gain 2.8, all input channels at 92 or above saturate. Preserve the
// reference encoder's exact quantization, including its rounding ties.
const transfer = Array.from({length: 93}, (_, peak) =>
  Array.from({length: peak + 1}, (_, c) => {
    const rgba = encodeEnergy(Uint8Array.from([peak, c, 0, 255]), recipe);
    return ((rgba[1] / 17) << 4) | (rgba[3] / 17);
  }));
writeFileSync(output, JSON.stringify({
  paletteRows, transfer, faceIndex, layouts, format: 'tankracer.live-shield-light.v1',
}) + '\n');
