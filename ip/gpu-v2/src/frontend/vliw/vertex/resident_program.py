"""Resident 512-word image. Only the application entries require opt-in.

Each row issues independent scratch reads, consumes the previous Q (swap
exchanges Q ports), advances the MAC and publishes a previous pack result.
The final iteration still reads ahead: initialize one extra input record.
"""
from pathlib import Path
import struct

import bounds_program
import control64
import world_program
from t32_program import read_image

UNLIT, RAW_VERTEX, PARTICLES = 304, 336, 352
# Physical PC, scratch L/R (vertex stream, indexed row or uniform word), swap,
# unpack, RF write (unpacked/acc), MAC RF, accumulator, pack RF,
# emit (position or attribute), flow, target. None holds the unit.
V, XYZ, RAW = 2, 1, 3
INDEXED = 'indexed'
CLEAR, ADD = 1, 2
POS, ATTR = 1, 2
JUMP, LAST, LOOP, STOP, EPOCH = 1, 2, 3, 4, 7


def vertex(pc, left=None, right=None, swap=0, unpack=0, write=None, mac=None,
           acc=0, pack=None, emit=0, flow=0, target=0, *,
           address=None, high=False, offset=0, store=None, literal=None,
           compare=None):
    if literal is not None and (write is None or not write.startswith('I') or
                                address is not None or unpack or flow not in (0, STOP) or target):
        raise ValueError('literal needs an I destination and owns offset, CFG and target')
    if literal is not None or compare is not None:
        if not 0 <= pc < 512 or 128 <= pc < 192:
            raise ValueError("vertex literal and branch require a vertex PC")
    fields = dict(swap=swap, up=unpack, acc=acc, emit=emit, flow=flow,
                  targetlo=target & 127, targethi=target >> 7)
    word = 0
    if compare is not None:
        # Reuse the cull comparator, without modifying its safety latch.
        if flow or unpack or store is not None or literal is not None or compare not in range(3):
            raise ValueError("conditional jump needs the CFG selector and high control bit")
        fields.update(flow=5, cfg=compare, corner=1)
    for port, src in [('l', left), ('r', right)]:
        if src == V:
            fields[port] = 2
        elif src == INDEXED:
            fields[port] = 3
            word |= control64.indexed_read(pc)
        elif src is not None:
            fields[port] = 1
            fields['u'] = int(src[1:])
            assert fields['u'] % 2 == (port == 'r')
    if write:
        src = {'U': 1, 'A': 2, 'I': 3}[write[0]]
        if src == 3:
            if literal is None:
                raise ValueError('missing immediate')
            word |= control64.immediate(literal)
        fields.update(write=src, dst=int(write[1:]))
    if mac is not None:
        fields.update(mul=1, mac=mac)
    if address is not None or store is not None:
        control64.indexed_read(pc)  # V-only encoding
    if address is not None:
        if pack is not None or not 0 <= address < 16 or not 0 <= offset < 16:
            raise ValueError("ADDR needs RF port B and an unsigned four-bit offset")
        fields.update(pack=7 if high else 5, rfpack=address)
        word |= offset << 55
    elif high or offset:
        raise ValueError("missing ADDR source")
    if store is not None:
        if store not in ("L", "R") or (store == "L" and left == INDEXED) or (store == "R" and right == INDEXED):
            raise ValueError("invalid bank or same-row store/read collision")
        word |= control64.STORE | (int(store == "R") << 34)
    if pack is not None:
        fields.update(pack=1, rfpack=pack)
    if flow == EPOCH:
        # No clipping predicate. Advance the epoch even for a tiny first quad.
        fields.update(minimum=1, cfg=3)
    for name, value in fields.items():
        low, width = bounds_program.FIELDS[name]
        assert 0 <= value < (1 << width), (pc, name, value)
        word |= value << low
    return pc, word


