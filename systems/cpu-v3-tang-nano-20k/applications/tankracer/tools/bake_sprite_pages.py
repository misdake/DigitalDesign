"""Recover stable logical quantization pages from a native reference atlas."""

import argparse
from collections import defaultdict
import hashlib
import json
from pathlib import Path
import re
import struct
import zipfile


TILE_BYTES = 512
PAIR_BYTES = 2 * TILE_BYTES
SMOKE_CARDS = 512
BLAST_CARDS = 16
UNKNOWN_PAGE = 255


def digest(data):
    return hashlib.sha256(data).hexdigest()


def adjacent_quantization(a, b):
    differences = 0
    for (left,), (right,) in zip(struct.iter_unpack('<H', a), struct.iter_unpack('<H', b)):
        if left == right:
            continue
        differences += 1
        if differences > 1:
            return False
        for shift in (0, 4, 8, 12):
            if abs((left >> shift & 15) - (right >> shift & 15)) > 1:
                return False
    return differences == 1


def reference_index(directory):
    exact = defaultdict(set)
    halves = defaultdict(set)
    sources = {}
    for path in sorted(directory.glob('fx_texture_*.bin')):
        match = re.fullmatch(r'fx_texture_(\d+)\.bin', path.name)
        if not match:
            continue
        page = int(match[1])
        data = path.read_bytes()
        if len(data) != 256 * TILE_BYTES or not 0 <= page < 15:
            raise ValueError(f'invalid reference atlas page {path.name}')
        sources[path.name] = digest(data)
        for first in range(0, len(data), TILE_BYTES):
            tile = data[first:first + TILE_BYTES]
            exact[tile].add(page)
            halves[0, tile[:256]].add(tile)
            halves[1, tile[256:]].add(tile)
    if not sources:
        raise ValueError('no reference atlas pages found')
    return exact, halves, sources


def candidate_pages(data, exact, halves):
    for start in range(0, len(data), TILE_BYTES):
        tile = data[start:start + TILE_BYTES]
        if tile in exact:
            yield exact[tile]
            continue
        # Float-to-RGBA4444 ties can move one source texel by one channel step.
        near = set()
        for other in halves[0, tile[:256]] | halves[1, tile[256:]]:
            if adjacent_quantization(tile, other):
                near.update(exact[other])
        yield near


def unique_page(candidates):
    return next(iter(candidates)) if len(candidates) == 1 else UNKNOWN_PAGE


def read_page_directory(path, smoke, blast):
    info = json.loads(path.read_bytes())
    if (info['format'] != 'tankracer.sprite-pages.v2'
            or info['live_sha256'] != {'smoke': digest(smoke), 'blast': digest(blast)}):
        raise ValueError('sprite page directory does not identify the live tiles')
    smoke_pages, blast_faces = info['smoke_pages'], info['blast_face_pages']
    if (len(smoke_pages) != SMOKE_CARDS or len(blast_faces) != BLAST_CARDS * 2
            or any(type(page) is not int or not (0 <= page < 15 or page == UNKNOWN_PAGE)
                   for page in smoke_pages + blast_faces)):
        raise ValueError('invalid sprite page directory')
    return smoke_pages, blast_faces


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('reference_atlases', type=Path)
    parser.add_argument('smoke_reference_colors', type=Path)
    parser.add_argument('sprites_zip', type=Path)
    parser.add_argument('output', type=Path)
    args = parser.parse_args()
    exact, halves, sources = reference_index(args.reference_atlases)
    smoke_before_fringe = args.smoke_reference_colors.read_bytes()
    with zipfile.ZipFile(args.sprites_zip) as package:
        sprites = json.loads(package.read('sprites.json'))
        smoke = package.read(sprites['smoke']['file'])
        blast = package.read(sprites['blast']['file'])
    if not (len(smoke_before_fringe) == len(smoke) == SMOKE_CARDS * PAIR_BYTES
            and len(blast) == BLAST_CARDS * PAIR_BYTES):
        raise ValueError('unexpected live sprite tile count')
    smoke_candidates = iter(candidate_pages(smoke_before_fringe, exact, halves))
    info = {
        'format': 'tankracer.sprite-pages.v2',
        'reference_sha256': sources,
        'uncorrected_smoke_sha256': digest(smoke_before_fringe),
        'live_sha256': {'smoke': digest(smoke), 'blast': digest(blast)},
        'smoke_pages': [unique_page(left & right)
                        for left, right in zip(smoke_candidates, smoke_candidates, strict=True)],
        'blast_face_pages': [unique_page(pages) for pages in candidate_pages(blast, exact, halves)],
    }
    text = json.dumps(info, indent=2)
    for key in ('smoke_pages', 'blast_face_pages'):
        page_rows = [info[key][i:i + 16] for i in range(0, len(info[key]), 16)]
        lines = ',\n'.join('    ' + ', '.join(map(str, row)) for row in page_rows)
        text = re.sub(rf'("{key}": \[)\n.*?\n  \]', lambda m: m[1] + '\n' + lines + '\n  ]', text, flags=re.S)
    args.output.write_text(text + '\n', encoding='utf-8')


if __name__ == '__main__':
    main()
