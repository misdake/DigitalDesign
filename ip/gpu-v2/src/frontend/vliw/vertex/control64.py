"""Physical encoding of the compact, writable geometry store.

The assembler and cycle model use the original logical fields. Pack once
when building the program. Only the currently active consumer reads a field.
"""

WORK_READ = 1 << 53
WORK_WRITE = 1 << 54
INDEXED_READ = 1 << 62


def _triangle(pc):
    return 128 <= pc < 192


def _matrix(pc):
    return 192 <= pc < 256 or 448 <= pc < 512


def indexed_read(pc):
    if not 0 <= pc < 512 or _triangle(pc) or _matrix(pc):
        raise ValueError(f'PC {pc}: indexed reads require a vertex instruction')
    return INDEXED_READ


def unpack(pc, n):
    """Expand for tooling only. Hardware uses direct stage-specific wires."""
    if _triangle(pc):
        return ((n & ((1 << 43) - 1)) | (n & (1 << 50)) |
                (n & (0x3ff << 53)) | ((n >> 43 & 127) << 63) | (n >> 63 << 70))
    o = (n & ((1 << 55) - 1)) | (n & (3 << 61)) | (n >> 63 << 70) | ((n >> 60 & 1) << 71)
    if _matrix(pc):
        o = (o & ~(1 << 34)) | ((n >> 34 & 1) << 68) | ((n >> 55 & 31) << 63)
        if n & (3 << 53):
            o |= n & (15 << 55)
    else:
        o |= n & (15 << 55)
    return o


def pack(pc, o):
    if not 0 <= pc < 512 or not 0 <= o < (1 << 72):
        raise ValueError('geometry address or instruction out of range')
    if _triangle(pc):
        n = ((o & ((1 << 43) - 1)) | (o & (1 << 50)) | (o & (0x3ff << 53)) |
             ((o >> 63 & 127) << 43) | ((o >> 70 & 1) << 63))

    else:
        # Validate the final physical PC too, after any relocation.
        if o & INDEXED_READ:
            left, right = (o & 3) == 3, ((o >> 2) & 3) == 3
            if _matrix(pc):
                if left or right:
                    raise ValueError(f'PC {pc}: matrix store conflicts with CFG read')
            elif not (left or right):
                raise ValueError(f'PC {pc}: indexed read requires a CFG source')
            elif right and o & WORK_READ:
                raise ValueError(f'PC {pc}: indexed R and work RAM read share the right operand')
        n = ((o & ((1 << 55) - 1)) | (o & (3 << 61)) |
             ((o >> 70 & 1) << 63) | ((o >> 71) << 60))
        if _matrix(pc):
            n = (n & ~(1 << 34)) | ((o >> 68 & 1) << 34) | ((o >> 63 & 31) << 55)
        else:
            n |= o & (15 << 55)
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

