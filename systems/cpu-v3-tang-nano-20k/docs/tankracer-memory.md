# Tank Racer live race memory map

This layout covers a fresh eight-car race on ENGLAND with the 30 FPS preset,
PVS and shared geometry. Follow the [live build guide](../applications/tankracer/tools/README.md)
with `--geometry shared`. Read `cpu-v3-boot.map` and `application.buffers.json`
from the same build for exact asset addresses and lengths.

## SDRAM ownership

The ranges below use physical byte addresses with an exclusive end.
A DSEG window spans 32 KiB, a GPU sector 128 B and a PCM page 8 KiB.

| Start | End | Owner |
|---|---|---|
| `000000` | `020000` | CPU data, heap and stack |
| `020000` | `0E0000` | CSEG 1–6, 128 KiB each |
| `0E0000` | `100000` | Boot and entry code in CSEG 7 |
| `100000` | `400000` | Low asset bank, including working buffers |
| `400000` | `480000` | RGB565 surfaces A and B, 256 KiB each |
| `480000` | `4C0000` | D16 depth surface |
| `4C0000` | `4E0000` | Command slot A |
| `4E0000` | `7DF800` | High asset bank, including working buffers |
| `7DF800` | `7E0000` | Two 1 KiB UI pages |
| `7E0000` | `800000` | Command slot B |

## Race storage

The [packer](../applications/tankracer/tools/driving_assets.py) checks that
the first 240 object directory entries are fixed, the next 32 are available,
and the free list and initial weapon list are empty. Only transient objects
return to the [free list](../applications/tankracer/rcc/scene_lifecycle.rs).
Each transient object can therefore own one record of the largest supported
type, even if all 32 objects have the same type.

The [weapon allocator](../applications/tankracer/rcc/scene_creation.rs)
uses the directory index, independent of draw order.

```text
slot        = object_index - 240
DSEG page   = pool_page + (slot >> 4)
word offset = (slot & 15) * 800
```

Each of the two 32 KiB pages holds 16 slots and an end guard. A slot spans
800 16-bit words. Creation clears only the words used by the type (640 for
a projectile, 48 for a mine, 706 for an explosion and 86 for a UFO).
Inactive objects can still have readers. Release a slot only when its owner
is destroyed or unbound. Restored snapshots can have arbitrary free indices
and retain the separate pools for each type.

The dynamic collision table uses 32 rows of 76 words (4,864 B) in an 8 KiB
allocation. The [mutable vehicle mesh](../applications/tankracer/driving/recorded_race.rs)
uses 6,884 B rounded up to 8 KiB. Both buffers start on 32 KiB boundaries.
Clearing an entire DSEG window would overwrite neighboring assets.

## Command buffers

The [live renderer](../applications/tankracer/rcc/live_renderer.rs) alternates
between slots A and B. Prepared terrain and prop draws have separate storage.

| Start offset in either slot | Size | Use |
|---|---:|---|
| `00000` | 16 KiB | Dynamic commands, 128 sectors |
| `04000` | 48 KiB | Object snapshots, 384 sectors |
| `10000` | 64 KiB | Unused by the race, still protected by Boot |

Measure the padded command length and object write cursor separately in
16-bit words. The length passed to GPU START describes the submission
table alone. Check both cursors against their capacities on every submission
when changing batching, effects or map content.

## PCM capacity

The [audio bank](../applications/tankracer/assets/audio/README.md) has 134
base and 24 extension slots. All profiles place 80 pages in the contiguous
base asset. The default PCM bank uses 118 physical pages including silence
(944 KiB). The [combined rate profile](tankracer-rate-audio.md) uses 122
(976 KiB) to keep engine, start and shield tables resident together.
Each CSEG tail is one CB06 COPY ending at the segment boundary. The packer
checks for overlap against linked instructions in that profile.

| CSEG | PCM pages (inclusive) | Code limit (KiB) | Combined pages (inclusive) | Code limit (KiB) |
| --- | ---: | ---: | ---: | ---: |
| 1 | 23..31 | 56 | 23..31 | 56 |
| 2 | 46..47 | 112 | 46..47 | 112 |
| 3 | 57..63 | 72 | 55..63 | 56 |
| 4 | 74..79 | 80 | 74..79 | 80 |
| 5 | 88..95 | 64 | 87..95 | 56 |
| 6 | 106..111 | 80 | 105..111 | 72 |

The [player](../applications/tankracer/driving/race_audio.rs) reads a 79-word
map. Even slots use the low byte and odd slots use the high byte. Values
below 128 are absolute PCM page numbers in CSEG tails. For other values,
subtract 128 and add the linked base page. A clip can cross segments without
runtime copying. Unused slots share the silent page.

For scattered storage, subtract all COPY and ZERO ranges from each eligible
region. Round each remaining start up and end down to 8 KiB boundaries.
Count only complete pages. Recompute CSEG tails after the final link.
Using disjoint ranges requires a logical-to-physical page map and loader
validation. A smaller ZERO range frees SDRAM without a comparable reduction
in Flash image size.

The [Boot range checks](../boot-format/src/lib.rs) protect both full command
slots. Exclude their 16 unused pages from the audio budget until the loader,
packer and application agree on ownership. See [HDMI audio](audio.md) for
page queuing, cache writeback and playback lifetime.
