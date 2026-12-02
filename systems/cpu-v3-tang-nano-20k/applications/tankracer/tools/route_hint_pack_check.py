"""Check route candidate order, hairpin eligibility, and the atlas fallback."""

import unittest

import route_hint_pack as pack


def empty_cells():
    return [[(pack.EMPTY, ())] * 1024 for _ in range(64)]


def tile_code(table, root, tile):
    offset = table[root] & ~pack.HAS_SHORT
    if offset & 32768:
        return offset & 255
    packed = table[offset + 8 + (tile >> 2)]
    selector = (packed >> ((tile & 3) * 4)) & 15
    return (table[offset + (selector >> 1)] >> ((selector & 1) * 8)) & 255


class RouteHintPackCheck(unittest.TestCase):
    def test_candidates_keep_original_order_and_conditional_hairpin(self):
        first = pack.Waypoint(19, 10, 0, 1, 0, 0, 0, False, 0)
        hairpin = pack.Waypoint(3, 0, 10, 0, 1, 1, 0, True, 1)
        far = pack.Waypoint(8, 500, 500, 1, 0, 0, 0, False, 0)
        result = pack.winner((0, 0, 9, 9), (first, hairpin, far, first))
        self.assertEqual(result, (pack.UNKNOWN, (19, 3)))

    def test_exact_distance_tie_keeps_first_waypoint(self):
        first = pack.Waypoint(19, 10, 0, 1, 0, 0, 0, False, 0)
        second = first._replace(object=3)
        self.assertEqual(pack.winner((0, 0, 0, 0), (first, second)), (19, ()))

    def test_lists_share_one_word_and_preserve_other_tiles(self):
        cells = empty_cells()
        cells[0][0] = (pack.UNKNOWN, (19, 3))
        cells[0][1] = (4, ())
        cells[0][2] = (pack.UNKNOWN, (11,))
        cells[1][0] = cells[0][0]
        cells[1][1] = (pack.UNKNOWN, (2, 3, 4))
        table = pack.words(pack.atlas(cells, True))
        self.assertEqual(table[0] & pack.HAS_SHORT, pack.HAS_SHORT)
        first = tile_code(table, 0, 0)
        self.assertEqual(first, tile_code(table, 1, 0))
        self.assertEqual(table[64 + first - pack.SHORT_FIRST], 32768 | 19 | (3 << 7))
        single = tile_code(table, 0, 2)
        self.assertEqual(table[64 + single - pack.SHORT_FIRST], 32768 | 11 | (127 << 7))
        self.assertEqual(tile_code(table, 0, 1), 4)
        self.assertEqual(tile_code(table, 1, 1), pack.UNKNOWN)
        self.assertEqual(tile_code(table, 2, 0), pack.EMPTY)

    def test_full_palette_and_legacy_ids_retain_original_encoding(self):
        cells = empty_cells()
        cells[0][:15] = [(i, ()) for i in range(15)]
        cells[0][15:] = [(pack.UNKNOWN, (19, 3))] * (1024 - 15)
        table = pack.words(pack.atlas(cells, True))
        self.assertFalse(table[0] & pack.HAS_SHORT)
        self.assertEqual(tile_code(table, 0, 15), pack.UNKNOWN)
        cells[1][0] = (138, ())
        table = pack.words(pack.atlas(cells, False))
        self.assertFalse(table[0] & pack.HAS_SHORT)
        self.assertEqual(tile_code(table, 1, 0), 138)


if __name__ == "__main__":
    unittest.main()
