# CUP audio candidate library

This offline library archives all **85** supplied CUP WAVs and prepares **99**
converted candidates. The live game still uses the selected clips in the parent
audio directory. Adding a file here does not add a PCM page, voice or runtime
calculation to the game.

- [Originals](originals/manifest.json): complete, immutable CUP WAVs, original
  filenames/formats, upstream paths, revision and SHA-256. The original
  [resource index](originals/source-audio.json) is also archived byte-for-byte.
- [Full-length PCM](INVENTORY.md): 85 mono 48 kHz PCM16 files under `pcm/`, keeping
  complete source durations. DC removal, RMS/peak leveling and 1 ms edge fades
  happen offline. These are full-length candidates, not the shorter game-bank
  edits. The inventory links every WAV and shows its page cost when selected.
- [Loop candidates](catalog.json): 14 exact-page variants under `loops/`.
  Bronze/Silver/Gold engines each have one-page idle/cruise/rev variants at
  pitch factors 0.70/1.00/1.35. Menu engine, skid, water, shield and turret have
  prepared loops. Other ambient sounds retain their complete PCM; prepare a
  seamless page loop when their actual scene selects them.
- [Catalog](catalog.json): source/output hashes, source mapping, tool/helper and
  dependency versions, frame/page counts, pitch, RMS, peak and loop seam steps.

The [legacy source archive](../source/README.md) records the earlier three-speed
bank. The current [importer](../../../tools/import_race_audio.py) reads the
complete originals here, including the vehicle-one horn and both layers of
each hard impact.

## Game selection

The [inventory](INVENTORY.md) lists the renderings that use each source.
The [selected bank](../README.md) and [import report](../import.json) define
which clips actually ship. The default PCM bank uses 118 physical pages (944 KiB).
The combined packed-loop bank uses 122 pages (976 KiB). Both have 158
logical slots. See the [memory contract](../../../../../docs/tankracer-memory.md).

The four voices carry the engine, weapons, impacts and feedback. The PCM feedback
voice plays one-shot cues before shield, water, skid and turret. A packed
shield reserves that voice while active. Player cues can use a free weapon
or impact voice. Turret sound follows actual rotation. The standalone
candidates remain available for future menus, other cups and map-specific
events. Check page placement and voice priority before adding another cue.

## Rebuild and verify

The [converter](../../../tools/import_audio_library.py) uses the same dependency
versions as [the selected-bank importer](../../../tools/requirements-audio.txt).
From the application directory:

```powershell
python -B tools/import_audio_library.py
python -B tools/import_audio_library.py --verify
python -B tools/check_audio_library.py
```

Normal conversion reads the archived originals and source index, plus the parent
bank report for selection labels; no external CUP checkout is needed. The
one-time `--capture-source` argument accepts the CUP `assets/resources/audio`
directory, containing `audio.json` and `samples/`. Capture preflights all files
and refuses to overwrite an original or source index with different bytes.

To introduce a new converter, preserve `originals/`, regenerate `pcm/`, `loops/`
and `catalog.json`, then review their hashes and audition the selected edits.
Rebuild the catalog after changing bank selection so its selection snapshot
stays current. The bank packer only reads the explicitly selected parent WAVs.
