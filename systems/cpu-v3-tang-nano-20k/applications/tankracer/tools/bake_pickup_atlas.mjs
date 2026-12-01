import {createHash} from 'node:crypto';
import {readFileSync, writeFileSync} from 'node:fs';
import {join} from 'node:path';
import {pathToFileURL} from 'node:url';
import {bakeSpriteTile} from './effect_tile.mjs';

const [encoder, settings, config, flare, glow, output, capture] = process.argv.slice(2);
if (process.argv.length < 8 || process.argv.length > 9) {
  throw Error('Usage: node bake_pickup_atlas.mjs ENCODER SETTINGS PICKUP_CONFIG FLARE3_RGBA GLOW_RGBA OUTPUT_DIR [CAPTURE_TILES]');
}
const recipePath = new URL('../assets/england/pickup-atlas-sources.json', import.meta.url);
const recipe = JSON.parse(readFileSync(recipePath));

function hash(bytes) {
  return createHash('sha256').update(bytes).digest('hex');
}

function checkedInput(name, path, expected = recipe.inputs[name].sha256) {
  const bytes = readFileSync(path);
  if (hash(bytes) !== expected) {
    throw Error(`Unexpected ${name} bytes in ${path}`);
  }
  return bytes;
}

checkedInput('encoder', encoder);
const reference = await import(pathToFileURL(encoder));
const {encodeEnergy, effectStyle, expandEdgeRgb} = reference;
const {effects} = JSON.parse(checkedInput('settings', settings));
const tuning = checkedInput('pickupConfig', config);
const images = [checkedInput('flare', flare), checkedInput('glow', glow)];
const corners = [[53, 53], [53, 10], [10, 10], [10, 53]];
const faces = [[0, 2, 3], [0, 1, 2]];
const side = 16;
const tileBytes = side * side * 2;
for (const pixels of images) {
  if (pixels.length !== 64 * 64 * 4) throw Error('Expected a 64×64 RGBA source');
  for (let i = 0; i < pixels.length; i += 4) {
    for (let c = 0; c < 3; c++) pixels[i + c] = Math.round(pixels[i + c] * pixels[i + 3] / 255);
  }
}

const waveSource = recipe.inputs.wave;
const {size: [width, height], origin: [left, top]} = waveSource.referenceAtlas;
const glowPixels = images[1];
if (waveSource.surface !== 'glow' || left < 0 || top < 0
    || left + 64 > width || top + 64 > height) {
  throw Error('Invalid GLOW placement in the reference atlas');
}
// The wave samples only GLOW. Its original atlas coordinates preserve the
// order of floating-point UV interpolation and texel rounding.
const referencePixels = new Uint8Array(width * height * 4);
for (let y = 0; y < 64; y++) {
  referencePixels.set(glowPixels.subarray(y * 256, (y + 1) * 256), ((top + y) * width + left) * 4);
}
const waveStyle = effectStyle(effects, 'pickup-wave', 400 * 240);
const clippedWave = faces.map(face => {
  const uv = face.map(i => [(left + corners[i][0]) / width, (top + corners[i][1]) / height]);
  return bakeSpriteTile({pixels: referencePixels, width, height}, uv, [1, 0, 0, 1], waveStyle, reference);
});
const waveBytes = Buffer.concat(clippedWave);
if (hash(waveBytes) !== waveSource.sha256) throw Error('Unexpected clipped wave tile bytes');
if (capture) {
  const provenance = waveSource.capture;
  const tiles = checkedInput('wave capture', capture, provenance.sha256);
  const capturedWave = Buffer.concat(provenance.tiles.map(index =>
    tiles.subarray(index * tileBytes, (index + 1) * tileBytes)));
  if (!waveBytes.equals(capturedWave)) throw Error('Clipped wave faces differ from the declared capture tiles');
}