def vertices():
    # U<n> writes unpacked data to RF n. A<n> writes ACC[47:16].
    # PC   L      R    swap  unpack  write  mac   acc  pack  emit   flow   target
    return [
        # V96. RF0=one, RF1..3=XYZ, RF7=attribute, RF8=dot, RF9=zero.
        vertex(362,     V,  None,  0,    0,  None, None,     0, None,    0,     0,   0),
        vertex(363,  None,  None,  0,  XYZ,  None, None,     0, None,    0,     0,   0),
        vertex(364,  None,  None,  0,    0,  'U1', None,     0, None,    0,     0,   0),
        vertex(365,  'u0',  None,  0,    0,  'U2', None,     0, None,    0,     0,   0),
        vertex(366,  None,  'u1',  1,    0,  'U3',    1,     0, None,    0,     0,   0),
        vertex(367,  'u2',     V,  0,    0,  None,    2, CLEAR, None,    0,     0,   0),
        vertex(368,     V,  'u3',  1,    0,  None,    3,   ADD, None,    0,     0,   0),
        vertex(369,  'u4',  None,  0,  RAW,  None,    0,   ADD, None,    0,     0,   0),
        vertex(370,  None,  'u5',  1,    0,  'U7',    1,   ADD, None,    0,     0,   0),
        vertex(371,  None,  'u7',  0,    0,  'A8',    2, CLEAR, None,    0,  JUMP, 372),
        # First half of the 24-cycle pair. Skip N, alternate banks every vertex.
        vertex(372,  'u6',     V,  0,    0,  None,    0,   ADD,    8,    0,     0,   0),
        vertex(373,  'u8',  None,  1,  XYZ,  None,    3,   ADD, None,  POS,     0,   0),
        vertex(374,  None,  'u9',  1,    0,  'U1',    1,   ADD, None,    0,     0,   0),
        vertex(375, 'u10',  None,  0,    0,  'A8',    2, CLEAR, None,    0,     0,   0),
        vertex(376,  None, 'u11',  1,    0,  'U2',    3,   ADD,    8,    0,     0,   0),
        vertex(377,  'u0',  None,  0,    0,  'U3',    0,   ADD, None,  POS,     0,   0),
        vertex(378,  None,  'u1',  1,    0,  None,    1,   ADD, None,    0,     0,   0),
        vertex(379,     V,  'u3',  0,    0,  'A8',    2, CLEAR, None,    0,     0,   0),
        vertex(380,  'u2',     V,  0,    0,  None,    0,   ADD,    8,    0,     0,   0),
        vertex(381,  'u4',  None,  1,  RAW,  None,    3,   ADD,    9,  POS,     0,   0),
        vertex(382,  None,  'u5',  1,    0,  'U7',    1,   ADD,    7, ATTR,  LAST, 303),
        vertex(383,  'u6',  None,  0,    0,  'A8',    2, CLEAR, None,  POS,  LOOP,  92),
        # Second half. The last attribute drains at 303 for either parity.
        vertex( 92,     V,  'u7',  1,    0,  None,    3,   ADD,    8,    0,  JUMP, 442),
        vertex(442,  'u8',  None,  0,  XYZ,  None,    0,   ADD, None,  POS,     0,   0),
        vertex(443,  None,  'u9',  1,    0,  'U1',    1,   ADD, None,    0,  JUMP, 294),
        vertex(294, 'u10',  None,  0,    0,  'A8',    2, CLEAR, None,    0,     0,   0),
        vertex(295,  None, 'u11',  1,    0,  'U2',    3,   ADD,    8,    0,     0,   0),
        vertex(296,  'u0',  None,  0,    0,  'U3',    0,   ADD, None,  POS,     0,   0),
        vertex(297,  None,  'u1',  1,    0,  None,    1,   ADD, None,    0,     0,   0),
        vertex(298,  'u2',     V,  0,    0,  'A8',    2, CLEAR, None,    0,     0,   0),
        vertex(299,     V,  'u3',  1,    0,  None,    3,   ADD,    8,    0,     0,   0),
        vertex(300,  'u4',  None,  0,  RAW,  None,    0,   ADD,    9,  POS,     0,   0),
        vertex(301,  None,  'u5',  1,    0,  'U7',    1,   ADD,    7, ATTR,  LAST, 303),
        vertex(302,  None,  'u7',  0,    0,  'A8',    2, CLEAR, None,  POS,  LOOP, 372),
        vertex(303,  None,  None,  0,    0,  None, None,     0, None,  POS,  STOP,   0),
        # Particle startup. RF0=zero, RF1=one. Load 8k, k, w, x, h, y.
        vertex(352,  'u0',  None,  0,    0,  None, None,     0, None,    0,     0,   0),
        vertex(353,  None,  'u1',  0,  RAW,  None, None,     0, None,    0,     0,   0),
        vertex(354,     V,  None,  1,  RAW,  'U0', None,     0, None,    0,     0,   0),
        vertex(355,  None,     V,  0,  RAW,  'U1', None,     0, None,    0,     0,   0),
        vertex(356,     V,  None,  1,  RAW, 'U10', None,     0, None,    0,     0,   0),
        vertex(357,  None,     V,  1,    0,  'U9',   10,     0, None,    0,     0,   0),
        vertex(358,     V,  None,  0,    0,  None,    9, CLEAR, None,    0,     0,   0),
        vertex(359,  None,     V,  1,    0, 'A10',   10, CLEAR, None,    0,     0,   0),
        vertex(360,     V,  None,  0,    0,  'A7',    9, CLEAR, None,    0,     0,   0),
        vertex(361,  None,     V,  1,    0,  'A6',   10, CLEAR, None,    0, EPOCH,  93),
        # Rotate the first quad and start the X recurrence.
        vertex( 93,  None,  None,  0,    0,  'A9',   10, CLEAR, None,    0,     0,   0),
        vertex( 94,  None,  None,  1,    0, 'A10',    6, CLEAR, None,    0,     0,   0),
        vertex( 95,  None,  'u3',  0,    0,  'A8',    6, CLEAR, None,    0,     0,   0),
        vertex( 96,     V,  'u5',  0,    0, 'A11',    7, CLEAR, None,    0,     0,   0),
        vertex( 97,  'u6',     V,  0,  RAW,  'A3',   10, CLEAR, None,    0,     0,   0),
        vertex( 98,  None,  'u9',  1,  RAW,  'U7',    3,   ADD, None,    0,     0,   0),
        vertex( 99,  None, 'u11',  0,    0,  'U2',   10,   ADD, None,    0,     0,   0),
        vertex(100,  None, 'u13',  0,    0,  'A4',    3,   ADD, None,    0,     0,   0),
        vertex(101,  None,  'u3',  0,    0,  'A5',   10,   ADD, None,    0,     0,   0),
        vertex(102,     V, 'u15',  0,    0,  'A6',    9,   ADD, None,    0,     0,   0),
        # 24-cycle loop. Complete Y and form UV corners while exporting XY, Z, zero, UV.
        vertex(103,  'u4',     V,  0,  RAW,  'A3',   11, CLEAR, None,    0,     0,   0),
        vertex(104,  None,  'u9',  1,  RAW, 'U10',    8,   ADD, None,    0,     0,   0),
        vertex(105,  None, 'u17',  0,    0,  'U9',    8,   ADD, None,    0,     0,   0),
        vertex(106,  None, 'u13',  0,    0,  'A4',   11,   ADD,    4,    0,     0,   0),
        vertex(107,  None,  'u1',  0,    0, 'A11',    8,   ADD,    4,  POS,     0,   0),
        vertex(108,  None, 'u19',  0,    0,  'A8',    7,   ADD,    2,  POS,     0,   0),
        vertex(109,  None, 'u21',  0,    0,  'A4',    1, CLEAR,    0,  POS,     0,   0),
        vertex(110,  None, 'u25',  0,    0,  None,    1,   ADD,    7, ATTR,     0,   0),
        vertex(111,     V,  None,  0,    0,  'A7',    1,   ADD,    5,  POS,     0,   0),
        # Scale the following record then rotate its two axes.
        vertex(112,  None,     V,  1,    0, 'A11',   10,   ADD,   11,  POS,     0,   0),
        vertex(113,     V,  None,  0,    0,  'A5',    9, CLEAR,    2,  POS,     0,   0),
        vertex(114,  None,     V,  1,    0, 'A10',   10, CLEAR,    0,  POS,     0,   0),
        vertex(115,     V,  None,  0,    0,  'A7',    9, CLEAR,    7, ATTR,     0,   0),
        vertex(116,  None,     V,  1,    0,  'A6',   10, CLEAR,    6,  POS,     0,   0),
        vertex(117,  None,  None,  0,    0,  'A9',   10, CLEAR,    8,  POS,     0,   0),
        vertex(118,  None,  None,  1,    0, 'A10',    6, CLEAR,    2,  POS,     0,   0),
        vertex(119,  None,  'u3',  0,    0,  'A8',    6, CLEAR,    0,  POS,     0,   0),
        # Start the next X recurrence. LAST drains the previous D attribute.
        vertex(120,     V,  'u5',  0,    0, 'A11',    7, CLEAR,   11, ATTR,     0,   0),
        vertex(121,  'u6',     V,  0,  RAW,  'A3',   10, CLEAR,    3,  POS,     0,   0),
        vertex(122,  None,  'u9',  1,  RAW,  'U7',    3,   ADD,    4,  POS,     0,   0),
        vertex(123,  None, 'u11',  0,    0,  'U2',   10,   ADD,    2,  POS,     0,   0),
        vertex(124,  None, 'u13',  0,    0,  'A4',    3,   ADD,    0,  POS,     0,   0),
        vertex(125,  None,  'u3',  0,    0,  'A5',   10,   ADD,    5, ATTR,  LAST, 127),
        vertex(126,     V, 'u15',  0,    0,  'A6',    9,   ADD, None,  POS,  LOOP, 103),
        vertex(127,  None,  None,  0,    0,  None, None,     0, None,  POS,  STOP,   0),
    ]


