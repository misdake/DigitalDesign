import {readFileSync, writeFileSync} from 'node:fs';
import {pathToFileURL} from 'node:url';
import {bakeTile} from './effect_tile.mjs';

const [encoder, settings, image, output, profile] = process.argv.slice(2);
if (process.argv.length !== 6 && !(process.argv.length === 7 && profile === '--small'))
  throw Error('Usage: node bake_blast_sprite.mjs effect_texture.mjs render-settings.json a_exp02.rgba output.bin [--small]');

const codec = await import(pathToFileURL(encoder));
const {effects} = JSON.parse(readFileSync(settings));
const recipe = codec.effectStyle(effects, 'blast', profile === '--small' ? 0 : 400 * 240);
const raw = readFileSync(image);
if (raw.length !== 128 * 128 * 4) throw Error('Expected the source 128×128 RGBA A_EXP02 image');
const source = {width: 128, height: 128, pixels: codec.lightPixels(raw, false)};
const payload = Buffer.alloc(16 * 2 * 16 * 16 * 2);
const tile = 16, pad = 2, pitch = tile + pad * 2;

// These are the source sprite's face order and unshifted pixel UVs. Bake in
// triangle coordinates so the native interpolation follows the reference.
const faces = [[0, 2, 3], [0, 1, 2]];
for (let frame = 0; frame < 16; frame++) {
  const x0 = (frame % 4) * 32, y0 = (frame >> 2) * 32;
  const corners = [[x0, y0], [x0 + 31, y0], [x0 + 31, y0 + 31], [x0, y0 + 31]];
  for (const [index, face] of faces.entries()) {
    const samples = face.map(corner => ({
      uv: corners[corner].map(value => value / source.width),
      color: [1, 1, 1, 1],
      bounds: [0, 0, 1, 1],
    }));
    const {pixels: rgba} = bakeTile(source, samples, tile, pad, pitch, true, false, recipe, false, codec);
    for (let y = 0; y < tile; y++) for (let x = 0; x < tile; x++) {
      const p = ((y + pad) * pitch + x + pad) * 4;
      const word = (rgba[p] / 17 << 12) | (rgba[p + 1] / 17 << 8)
        | (rgba[p + 2] / 17 << 4) | (rgba[p + 3] / 17);
      payload.writeUInt16LE(word, ((frame * 2 + index) * tile * tile + y * tile + x) * 2);
    }
  }
}
writeFileSync(output, payload);
