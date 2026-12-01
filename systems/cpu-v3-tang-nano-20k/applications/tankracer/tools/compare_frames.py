"""Compare functional frame outputs with near-depth and effect-region checks."""
import argparse
import json
import math
from pathlib import Path
import re
import struct

from PIL import Image

WIDTH, HEIGHT = 400, 240
PIXELS = WIDTH * HEIGHT


def frames(folder):
    result = {}
    for path in folder.glob('frame-*.json'):
        if not re.fullmatch(r'frame-\d{3}\.json', path.name):
            continue
        value = json.loads(path.read_text())
        if value['format'] not in ('tankracer.gpu-input.v1', 'tankracer.frame-output.v1'):
            raise ValueError(f'unsupported frame format: {path}')
        frame = value['frame']
        if frame in result or not 1 <= frame <= 192:
            raise ValueError(f'invalid or duplicate frame: {path}')
        result[frame] = value
    if not result:
        raise ValueError(f'no frame metadata in {folder}')
    return result


def pixels(folder, frame):
    with Image.open(folder / f'frame-{frame:03}.ppm') as image:
        if image.size != (400, 240) or image.mode != 'RGB':
            raise ValueError('expected a 400x240 RGB output')
        rgb = image.tobytes()
    depth = (folder / f'frame-{frame:03}.d16').read_bytes()
    if len(depth) != 400 * 240 * 2:
        raise ValueError('expected a 400x240 little-endian D16 plane')
    return rgb, struct.unpack('<96000H', depth)


def compare_planes(rgb0, z0, rgb1, z1, near, near_mode):
    row = dict(rgb_changed=0, depth_changed=0, near_pixels=0,
               near_rgb_changed=0, near_depth_changed=0, maximum_channel_delta=0)
    for pixel, (a, b) in enumerate(zip(z0, z1, strict=True)):
        at = pixel * 3
        delta = max(abs(rgb0[at + i] - rgb1[at + i]) for i in range(3))
        row['rgb_changed'] += delta != 0
        row['depth_changed'] += a != b
        tested_depth = min(a, b) if near_mode == 'union' else a
        if tested_depth < near * 256:  # Native D16 retains eight fractional render-unit bits.
            row['near_pixels'] += 1
            row['near_rgb_changed'] += delta != 0
            row['near_depth_changed'] += a != b
        row['maximum_channel_delta'] = max(row['maximum_channel_delta'], delta)
    return row


def compare_region(rgb0, z0, rgb1, z1, region):
    x0, y0, x1, y1 = region
    color_changed = depth_changed = maximum_delta = 0
    for y in range(y0, y1):
        for pixel in range(y * WIDTH + x0, y * WIDTH + x1):
            at = pixel * 3
            delta = max(abs(rgb0[at + i] - rgb1[at + i]) for i in range(3))
            color_changed += delta != 0
            depth_changed += z0[pixel] != z1[pixel]
            maximum_delta = max(maximum_delta, delta)
    return dict(rgb_changed=color_changed, depth_changed=depth_changed,
                maximum_channel_delta=maximum_delta, pixels=(x1 - x0) * (y1 - y0))


def rgb565_image(words):
    out = bytearray(len(words) * 3)
    for i, word in enumerate(words):
        red, green, blue = word >> 11, (word >> 5) & 63, word & 31
        out[3*i:3*i+3] = bytes((red << 3 | red >> 2,
                                green << 2 | green >> 4, blue << 3 | blue >> 2))
    return out


def live_pixels(folder, frame):
    raw = (folder / f'{frame:05}.rgb565').read_bytes()
    depth = (folder / f'{frame:05}.d16').read_bytes()
    if len(raw) != 192000 or len(depth) != 192000:
        raise ValueError('expected 400x240 little-endian RGB565 and D16 planes')
    return rgb565_image(struct.unpack('<96000H', raw)), struct.unpack('<96000H', depth)