def raw_vertices():
    """Four words per vertex: Q16 XYZ, RGB or UV. RF0=one, RF9=zero.
    Three dot products consume every MAC slot. Read the next XYZ while
    retiring this vertex, but read its attribute only after LAST falls through.
    """
    return [
        # First XYZ and homogeneous one. EPOCH has no clipping predicate.
        vertex(336, right='u21'),
        vertex(337, V, swap=1, unpack=RAW),
        vertex(338, None, V, unpack=RAW, write='U0'),
        vertex(339, V, swap=1, unpack=RAW, write='U1'),
        vertex(340, None, 'u21', unpack=RAW, write='U2'),
        vertex(341, 'u0', swap=1, unpack=2, write='U3', flow=EPOCH, target=342),
        # Start the first X dot product without draining a previous vertex.
        vertex(342, None, 'u1', swap=1, write='U9', mac=1),
        vertex(343, 'u2', V, mac=2, acc=CLEAR),
        vertex(344, None, 'u3', swap=1, unpack=RAW, mac=3, acc=ADD),
        vertex(345, 'u4', mac=0, acc=ADD),
        vertex(346, None, 'u5', swap=1, mac=1, acc=ADD),
        vertex(347, 'u6', write='A8', mac=2, acc=CLEAR, flow=JUMP, target=64),
        # Retire X/Y. The last XYZ lookahead occupies two initialized rows.
        vertex(64, V, 'u7', swap=1, write='U7', mac=3, acc=ADD, pack=8),
        vertex(65, 'u8', V, unpack=RAW, mac=0, acc=ADD, emit=POS),
        vertex(66, None, 'u9', swap=1, unpack=RAW, write='U1', mac=1, acc=ADD),
        vertex(67, 'u10', write='A8', mac=2, acc=CLEAR),
        vertex(68, V, 'u11', swap=1, write='U2', mac=3, acc=ADD, pack=8),
        vertex(69, 'u0', unpack=RAW, mac=0, acc=ADD, emit=POS),
        # Retire Z, zero normal and attribute while starting the next X.
        vertex(70, None, 'u1', swap=1, write='U3', mac=1, acc=ADD),
        vertex(71, 'u2', V, write='A8', mac=2, acc=CLEAR),
        vertex(72, None, 'u3', swap=1, unpack=RAW, mac=3, acc=ADD, pack=8),
        vertex(73, 'u4', mac=0, acc=ADD, pack=9, emit=POS),
        vertex(74, None, 'u5', swap=1, mac=1, acc=ADD, pack=7, emit=ATTR, flow=LAST, target=127),
        vertex(75, 'u6', write='A8', mac=2, acc=CLEAR, emit=POS, flow=LOOP, target=64),
    ]


