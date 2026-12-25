# Valley

The ground and grass programs use the low and high halves of RF5 as
independent scratch row pointers. The last stream step prepares the first
address. Its read prepares the second, saving three steps per vertex.

A 400 by 240 flight over a procedurally generated landscape. Indexed geometry
reads fetch terrain displacement, height-dependent colors and wind tables.
The CPU selects one of 23 command streams, then patches camera and lookup
addresses, layer opacity and icon descriptors. The flight loops every 48 seconds
at 30 presentations per second. Clouds return after three flights.

| Controller | Action |
| --- | --- |
| Start | Hide or reveal the icon strip. Shortcuts remain active. |
| Circle | Toggle mountain height with a 90-frame spring. |
| Left / Right | Toggle pines / rocks. |
| Square | Toggle river highlights. |
| Up / Down | Toggle clouds / cloud shadows. |
| Cross | Pause or resume the camera. Music, swaying trees and transitions continue. |
| L1 / R1 | Change speed between half, normal and double. |
| Triangle | Restore all layers, tall mountains, normal speed and motion. |

Pines have fixed roots. Nine elevation bands shrink above the tree line and
spring back when the terrain drops. The scene keeps one animation cursor
per band. The ground has no traveling wave.

## Audio

The [Display PCM interface](../../docs/audio.md) plays a 36-second melody and
chords on voice 0. The 422 pages occupy physical pages 16–63 then 624–997.
Page 504 holds silence. Pages 505–509 contain enable, disable, pause, resume
and reset respectively. Each is a single strike fading to zero inside a page.
Voices 1–3 take cues on button edges, followed by silence. Holding a key does
not retrigger it. Simultaneous actions prioritize reset, pause, menu, layer
and speed in that order. A speed limit makes no sound. If all three slots
are occupied a new cue is dropped to avoid blocking a frame.

See [sound synthesis](tools/music.py), [sample placement](../../tools/pcm_score.py)
and [input and page scheduling](rcc/main.rs). Build with Python 3 and NumPy
from the repository root.

```powershell
cargo run --release -p cpu-v3-tools --bin cpu-v3-app -- build demo-valley --out target/valley
$demo = @('run','--release','-p','cpu-v3-tang-nano-20k','--features','geometry-control-upload','--example','demo_valley','--')
cargo @demo check target/valley/cpu-v3-boot.bin
python -B systems/cpu-v3-tang-nano-20k/examples/demo_valley/tools/assets.py --tests --output target/valley-frames
cargo @demo render target/valley-frames/f0.bin
```

The input test uses the compiled application with simulated controller and
display events. The render fixture separately runs the GPU cycle model.
