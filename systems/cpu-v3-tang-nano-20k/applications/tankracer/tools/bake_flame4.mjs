import {readFileSync, writeFileSync} from 'node:fs';
import {pathToFileURL} from 'node:url';
import {bakeSpriteTile} from './effect_tile.mjs';

const [encoder, settings, model, image, output] = process.argv.slice(2);
if (process.argv.length !== 7)
  throw Error('Usage: node bake_flame4.mjs effect_texture.mjs render-settings.json live-ability-meshes.json flame2b.rgba output.bin');

const codec = await import(pathToFileURL(encoder));
const {effects} = JSON.parse(readFileSync(settings));
const {faces} = JSON.parse(readFileSync(model)).models.flame4;
const rgba = readFileSync(image);
if (faces.length !== 18 || rgba.length !== 64 * 64 * 4)
  throw Error('Expected the original FLAME4 faces and 64×64 FLAME2B surface');
const source = {width: 64, height: 64, pixels: codec.lightPixels(rgba, false)};
const recipe = codec.effectStyle(effects, 'flame', 400 * 240);
const small = codec.effectStyle(effects, 'flame', 0);
const directory = Buffer.alloc(16 * faces.length * 2);
const tiles = [];
const byContents = new Map();
let entry = 0;

// Legacy model colors use a different expansion from the two glow sprites.
for (let phase = 0; phase < 4; phase++) for (let variant = 0; variant < 4; variant++) {
  const red = (128 + phase * 16) / 255;
  const blue = (128 + variant * 16) / 255;
  const color = [red, red, blue, 1];
  for (const face of faces) {
    const uv = face.uv.map(point => point.map(component => component / 256));
    const tile = bakeSpriteTile(source, uv, color, recipe, codec);
    if (!tile.equals(bakeSpriteTile(source, uv, color, small, codec)))
      throw Error('FLAME4 requires distinct area profiles');
    const contents = tile.toString('base64');
    if (!byContents.has(contents)) {
      byContents.set(contents, tiles.length);
      tiles.push(tile);
    }
    directory.writeUInt16LE(byContents.get(contents), entry * 2);
    entry++;
  }
}
writeFileSync(output, Buffer.concat([directory, ...tiles]));
