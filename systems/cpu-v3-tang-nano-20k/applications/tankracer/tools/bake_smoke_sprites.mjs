import {readFileSync, writeFileSync} from 'node:fs';
import {pathToFileURL} from 'node:url';
import {bakeSpriteTile, SPRITE_FACES} from './effect_tile.mjs';

const [encoder, settings, smallSmoke, smoke, output, mode] = process.argv.slice(2);
if (process.argv.length !== 7 && !(process.argv.length === 8 && mode === '--reference-colors'))
  throw Error('Usage: node bake_smoke_sprites.mjs effect_texture.mjs render-settings.json smke2.rgba smoke2.rgba output.bin [--reference-colors]');

const codec = await import(pathToFileURL(encoder));
const {effects} = JSON.parse(readFileSync(settings));
const uv = [[0, 0], [63 / 64, 0], [63 / 64, 63 / 64], [0, 63 / 64]];
const tiles = [];

function neutralizeFringe(pixels, width, height) {
  // The A4 fringe can carry more green than either of the other channels.
  // Extend the corrected edge color through fully transparent texels for bilinear sampling.
  for (let at = 0; at < pixels.length; at += 4) {
    const alpha = pixels[at + 3];
    if (alpha > 0 && alpha <= 3 * 17) {
      pixels[at + 1] = Math.min(pixels[at + 1], Math.max(pixels[at], pixels[at + 2]));
    }
  }
  codec.expandEdgeRgb(pixels, width, height);
}

// The material pair, area band and live source gray index the same bake as the
// original renderer. A zero source contribution has no draw.
for (const [file, role] of [[smallSmoke, 'smoke-small'], [smoke, 'smoke']]) {
  const raw = readFileSync(file);
  if (raw.length !== 64 * 64 * 4) throw Error('Expected source 64×64 RGBA smoke');
  const source = {width: 64, height: 64, pixels: codec.lightPixels(raw, false)};
  for (const area of [400 * 240, 0]) {
    const recipe = codec.effectStyle(effects, role, area);
    for (let gray = 1; gray <= 128; gray++) {
      const t = Math.min(1, 2 * gray / 255);
      for (const face of SPRITE_FACES) {
        tiles.push(bakeSpriteTile(source, face.map(i => uv[i]), [t, t, t, 1], recipe, codec,
          mode === '--reference-colors' ? undefined : neutralizeFringe));
      }
    }
  }
}
writeFileSync(output, Buffer.concat(tiles));
