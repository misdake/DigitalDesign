# Tank Racer race audio

The live 30 FPS image uses four fixed-rate 48 kHz PCM16 hardware voices.
All resampling, pitch variants, release compression and layering happen offline.
No CPU mixing, sample decoding, runtime pitch synthesis or audio allocation is used.

## Selected bank and originals

The [complete source archive](library/README.md) preserves 85 original WAVs and
99 full-duration or loop candidates. Rebuilding the selected bank uses
`python -B tools/import_race_audio.py` from the application directory. The
[import report](import.json) records hashes, the common gain, source layers,
frequencies and conversion methods. The older `source/` archive and three
legacy engine WAVs remain for provenance; the packer does not select them.

The base bank keeps **134 logical slots**, including 40 unused aliases; 24
extension indices follow them. In the default PCM profile the
39 renderings occupy **118 physical pages (944 KiB)**: 80 contiguous pages
(640 KiB) and 38 pages (304 KiB) in CSEG 1–6 tails. These are separate counts,
not 134 pages plus 118 more. Production packing checks code overlap and the
normal loader validates every resource. No framebuffer or command-buffer
ownership changes are required. See the [memory contract](../../../../docs/tankracer-memory.md).

| Lane / resource | Selected WAVs | Pages |
|---|---|---|
| Engine | `engine_00.wav` through `engine_15.wav` | 32 total |
| Weapon | `clank`, `cannon`, `concussion`, `rocket`, `boost` | 3, 4, 4, 5, 3 |
| Impact | `crash`, `collide`, `blast`, `surface` | 4, 3, 6, 2 |
| Feedback | `pickup`, `count`, `go`, `horn` | 3, 7, 9, 5 |
| Background | `skid`, `turret` | 2, 1 |
| Extended impact | `extended/hard_crash`, `hard_collide`, `land` | 5 each |
| Extended feedback | `extended/reverse`, `water` | 4, 2 |
| Shield | `extended/shield_low`, `shield`, `shield_high` | 1 each |

One silent page is included. The first 94 rendered base pages are split after
page 80; the remaining 14 precede the 24 extended pages in the scattered tails.
A packed byte token below 128 names an absolute CSEG page. A token of 128 or
more names a relocatable base-page offset after subtracting 128. Always rebuild
the table and image together; logical clip numbers are not physical addresses.

Replacement WAVs must be mono 48000 Hz PCM16. Loops fill their declared extent;
one-shots may be shorter and their last page is zero padded. Missing base clips
alias silence. Keep the approved tail reservations synchronized with the split.
The selected source mapping is Bronze engine `enloopb2` and vehicle-one `horn1`.

## Offline sound decisions

Engine frequency is `12000 + ((abs(rpm) * 1700) >> 14)`. Sixteen variants
cover 12000–37500 Hz with hysteresis between adjacent bins. The two idle
pages and the short acceleration steps leave more room for sustained driving.

| Bin | 0 | 1–7 | 8–9 | 10 | 11 | 12–13 | 14–15 |
|---|---:|---:|---:|---:|---:|---:|---:|
| Pages per bin | 2 | 1 | 3 | 5 | 4 | 3 | 1 |

Each 4096-sample page lasts 85.33 ms. The converter selects a contiguous
run of source audio and resamples each section between rising zero crossings
to one page. It minimizes local pitch change and favors similar slopes at
page boundaries. The player uses the same loop mechanism as the other voices.
It wraps within the selected clip and starts a new pitch on its first page
when the mailbox allows. No runtime interpolation or crossfade is needed.

A single common amplitude scale preserves relative source loudness. Countdown
and GO keep substantially longer reverberation than the earlier bank. Shortened
one-shots preserve the first 128 ms when release compression is needed, then
use offline WSOLA instead of increasing pitch. Strong ground/tank attacks contain
both ordinary and hard source layers. Full unshortened material remains in the
candidate library for future converters or a different allocation.

## Requests and playback

[The mixer](../../driving/race_audio.rs) consumes merged events once per update.
Weapon IDs 1/2 select clank, 3 rocket, 5 concussion, 7 boost, 8 no fire cue, and
other IDs cannon. Pickups and successful explosion creation publish requests;
explosions are not inferred from live counts. Distant explosions use coarse X/Z
attenuation and merge on the impact lane. No additional object scan is performed.

Countdown/GO cues use remaining-time thresholds 2000, 1000 and 0 ms,
independent of the HUD display-stage timing.

Countdown RPM is published while its DSEG is already mapped. It is used before
driving through frame 200; normal driving uses the existing engine display RPM.
The audio snapshot also publishes shield state and actual turret movement.
Gameplay protection timers retain their original publication and behavior.

Ground and tank deltas use maximum component plus one quarter of each other
component. Ordinary contact starts above 100000; hard ground above 400000;
hard tank above 300000. Landing uses penetrating force above 6000000. Quiet
contacts scale down. A scrape rearms after six consecutive quiet updates
(200 ms at 30 fps). A newly detected hard hit or landing can still interrupt
an occupied impact lane. Material 8 has its own surface-entry cue.

Feedback priority is countdown/GO, pickup, horn, reverse, then shield, water,
road skid and turret backgrounds. Reverse follows negative throttle without
braking and repeats about once per second. Water includes extra-plane contact
and has no forward-speed gate. Skid gain follows lateral speed above 50000;
small hysteresis suppresses chatter. The PCM fallback has three shield pitch levels.
The [packed profiles](../../../../docs/tankracer-rate-audio.md) with a shield
table reserve lane 3 for its variable-rate loop and route short player cues
to available PCM lanes during shielding.

Each voice submits at most one page per update after checking its mailbox.
Full slots never advance the cursor. A one-shot explicitly returns to silence
or the current background. Gain changes follow the page that actually becomes
active, avoiding premature amplification of the previous background. The maximum
per-side gain sum is 64: engine 10, weapon 12, impact 14 and countdown/GO 28.
Other feedback uses at most 14. Pause immediately mutes and continues submitting
silence. Transition draining has a 12-refresh bound. Queued pages cannot be cancelled.

## Verification and limits

Run `tools/check_race_audio.py`, `tools/check_import_race_audio.py` and
`tools/check_audio_library.py`. They check exact physical reconstruction,
packed tags, source hashes, reproducible conversion and candidate exclusion.
The system host target's `tankracer_audio::` tests execute the actual RCC mixer
with bounded CPU and mailbox peers, including phase, backpressure, gain timing,
countdown RPM, hysteresis, canonical triggers and stop/resume.

Record a rebuilt image with the [30 FPS SIM commands](../../tools/README.md#race-audio-import-and-sim-recording).
SIM WAVs are hardware-page playback results, not offline montages. SIM does not
qualify physical HDMI or real bus timing. Fixed page boundaries still add up to
roughly 171 ms of cue latency. Pitch is stepped, long releases are shortened,
backgrounds share one lane and opponent engines/independent ambience are omitted.
