"""Offline checks for the installed orbit app's DDGD v3 stream."""
import struct
import unittest

from qualify_box_rabbit import Failure, Orbit


def packet(frame, status=0x0b):
    body = struct.pack("<BBHH", 3, status, frame, 13200)
    check = 0
    for byte in body:
        check ^= byte
    return b"DDGD" + body + bytes([check])


class TestOrbit(unittest.TestCase):
    def test_first_full_verdict(self):
        stream = Orbit()
        data = b"partial" + b"".join(packet(i, 1 if i <= 24 else 11) for i in range(1, 1825))
        for i in range(0, len(data), 7):
            stream.feed(data[i:i + 7])
        self.assertFalse(stream.complete())
        stream.feed(packet(1825))
        self.assertTrue(stream.complete())

    def test_late_start_and_failure_at_wrap(self):
        stream = Orbit()
        stream.feed(b"".join(packet(i) for i in range(36, 1836)))
        self.assertFalse(stream.complete())
        with self.assertRaisesRegex(Failure, "color"):
            stream.feed(packet(1836, 0x1d))

    def test_rejections(self):
        for data, code in [
            (packet(32, 3), 5),  # Old orbit app with a latched startup marker.
            (packet(32) + packet(34), 5),
            (packet(32) + packet(32), 5),
            (packet(32) + b"x" + packet(33), 5),
            (packet(32)[:-1] + b"\xff", 5),
            (packet(0, 0x8a), 6),
            (packet(0, 0x8c), 6),
            (packet(32, 0x0d), 7),
            (packet(32, 0x4d), 7),
        ]:
            with self.subTest(data=data):
                with self.assertRaises(Failure) as err:
                    Orbit().feed(data)
                self.assertEqual(err.exception.code, code)

    def test_first_bad_render(self):
        stream = Orbit()
        stream.feed(packet(42))
        with self.assertRaisesRegex(Failure, r"color\+depth degree=3 render=3"):
            stream.feed(packet(43, 0x3d))


if __name__ == "__main__":
    unittest.main()
