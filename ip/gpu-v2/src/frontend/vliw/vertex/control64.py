"""Physical encoding of the compact, writable geometry store.

The assembler and cycle model use the original logical fields. Pack once
when building the program. Only the currently active consumer reads a field.
"""

WORK_READ = 1 << 53
WORK_WRITE = 1 << 54
STORE = 1 << 59
INDEXED_READ = 1 << 62


def _triangle(pc):
    return 128 <= pc < 192


def immediate(value, *, triangle=False):
    """Signed 11-bit RF literal. Leaves both MAC ports available."""
    if not -1024 <= value <= 1023:
        raise ValueError('GP literal must fit signed 11 bits')
    row = 63 if triangle else 43
    return ((value & 15) << row | (value >> 4 & 15) << 55 |
            (value >> 8 & 3) << 15 | (value >> 10 & 1) << 51)


def indexed_read(pc):
    if not 0 <= pc < 512 or _triangle(pc):
        raise ValueError(f'PC {pc}: indexed reads require a vertex instruction')
    return INDEXED_READ


def unpack(pc, n):
    """Expand for tooling only. Hardware uses direct stage-specific wires."""
    if _triangle(pc):
        return ((n & ((1 << 43) - 1)) | (n & (3 << 50)) |
                (n & (0x3ff << 53)) | ((n >> 43 & 127) << 63) | (n >> 63 << 70))
    o = (n & ((1 << 55) - 1)) | (n & (3 << 61)) | (n >> 63 << 70) | ((n >> 60 & 1) << 71)
    o |= n & (31 << 55)
    return o


def pack(pc, o):
    if not 0 <= pc < 512 or not 0 <= o < (1 << 72):
        raise ValueError('geometry address or instruction out of range')
    if _triangle(pc):
        n = ((o & ((1 << 43) - 1)) | (o & (3 << 50)) | (o & (0x3ff << 53)) |
             ((o >> 63 & 127) << 43) | ((o >> 70 & 1) << 63))

    else:
        # The high control bit also selects corner construction on UNPACK
        # and a light publication on STORE. Never request them accidentally.
        if o >> 71 and (o & STORE or (o >> 40 & 7) == 5):
            if o & ((3 << 12) | (1 << 50)) or (o & STORE and (o >> 40 & 7) == 5):
                raise ValueError(f'PC {pc}: control bit 71 has multiple consumers')
        # Validate the final physical PC too, after any relocation.
        if o & INDEXED_READ:
            left, right = (o & 3) == 3, ((o >> 2) & 3) == 3
            if not (left or right):
                raise ValueError(f'PC {pc}: indexed read requires a CFG source')
            elif right and o & WORK_READ:
                raise ValueError(f'PC {pc}: indexed R and work RAM read share the right operand')
        n = ((o & ((1 << 55) - 1)) | (o & (3 << 61)) |
             ((o >> 70 & 1) << 63) | ((o >> 71) << 60))
        n |= o & (31 << 55)
    if unpack(pc, n) != o:
        raise ValueError(f'PC {pc}: overlapping fields or unencodable control bits {o ^ unpack(pc,n):018x}')
    return n


def constants(words):
    rows = []
    for b in range(2):
        chunks = [sum((words[i+j] >> (32*b) & 0xffffffff) << (32*j)
                      for j in range(8)) for i in range(0,512,8)]
        rows.append(f"localparam [16383:0] BANK{b} = {{" +
                    "\n " + ",\n ".join(f"256'h{v:064x}" for v in reversed(chunks)) + "};")
    return "\n".join(rows)


def update(source, words):
    """Regenerate both bank images from a single logical program."""
    start = source.index('localparam [16383:0] BANK0')
    end = source.index('wire write_control=', start)
    return source[:start] + constants(words) + '\n' + source[end:]


if __name__ == '__main__':
    import argparse
    from pathlib import Path
    from t32_program import read_image

    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--check', action='store_true')
    args = parser.parse_args()
    path = Path(__file__).with_name('control_store64.v')
    original = path.read_text()
    logical = read_image(path.with_name('control_rom.v').read_text())
    words = [pack(pc, logical[pc][0]) for pc in range(512)]
    packed = update(original, words)
    if args.check:
        if packed != original:
            raise SystemExit('Run control64.py to refresh the writable banks')
    else:
        path.write_text(packed)
    print('512 compact words round-trip through 2 x 32-bit banks')