const variants = new Map();
function register(rgb, clip, wave) {
  const white = rgb.every(c => c === 128);
  const code = rgb.map(c => Math.min(15, c >> 3));
  if (!white && !code.some(c => c)) return;
  const key = (white ? 16384 : 0) | (wave ? 8192 : 0) | (clip ? 4096 : 0)
    | code[0] | (code[1] << 4) | (code[2] << 8);
  const color = white ? [255, 255, 255] : code.map(x => clip ? (x === 15 ? 255 : x * 16) : x * 8);
  variants.set(key, {color, clip, wave});
}
for (const clip of [false, true]) {
  register([128, 0, 0], clip, true);
  for (let i = 0; i < 10; i++) {
    const rgb = [0, 1, 2].map(c => tuning.readUInt16LE((10 + i * 3 + c) * 2));
    register(rgb, clip, false);
    for (let life = 1; life <= 65536; life++) {
      register(rgb.map(c => Math.floor(c * life / 131072)), clip, false);
    }
  }
}

function bake(pixels, face, clip, color, style) {
  const energy = Buffer.alloc(side * side * 4);
  for (let y = 0; y < side; y++) {
    for (let x = 0; x < side; x++) {
      let u = x / 15, v = y / 15;
      if (u + v > 1) {
        const sum = u + v;
        u /= sum;
        v /= sum;
      }
      const weights = [1 - u - v, u, v];
      const uv = [0, 1].map(c => face.reduce(
        (value, corner, j) => value + weights[j] * corners[corner][c], 0) - (clip ? 0.5 : 0));
      const ix = Math.floor(uv[0]), iy = Math.floor(uv[1]);
      const dx = uv[0] - ix, dy = uv[1] - iy;
      const sample = [0, 0, 0, 0];
      for (let j = 0; j < 2; j++) {
        for (let i = 0; i < 2; i++) {
          const weight = (i ? dx : 1 - dx) * (j ? dy : 1 - dy);
          const at = ((iy + j) * 64 + ix + i) * 4;
          for (let c = 0; c < 4; c++) sample[c] += weight * pixels[at + c];
        }
      }
      const at = (y * side + x) * 4;
      for (let c = 0; c < 3; c++) energy[at + c] = Math.round(sample[c] * color[c] / 255);
      energy[at + 3] = Math.round(sample[3]);
    }
  }
  const rgba = encodeEnergy(energy, style);
  expandEdgeRgb(rgba, side, side);
  const tile = Buffer.alloc(tileBytes);
  for (let i = 0; i < side * side; i++) {
    let word = 0;
    for (let c = 0; c < 4; c++) word |= (rgba[i * 4 + c] / 17) << (12 - c * 4);
    tile.writeUInt16LE(word, i * 2);
  }
  return tile;
}

const keys = [...variants.keys()].sort((a, b) => a - b);
const atlas = Buffer.alloc(256 * 256 * 2);
if (keys.length * faces.length > 256) throw Error('Pickup atlas capacity exceeded');
for (const [index, key] of keys.entries()) {
  const {wave: isWave, clip, color} = variants.get(key);
  const style = effectStyle(effects, isWave ? 'pickup-wave' : 'pickup-ray', 400 * 240);
  for (const [face, corners] of faces.entries()) {
    let tile;
    if (isWave && clip) {
      tile = clippedWave[face];
    } else {
      tile = bake(images[Number(isWave)], corners, clip, color, style);
    }
    const slot = index * faces.length + face;
    const macro = (slot % 16) * 16 + Math.floor(slot / 16);
    tile.copy(atlas, macro * tileBytes);
  }
}
const sha256 = hash(atlas);
if (sha256 !== recipe.atlasSha256) throw Error(`Unexpected atlas hash ${sha256}`);
const keysJson = JSON.stringify(keys) + '\n';
if (hash(keysJson) !== recipe.keysSha256) throw Error('Unexpected pickup style directory hash');
writeFileSync(join(output, 'pickup-lights.bin'), atlas);
writeFileSync(join(output, 'pickup-keys.json'), keysJson);
