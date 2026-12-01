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
    manifest = json.loads((output / 'assets.json').read_text())
    snapshot = os.getenv('TANKRACER_RACE_SNAPSHOT')
    if not snapshot and manifest['native_opponents']:
        snapshot = output / 'race-start.json'
    player = json.loads(Path(snapshot).read_bytes()) if snapshot else {}
    track_travel = [0] * 18
    for car in player.get('before', {}).get('vehicles', []):
        slot = car['slot']
        values = car['track_travel']
        if not 0 <= slot < 9 or len(values) != 2 or any(not 0 <= v < 1 << 32 for v in values):
            raise ValueError('invalid recorded track travel')
        track_travel[slot * 2:slot * 2 + 2] = values
    static_assets.build(render, Path(os.environ['TANKRACER_ROUTE_INPUT']), combined=True,
                        player_aerial=player.get('player_aerial'),
                        player_mesh_vertices=player.get('player_mesh_vertices'),
                        fragment_catalog=output, track_travel=track_travel)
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
        dynamic=scene['dynamic'], prop_ring=scene['prop_ring'],
        scope=('Live vehicles, scene props and particles with the game camera.'
               if os.getenv('TANKRACER_LIVE_INPUT') == '1'
               else 'Live vehicles, scene props and particles with recorded camera input.'))
    # Code placement is application-owned. The SDK retains its ordinary source.
    for name in ['world', 'range_map', 'prepared_map', 'pvs', 'playback', 'dynamic',
                 'effects', 'race_props', 'render_settings', 'live_pose', 'live_renderer',
                 'live_mesh', 'live_fragments', 'live_scene', 'live_fx', 'live_flame', 'live_shield',
                 'live_camera', 'pickup_mesh', 'live_shadow', 'live_hud']:
        original = owner.parent / 'rcc' / (name + '.rs')
        manifest['sources'].append(dict(file=str(original), sha256=hashlib.sha256(original.read_bytes()).hexdigest()))
        source = original.read_text()
        source = source.replace('boot_resources', 'static_resources')
        (modules / (name + '.rs')).write_text('#![link_cseg = "render"]\n' + source)
    for name, segment in [('impact', 'frame'), ('tank_response', 'frame'), ('ground', 'frame'),
                          ('scene_query', 'world'), ('ground_response', 'frame'),
                          ('deform_contact', 'frame'),
                          ('projectile_trail', 'frame'), ('particle_sprite', 'app'), ('quad_pool', 'app'),
                          ('mesh_break', 'parents')]:
        original = owner.parent / 'rcc' / (name + '.rs')
        manifest['sources'].append(dict(file=str(original), sha256=hashlib.sha256(original.read_bytes()).hexdigest()))
        source = original.read_text()
        (modules / (name + '.rs')).write_text(f'#![link_cseg = "{segment}"]\n' + source)
    source = (render / 'map_stage.rs').read_text().replace('boot_resources', 'static_resources')
    (modules / 'map_stage.rs').write_text('#![link_cseg = "render"]\n' + source)
    camera = json.loads((output / 'chase-camera.json').read_bytes())
    if camera['yaw_scale'] <= 0:
        raise ValueError('chase camera requires a positive yaw scale from OBPARAMS')
    layout = [*camera['near'], camera['pitch'], *camera['rotation_speed'], camera['yaw_scale']]
    words = [word for value in layout for word in (value & 65535, (value >> 16) & 65535)]
    source = (render / 'tankracer_static.rs').read_text()
    (modules / 'static_resources.rs').write_text(
        source + static_assets.word_table('LIVE_CHASE_TUNING', words))
    spark_rows = manifest.get('spark_qualification', {}).get('initial', '[65535; 64]')
    (modules / 'frame_output.rs').write_text('''use crate::dsl_rt::*;
mod live_renderer;
mod live_fx;
mod live_camera;
pub use live_renderer::Renderer;
pub use live_fx::Frame;
pub use live_camera::Chase;
pub const LIVE_VIEW: bool = true;
static SCENE_CHANGED: Buf<u16, 15> = Buf::new([65535; 15]);

pub fn scene_changed(object: u16) {
    if object < 240 {
        let mut bits = SCENE_CHANGED.as_array();
        bits[object >> 4] |= 1u16 << (object & 15);
    }
}

pub const SPARKS_LIVE: bool = true;

pub fn draw(renderer: &mut Renderer, frame: u16, sparks: Array<u16>,
            scene: &Frame, view: Ptr) {
    let counters = renderer.draw(scene, view, SCENE_CHANGED.as_array(), sparks);
    if crate::DRIVING_HOST_REPLAY {
        dev_send(7, 8, counters.hi_bits());
        dev_send(7, 11, counters.lo_bits());
    }
}
''' + f'pub fn spark_initial() -> Buf<u16, 64> {{ Buf::new({spark_rows}) }}\n')
    (output / 'assets.json').write_text(json.dumps(manifest, indent=2) + '\n')


if __name__ == '__main__':
    main()
