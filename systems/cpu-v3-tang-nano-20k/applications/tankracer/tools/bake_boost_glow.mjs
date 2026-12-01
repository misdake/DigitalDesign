import {readFileSync, writeFileSync} from 'node:fs';
import {pathToFileURL} from 'node:url';
import {bakeSpriteTile, SPRITE_FACES} from './effect_tile.mjs';

const [encoder, settings, image, output] = process.argv.slice(2);
if (process.argv.length !== 6)
  throw Error('Usage: node bake_boost_glow.mjs effect_texture.mjs render-settings.json glow.rgba output.bin');

const codec = await import(pathToFileURL(encoder));
const {effects} = JSON.parse(readFileSync(settings));
const pixels = readFileSync(image);
if (pixels.length !== 64 * 64 * 4) throw Error('Expected the source 64×64 RGBA GLOW image');
const source = {width: 64, height: 64, pixels};
const uv = [[0, 0], [63 / 64, 0], [63 / 64, 63 / 64], [0, 63 / 64]];
const textures = [];

// The update selects a delta in 0..63. Its high two bits set red and green,
// and the read-only presenter random draw selects one of four blue levels.
for (const area of [400 * 240, 0]) {
  const recipe = codec.effectStyle(effects, 'boost-glow', area);
  for (let phase = 0; phase < 4; phase++) for (let variant = 0; variant < 4; variant++) {
    const red = (42 + 4 * phase) * 2 / 255;
    const blue = (74 + 8 * variant) * 2 / 255;
    for (const face of SPRITE_FACES) {
      textures.push(bakeSpriteTile(source, face.map(i => uv[i]), [red, red, blue, 1], recipe, codec));
    }
  }
}
writeFileSync(output, Buffer.concat(textures));
