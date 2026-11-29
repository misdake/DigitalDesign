"""Compose recorded physics inputs with the accepted static scene assets."""
import hashlib
import json
import os
from pathlib import Path
import sys

import runtime_assets
import static_assets


def main():
    runtime_assets.main()
    output = Path(sys.argv[sys.argv.index('--output') + 1]).resolve()
    modules = output / 'rcc-modules'
    owner = Path(__file__).resolve().parent
    repository = owner.parents[4]
    render = output / 'render'
    os.environ['TANKRACER_RECORDING'] = 'prepared'
    os.environ['TANKRACER_PREPARED_SELECTION'] = 'unit-pvs'
    snapshot = os.environ.get('TANKRACER_RACE_SNAPSHOT')
    body = None
    if snapshot:
        race = json.loads(Path(snapshot).read_text())
        body = next(car['meshes'][0] for car in race['before']['vehicles'] if car['player'])
    static_assets.build(render, Path(os.environ['TANKRACER_ROUTE_INPUT']), combined=True, live_body=body)
    manifest = json.loads((output / 'assets.json').read_text())
    scene = json.loads((render / 'assets.json').read_text())
    if len(manifest['cases']) != 1:
        raise ValueError('combined execution requires one continuous level')
    symbols = {row['symbol'] for row in manifest['resources']}
    for resource in scene['resources']:
        if resource['symbol'] in symbols:
            raise ValueError('physics and rendering resource symbols overlap')
        manifest['resources'].append(dict(resource, file='render/' + resource['file']))
    manifest['sector_relocations'] += scene['sector_relocations']
    for name, digest in scene['sources'].items():
        manifest['sources'].append(dict(file=str(repository / name), sha256=digest))
    manifest['sources'].append(dict(file=str(Path(__file__).resolve()),
        sha256=hashlib.sha256(Path(__file__).read_bytes()).hexdigest()))
    manifest['rendering'] = dict(camera_cases=scene['camera_cases'],
        render_stage=scene['render_stage'], map_sha256=scene['map_sha256'],
        camera_sha256=scene['camera_sha256'],
        scope='Recorded camera views and the player body pose from each live game update.')
    # Code placement is application-owned. The SDK retains its ordinary source.
    for name in ['world', 'range_map', 'prepared_map', 'pvs', 'playback']:
        original = owner.parent / 'rcc' / (name + '.rs')
        manifest['sources'].append(dict(file=str(original), sha256=hashlib.sha256(original.read_bytes()).hexdigest()))
        source = original.read_text()
        source = source.replace('boot_resources', 'static_resources')
        (modules / (name + '.rs')).write_text('#![link_cseg = "render"]\n' + source)
    for name, segment in [('impact', 'frame'), ('tank_response', 'frame'), ('ground', 'app'),
                          ('scene_query', 'world'), ('ground_response', 'frame'),
                          ('deform_contact', 'frame'),
                          ('projectile_trail', 'app'), ('particle_sprite', 'app'), ('quad_pool', 'app')]:
        original = owner.parent / 'rcc' / (name + '.rs')
        manifest['sources'].append(dict(file=str(original), sha256=hashlib.sha256(original.read_bytes()).hexdigest()))
        source = original.read_text()
        (modules / (name + '.rs')).write_text(f'#![link_cseg = "{segment}"]\n' + source)
    source = (render / 'map_stage.rs').read_text().replace('boot_resources', 'static_resources')
    (modules / 'map_stage.rs').write_text('#![link_cseg = "render"]\n' + source)
    (modules / 'static_resources.rs').write_bytes((render / 'tankracer_static.rs').read_bytes())
    (modules / 'frame_output.rs').write_text('''use crate::dsl_rt::*;
mod range_map;
pub use range_map::Renderer;

pub const SPARKS_LIVE: bool = false;

pub fn spark_initial() -> Buf<u16, 64> {
    Buf::new([65535; 64])
}

pub fn draw(renderer: &mut Renderer, frame: u16, _sparks: Array<u16>,
            basis: Array<u16>, motion: Array<u16>) {
    renderer.draw(frame, basis, motion);
}
''')
    (output / 'assets.json').write_text(json.dumps(manifest, indent=2) + '\n')


if __name__ == '__main__':
    main()
