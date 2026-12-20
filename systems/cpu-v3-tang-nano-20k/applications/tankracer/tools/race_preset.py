"""One build selects one race clock and one set of derived animation tables."""
import os
from pathlib import Path

NAME = os.environ.get('TANKRACER_PRESET', '20fps')
FPS = {'20fps': 20, '30fps': 30}[NAME]
SOURCE = Path(__file__).resolve().parents[1] / 'presets' / NAME / 'race_timing.rs'
# The sector cache describes the physical trajectory at exactly 50 ms.
AIRBORNE_CACHE = FPS == 20
# A 33/33/34 ms cycle differs from the ideal age by at most 2/3 ms.
BAND_TOLERANCE = 0 if FPS == 20 else 30
PICKUP_DECAY = 192
PICKUP_STEP = PICKUP_DECAY * 1000 // FPS


def write_module(modules):
    # Quantize the 16-bit lifetime delta in units of 128 to keep age math narrow.
    assert PICKUP_STEP % 128 == 0
    (modules / SOURCE.name).write_text(SOURCE.read_text() + f"""
pub const VBLANKS: u16 = {60 // FPS};
pub const BAND_TOLERANCE: u16 = {BAND_TOLERANCE};
pub const PICKUP_BUCKETS: u16 = {PICKUP_STEP // 128};
""")