def image(*, shared=False, tail=False):
    base = read_image(Path(__file__).with_name('control_rom.v').read_text())
    words = [base[i][0] for i in range(512)]
    used = set(range(92)) | set(range(128, 192)) | set(range(320, 330)) | set(range(384, 441))

    def place(pc, word):
        assert pc not in used, pc
        used.add(pc)
        words[pc] = word

    for pc in set(range(512)) - used:
        words[pc] = 0
    for tick, word in enumerate(world_program.assemble(reuse=True)):
        place(192 + tick if tick < 64 else 449 + tick - 64, word)
    place(448, branch(0, 22, 6))  # Reuse: resume with U22.
    unlit = [*range(UNLIT, 320), *range(330, PARTICLES)]
    for layout, resume in [(range(256, 294), 7), (unlit, 362)]:
        for pc, word in zip(layout, bounds_program.program(layout=layout, resume=resume), strict=True):
            place(pc, word)
    for pc, word in vertices():
        place(pc, word)
    assert len(used) == 477
    words = compact(words, used, shared, tail)
    return struct.pack('<512Q', *(control64.pack(pc, word) for pc, word in enumerate(words)))


def branch(word, target, flow=JUMP):
    assert 0 <= target < 512
    word &= ~((1023 << 40) | (3 << 51))
    return word | flow << 40 | (target & 127) << 43 | (target >> 7) << 51


