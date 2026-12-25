"""Assemble resident View/World preparation without changing the Vertex calendar."""
import argparse
from pathlib import Path

from control64 import immediate
from t32_program import read_image, render_image

FIELDS = {
    'l': (0, 2), 'r': (2, 2), 'u': (4, 5), 'swap': (11, 1),
    'up': (12, 2), 'dst': (17, 4), 'mac': (21, 4), 'wr': (29, 2),
    'mul': (31, 1), 'acc': (32, 2), 'flow': (40, 3),
    'absolute': (61, 1), 'store': (59, 1), 'bank': (34, 1),
    'base': (25, 4), 'pack': (35, 3), 'offset': (55, 4), 'publish': (71, 1),
}


def address(tick):
    return 192 + tick if tick < 64 else 448 + tick - 64


def assemble(*, reuse=False):
    events = {}

    def event(tick, **fields):
        slot = events.setdefault(tick, {})
        for name, value in fields.items():
            assert name not in slot or slot[name] == value, (tick, name)
            slot[name] = value

    def read(tick, offset, view):
        event(tick, l=1, r=1, u=offset)
        if view:
            event(tick, absolute=1, target=23)

    destinations = []

    def store(tick, index, publish=False):
        # RF7 holds a row pointer. Two successive banks may use one address.
        if index != 25:
            event(tick - 1, pack=5, base=7, offset=index // 2)
        event(tick, store=1, bank=index & 1, publish=int(publish))
        destinations.append(index)

    # Literal and uniform read use independent fields.
    event(0, l=1, u=12, wr=3, dst=7)
    event(1, up=3)
    event(2, wr=1, dst=0)
    if reuse:
        event(4, l=1, u=12)
        event(5, mul=1)
        event(6, acc=1)
        store(7, 21)
    start = 1
    for normal in (False, True):
        for row in range(3):
            first = 12 + 3 * row if normal else 4 * row
            components = 3 if normal else 4
            read(start, first, True)
            for k in range(components):
                tick = start + k + 1
                offset = first + k
                event(tick, up=3, swap=offset & 1)
                event(tick + 1, wr=1, dst=k + 1)
                if k + 1 < components and (offset + 1) // 2 != offset // 2:
                    read(tick, offset + 1, True)
            issue = start + components + 1
            for column in range(3 if normal else 4):
                terms = [(k + 1, 16 + 3 * k + column if normal else 4 * k + column)
                         for k in range(3)]
                if not normal and column == 3:
                    terms.append((4, 12))
                for k, (reg, offset) in enumerate(terms):
                    read(issue - 1, offset, False)
                    event(issue, mul=1, mac=reg, swap=int(offset % 2 == 0))
                    event(issue + 1, acc=1 if k == 0 else 2)
                    issue += 1
                index = 12 + 3 * row + column if normal else 4 * row + column
                store(issue + 1, index)
            # Read the next View row while the previous row's final product
            # consumes the independent, already-held input Q.
            start = issue - 1

    end = max(events) + 1
    # Hide both intensity loads in the final normal dot's drain. Synchronous Q
    # is consumed before the next read replaces it; RF5/6 are free throughout.
    read(end - 3, 28, True)
    event(end - 2, up=3, swap=0)
    event(end - 1, up=3, swap=1, wr=1, dst=5)
    event(end, wr=1, dst=6)
    if not reuse:
        read(end, 12, False)
        event(end + 1, mul=1, mac=0, swap=1)
        event(end + 2, acc=1)
        store(end + 3, 21)
    # Biased clear rounds each product before the two light publications.
    read(end + 1, 13, False)
    event(end + 2, mul=1, mac=5, swap=0)
    read(end + 2, 14, False)
    event(end + 3, mul=1, mac=6, swap=1, acc=3)
    event(end + 4, acc=3)
    store(end + 4, 24, publish=True)
    store(end + 5, 25, publish=True)
    event(end + 5, flow=6, target=22)
    event(63, flow=1, target=448 + int(reuse))
    assert max(events) + 1 == 97
    assert sorted(destinations) == list(range(22)) + [24, 25]

    code = []
    for tick in range(97):
        word = immediate(22 * 16) if tick == 0 else 0
        for name, value in events.get(tick, {}).items():
            if name == 'target':
                word |= (value & 127) << 43 | (value >> 7) << 51
            else:
                shift, width = FIELDS[name]
                assert 0 <= value < 1 << width, (name, value)
                word |= value << shift
        code.append(word)
    return code


def render(source):
    image = read_image(source)
    for tick in range(128):
        at = address(tick)
        image[at] = (0, image[at][1])
    for tick, word in enumerate(assemble()):
        at = address(tick)
        image[at] = (word, image[at][1])
    return render_image(source, image)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(__doc__)
    parser.add_argument('--check', action='store_true')
    args = parser.parse_args()
    path = Path(__file__).with_name('control_rom.v')
    source = path.read_text()
    result = render(source)
    if args.check:
        assert result == source, 'Regenerate both ROM views with world_program.py'
    else:
        path.write_text(result)
    print('World ROM: 97 enabled edges, 22 matrix + 2 light-response writes; legacy V/T unchanged')