def compare_live(before, after, reference_frame, live_frame, near, near_mode, region,
                 reference_live_frame):
    if reference_live_frame is not None:
        reference_frame = reference_live_frame
        reference_rgb, reference_depth = live_pixels(before, reference_frame)
    else:
        rgb, reference_depth = pixels(before, reference_frame)
        # Recover the RGB565 words from the full-range workload PPM.
        reference = (((r * 31 + 127) // 255) << 11 |
                     ((g * 63 + 127) // 255) << 5 | (b * 31 + 127) // 255
                     for r, g, b in zip(rgb[::3], rgb[1::3], rgb[2::3], strict=True))
        reference_rgb = rgb565_image(list(reference))
    planes = (reference_rgb, reference_depth, *live_pixels(after, live_frame))
    row = dict(frame=reference_frame, live_frame=live_frame,
               **compare_planes(*planes, near, near_mode))
    if region:
        row['region'] = compare_region(*planes, region)
    return row


def compare(before, after, near, color_budget=0, depth_budget=0, near_mode='baseline',
            live_frame=None, reference_frame=1, *, region=None,
            region_color_budget=0, region_depth_budget=0, reference_live_frame=None):
    if near_mode not in ('baseline', 'union'):
        raise ValueError('near mode must be baseline or union')
    if reference_live_frame is not None and (reference_live_frame < 0 or live_frame is None):
        raise ValueError('a zero-based reference live capture requires a live capture to compare')
    if region is not None:
        x0, y0, x1, y1 = region
        if not (0 <= x0 < x1 <= WIDTH and 0 <= y0 < y1 <= HEIGHT):
            raise ValueError('region must be a nonempty rectangle within the frame')
        if not all(0 <= budget <= (x1 - x0) * (y1 - y0)
                   for budget in (region_color_budget, region_depth_budget)):
            raise ValueError('region budgets must be within the rectangle pixel count')
    elif region_color_budget or region_depth_budget:
        raise ValueError('region budgets require a rectangle')
    if live_frame is not None:
        rows = [compare_live(before, after, reference_frame, live_frame, near, near_mode, region,
                             reference_live_frame)]
    else:
        left, right = frames(before), frames(after)
        if left.keys() != right.keys():
            raise ValueError('frame sets differ')
        rows = []
        for frame in sorted(left):
            rgb0, z0 = pixels(before, frame)
            rgb1, z1 = pixels(after, frame)
            rows.append(dict(frame=frame,
                             **compare_planes(rgb0, z0, rgb1, z1, near, near_mode),
                             triangles_before=left[frame]['triangles'], triangles_after=right[frame]['triangles'],
                             meshlets_before=left[frame]['meshlets'], meshlets_after=right[frame]['meshlets']))
            if region:
                rows[-1]['region'] = compare_region(rgb0, z0, rgb1, z1, region)
    result = dict(format='tankracer.frame-comparison.v1', frames=len(rows), near_render_units=near, near_selection=near_mode,
                near_rgb_equal=all(r['near_rgb_changed'] == 0 for r in rows),
                near_depth_equal=all(r['near_depth_changed'] == 0 for r in rows),
                near_color_budget_per_frame=color_budget, near_depth_budget_per_frame=depth_budget,
                near_gate_passed=all(r['near_rgb_changed'] <= color_budget
                                     and r['near_depth_changed'] <= depth_budget for r in rows),
                scope=('Near pixels use the union of both opaque D16 planes. ' if near_mode == 'union'
                       else 'Near pixels use baseline opaque D16. ') +
                      'An effect rectangle includes all its pixels regardless of depth. '
                      'Far differences remain explicit per frame.',
                rows=rows)
    if region:
        result['region'] = dict(bounds=list(region), color_budget_per_frame=region_color_budget,
                                depth_budget_per_frame=region_depth_budget,
                                gate_passed=all(row['region']['rgb_changed'] <= region_color_budget
                                                and row['region']['depth_changed'] <= region_depth_budget
                                                for row in rows))
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('before', type=Path)
    parser.add_argument('after', type=Path)
    parser.add_argument('--near', type=float, required=True, help='Positive render-unit depth')
    parser.add_argument('--out', type=Path, required=True)
    parser.add_argument('--live-frame', type=int, help='Compare this zero-based game flow capture')
    reference = parser.add_mutually_exclusive_group()
    reference.add_argument('--reference-frame', type=int, default=1, help='Reference workload capture number')
    reference.add_argument('--reference-live-frame', type=int, help='Zero-based reference game flow capture')
    parser.add_argument('--near-mode', choices=('baseline', 'union'), default='baseline',
                        help='Use both depth planes to include newly appearing near geometry')
    parser.add_argument('--near-color-budget', type=int, default=0, help='Allowed changed near RGB pixels per frame')
    parser.add_argument('--near-depth-budget', type=int, default=0, help='Allowed changed near D16 pixels per frame')
    parser.add_argument('--region', type=int, nargs=4, metavar=('X0', 'Y0', 'X1', 'Y1'),
                        help='Effect or prop rectangle, excluding its right and bottom edges')
    parser.add_argument('--region-color-budget', type=int, default=0, help='Allowed changed RGB pixels in the rectangle')
    parser.add_argument('--region-depth-budget', type=int, default=0, help='Allowed changed D16 pixels in the rectangle')
    args = parser.parse_args()
    if not math.isfinite(args.near) or not 0 < args.near < 256:
        parser.error('near depth must be finite and within D16 range')
    if args.out.exists():
        parser.error('a fresh output file is required')
    if not 0 <= args.near_color_budget <= PIXELS or not 0 <= args.near_depth_budget <= PIXELS:
        parser.error('near budgets must be within the pixel count')
    if args.live_frame is not None and (args.live_frame < 0 or not 1 <= args.reference_frame <= 192):
        parser.error('live capture indices begin at zero and reference indices are in 1..192')
    try:
        result = compare(args.before, args.after, args.near, args.near_color_budget, args.near_depth_budget,
                         args.near_mode, args.live_frame, args.reference_frame, region=args.region,
                         region_color_budget=args.region_color_budget, region_depth_budget=args.region_depth_budget,
                         reference_live_frame=args.reference_live_frame)
    except ValueError as exc:
        parser.error(str(exc))
    args.out.parent.mkdir(parents=True, exist_ok=True)
    args.out.write_text(json.dumps(result, indent=2) + '\n')
    print(json.dumps({key: value for key, value in result.items() if key != 'rows'}))
    return 0 if result['near_gate_passed'] and result.get('region', {}).get('gate_passed', True) else 1


if __name__ == '__main__':
    raise SystemExit(main())