def compact(words, used, shared, tail):
    """Fold identical drains and move the live fragments below the page boundary."""
    def setup(**fields):
        return sum(val << bounds_program.FIELDS[key][0] for key, val in fields.items())

    assert words[61:74] == words[74:87]
    words[47] = branch(words[47], 61, LAST)
    used.difference_update(range(74, 87))
    # Lit, unlit and particles drain the final packed attribute identically.
    assert words[91] == words[127] == words[303]
    words[90] = branch(words[90], 127)
    used.difference_update([91, 303])
    for pc in (382, 301):
        words[pc] = branch(words[pc], 127, LAST)

    # Load the two configuration pairs on alternating cycles. The low
    # ten bits of homogeneous one supply the billboard zero normal.
    words[1:6] = [
        setup(l=3, r=3, swap=1, up=3),
        setup(cfg_we=1, write=1),
        setup(l=3, r=3, cfgoff=2, cfg=1, cfg_we=1, swap=1),
        setup(cfg=2, cfg_we=1),
        branch(setup(cfg=3, cfg_we=1, swap=1), 7),
    ]
    words[320:327] = [
        words[0], setup(swap=1, up=3),
        setup(write=1, l=3, r=3, up=2, swap=1),
        setup(write=1, dst=12, cfg_we=1), words[3], words[4],
        branch(setup(cfg=3, cfg_we=1, swap=1, minimum=1), 384, EPOCH),
    ]
    used.difference_update([6, 327, 328, 329])
    if tail:
        # The final position and normal may be prefetched, never consumed.
        for early, late in [(26, 38), (47, 59)]:
            words[early] = branch(words[early], 0, 0)
            words[late] = branch(words[late], 73, LAST)
        used.difference_update(range(61, 73))
    if shared:
        # DRAW entry bit 4 distinguishes 304 from 256 (or default).
        words[304] = branch(words[256], 257)
        words[7] = branch(words[7], 363, 5)
        used.difference_update(range(305, 320), range(330, 352), [362])

    reloc = {87: 444, 88: 445, 89: 446, 90: 447}
    reloc.update({92: 6, 93: 61, 94: 62, 95: 303, 73: 63} if tail else
                 {92: 74, 93: 75, 94: 76, 95: 77})
    assert not set(reloc.values()) & used
    output = [0] * 512
    for pc in used:
        word = words[pc]
        dest = reloc.get(pc, pc)
        flow = (word >> 40) & 7
        # Only relocate vertex branches in the regions compacted here.
        if pc < 128 or 294 <= pc < 304 or 352 <= pc < 384 or 442 <= pc < 444:
            if flow in (JUMP, LAST, LOOP, 5, EPOCH):
                target = ((word >> 43) & 127) | ((word >> 51) & 3) << 7
                if target in reloc:
                    word = branch(word, reloc[target], flow)
            if pc in reloc and flow not in (JUMP, LOOP, STOP, EPOCH):
                successor = reloc.get(pc+1, pc+1)
                if dest+1 != successor:
                    assert not flow
                    word = branch(word, successor)
        output[dest] = word
    assert len(used) == 458 - 12 * tail - 38 * shared
    if shared and tail:
        # Odd Unlit entry skips the normal matrix and the lighting response.
        output[247] = branch(output[247], 448, 5)
        used = {reloc.get(pc, pc) for pc in used}
        for pc, word in raw_vertices():
            assert pc not in used
            used.add(pc)
            output[pc] = word
        assert len(used) == 432
    return output
