# Original three-speed bank archive

The table below records the historical three-speed build. The [live bank](../README.md)
uses the [complete CUP archive](../library/README.md), a 16-step engine and
the vehicle-one horn. The live importer does not read this directory.

These fifteen mono PCM16 files retain the original sample rates and bytes.
[manifest.json](manifest.json) identifies the source filenames, formats,
revision and hashes. Keep the original recordings unchanged.

| Original WAV | Derived clip | Stored pages | Processing |
| --- | --- | --- | --- |
| `enloopb2.wav` | `idle`, `cruise`, `rev` | 1 each | Loop; pitch 0.70, 1.00, 1.35 |
| `nuskid1.wav` | `skid` | 6 | Loop |
| `turrloop.wav` | `turret` | 4 | Loop; unused in this build |
| `clang3.wav` | `clank` | 3 | One-shot |
| `crash9.wav` | `crash` | 5 | One-shot |
| `collide.wav` | `collide` | 4 | One-shot |
| `fire1.wav` | `cannon` | 6 | One-shot |
| `shell4-1.wav` | `concussion` | 8 | One-shot |
| `expldshl.wav` | `blast` | 10 | One-shot |
| `homing.wav` | `rocket` | 9 | One-shot |
| `selfx2.wav` | `boost` | 7 | One-shot |
| `pickup10.wav` | `pickup` | 4 | One-shot |
| `strtbeep.wav` | `count` | 3 | One-shot |
| `gobeep.wav` | `go` | 5 | One-shot |
| `horn3.wav` | `horn` | 2 | One-shot |

Stored pages describe the earlier mono 48 kHz PCM16 edits, not the durations
of the source recordings. Refer to the [current import report](../import.json)
for the selected clips and conversion settings.
