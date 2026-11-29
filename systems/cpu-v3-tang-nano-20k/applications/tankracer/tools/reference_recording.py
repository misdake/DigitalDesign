"""Attach passive recorded-frame probes to the disposable Rust reference."""
import hashlib
import json
from pathlib import Path


def attach(root: Path, output: Path, game: Path):
    probe = Path(__file__).with_name('reference_recorded_frame.rs').resolve()
    prefix = 'crate::rcc_recorded_frame::'
    edits = {
        'lib.rs': [('', '\n#[path=' + json.dumps(probe.as_posix()) +
                    '] pub mod rcc_recorded_frame;\n')],
        'vehicle_runtime.rs': [('', '''
impl SinglePlayer {
    pub fn rcc_recorded_turbo(&self) -> tankracer_assets::object_catalog::Turbo {
        self.profiles[self.player.0].turbo
    }
}
''')],
        'random.rs': [
            ('pub fn next(seed: &mut u32) -> u32 {',
             '#[track_caller]\npub fn next(seed: &mut u32) -> u32 {\n    let previous = *seed;'),
            ('    *seed\n}', f'    {prefix}random(seed, previous, std::panic::Location::caller());\n    *seed\n}}'),
        ],
        'vehicle_runtime/execution.rs': [
            ('        if method == vehicle_loading::APPLY_BOOST {',
             f'        let _trace = {prefix}enter("dispatch", call.entity.0, i32::from(method.0));\n'
             '        if method == vehicle_loading::APPLY_BOOST {'),
            ('        if !player.visible {',
             f'        {prefix}tank(id, player, &self.frame, self.shared.random);\n'
             f'        let _trace = {prefix}enter("tank", player.physics.entity.0, 0);\n'
             '        if !player.visible {'),
        ],
        'vehicle_runtime/opponents.rs': [
            ('        let driving = self.vehicles.entries[id.0].as_ref().ok_or(-1)?.race.driving;',
             f'        let head = {prefix}enter("opponent-visibility", call.entity.0, 0);\n'
             '        let driving = self.vehicles.entries[id.0].as_ref().ok_or(-1)?.race.driving;'),
            ('        if !far {\n            self.update_car(id, &mut call, env)?;\n        }',
             '        drop(head);\n        if !far {\n            self.update_car(id, &mut call, env)?;\n        }\n'
             f'        let decisions = {prefix}enter("opponent-decisions", call.entity.0, 0);'),
            ('        drop(head);',
             f'        {prefix}opponent(id, self.vehicles.entries[id.0].as_ref().unwrap(), far, false);\n'
             '        drop(head);'),
            ('        if car.turret.center_lock > 0 {',
             f'        {prefix}opponent(id, car, far, true);\n'
             f'        drop(decisions);\n        let _tail = {prefix}enter("opponent-tail", call.entity.0, 0);\n'
             '        if car.turret.center_lock > 0 {'),
            ('        let notify = car.physics.contact.response.timer < 1;',
             f'        let _fire = {prefix}enter("weapon", car.physics.entity.0, 0);\n'
             '        let notify = car.physics.contact.response.timer < 1;'),
        ],
        'vehicle_runtime/car_objects.rs': [
            ('                let relative = [',
             f'                let _hit = {prefix}enter("tank-contact", own.physics.entity.0, other.0 as i32);\n'
             '                let relative = ['),
        ],
        'vehicle_runtime/car.rs': [
            ('        let before = v.motion.velocity;\n        self.obstacles(id, context, env)?;',
             f'        let scene = {prefix}enter("scenery-contact", v.entity.0, 0);\n'
             '        let before = v.motion.velocity;\n        self.obstacles(id, context, env)?;\n'
             '        drop(scene);'),
        ],
        'session.rs': [
            ('        self.world.global_opponents().map_err(Error::World)?;',
             f'        let opponents = {prefix}enter("global-opponents", 0, 0);\n'
             '        self.world.global_opponents().map_err(Error::World)?;\n        drop(opponents);'),
            ('        .map_err(Error::World)?;\n        if weapons {\n            self.camera.pitch_offset',
             f'        .map_err(Error::World)?;\n        {prefix}world_end(self);\n'
             '        if weapons {\n            self.camera.pitch_offset'),
        ],
    }
    manifest = output / 'reference-overlay.json'
    metadata = json.loads(manifest.read_text())
    for file, replacements in edits.items():
        original = root / 'crates/game/src' / file
        entry = next(row for row in metadata['sources'] if Path(row['file']) == original)
        raw = original.read_bytes()
        target = game / 'src' / file
        if target.read_bytes() != raw + entry['appended'].encode():
            raise ValueError(f'Reference instrumentation input changed: {file}')
        content = raw.decode()
        for before, after in replacements:
            if not before:
                content += after
            elif content.count(before) == 1:
                content = content.replace(before, after)
            elif content.count(before.replace('\n', '\r\n')) == 1:
                content = content.replace(before.replace('\n', '\r\n'), after.replace('\n', '\r\n'))
            else:
                raise ValueError(f'Reference instrumentation anchor changed: {file}: {before}')
        instrumented = content.encode() + entry['appended'].encode()
        target.write_bytes(instrumented)
        entry['instrumented_sha256'] = hashlib.sha256(instrumented).hexdigest()
    metadata['recorded_frame_probe'] = dict(file=str(probe), sha256=hashlib.sha256(probe.read_bytes()).hexdigest())
    metadata['scope'] = 'Disposable reference overlay with private-call bridges and passive recorded-frame probes.'
    manifest.write_text(json.dumps(metadata, indent=2) + '\n')
