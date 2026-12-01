import {createHash} from 'node:crypto';
import {readFileSync, writeFileSync} from 'node:fs';
import {pathToFileURL} from 'node:url';
import {bakeSpriteTile, SPRITE_FACES} from './effect_tile.mjs';

const [encoder, settings, flame, flare, helix, smoke, output] = process.argv.slice(2);
if (!output || process.argv.length !== 9) {
  throw Error('Usage: node bake_blast_quads.mjs ENCODER SETTINGS FLAME2B FLARE3 HELIX SMKE2 OUTPUT');
}

const codec = await import(pathToFileURL(encoder));
const {effects} = JSON.parse(readFileSync(settings));
const style = codec.effectStyle(effects, 'ring', 400 * 240);
const band = [[0, 0], [0, 63], [63, 63], [63, 0]];
const ring = [[0, 63], [0, 0], [31, 0], [31, 63]];
const tiles = [];

// The band radius limits are 15360 and 20480. The three rings start
// with 250 life, so their projected color uses (life >> 2) in 0..62.
for (const [path, corners, low, high, rgb] of [
  [flame, band, 15, 74, v => [v, v, 100]],
  [flame, band, 25, 104, v => [100, 100, v]],
  [flare, ring, 60, 122, v => [127, v, v]],
  [helix, ring, 0, 62, v => [v, v, 127]],
  [smoke, ring, 0, 62, v => [v, 127, v]],
]) {
  const raw = readFileSync(path);
  if (raw.length !== 64 * 64 * 4) throw Error(`Expected 64×64 RGBA in ${path}`);
  const source = {width: 64, height: 64, pixels: codec.lightPixels(raw, false)};
  for (let level = low & 248; level <= (high & 248); level += 8) {
    for (const clipped of [false, true]) {
      const color = rgb(level).map(v => {
        const q = Math.min(v & 248, 120);
        return (clipped ? (q === 120 ? 255 : 2 * q) : q) / 255;
      }).concat(1);
      for (const face of SPRITE_FACES) {
        const uv = face.map(i => corners[i].map(v => (v + (clipped ? 0 : .5)) / 64));
        tiles.push(bakeSpriteTile(source, uv, color, style, codec));
      }
    }
  }
}
const atlas = Buffer.concat(tiles);
writeFileSync(output, atlas);
console.log(createHash('sha256').update(atlas).digest('hex'));
