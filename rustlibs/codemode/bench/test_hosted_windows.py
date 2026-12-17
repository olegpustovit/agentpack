import struct
import tempfile
import unittest
from pathlib import Path

import notices
import release


class WindowsQualificationTests(unittest.TestCase):
    def test_notice_target_is_an_x64_pe32_plus_dll(self):
        with tempfile.TemporaryDirectory() as root:
            path = Path(root) / "fixture.dll"
            for machine, flags, magic, expected in (
                (0x8664, 0x2002, 0x20B, True),
                (0x8664, 0x0002, 0x20B, False),
                (0xAA64, 0x2002, 0x20B, False),
                (0x8664, 0x2002, 0x10B, False),
            ):
                with self.subTest(machine=machine, flags=flags, magic=magic):
                    dos = bytearray(64)
                    dos[:2] = b"MZ"
                    struct.pack_into("<I", dos, 60, 64)
                    header = struct.pack("<4sH14xHHH", b"PE\0\0", machine, 240, flags, magic)
                    path.write_bytes(dos + header + bytes(238))
                    self.assertEqual(notices.windows_x64_dll(path), expected)
            path.write_bytes(b"MZ")
            self.assertFalse(notices.windows_x64_dll(path))

    def test_windows_provenance_rejects_compilers_and_unpinned_go(self):
        build = {
            "runtime_build_packages": ["ap_codemode_runtime v0.1.0", "wasmtime v48.0.11", "wasmtime-wasi v48.0.11"],
            "target": "windows/amd64",
            "cargo": f"cargo {release.TOOLCHAIN}",
            "msvc_toolset": "14.50.0",
            "windows_sdk": "10.0.26100.0",
            "go": "go version go1.27.3 windows/amd64",
        }
        release.check_native_build(build)
        with self.assertRaisesRegex(ValueError, "build dependencies"):
            release.check_native_build(build | {"runtime_build_packages": build["runtime_build_packages"] + ["wat v1.0.0"]})
        with self.assertRaisesRegex(ValueError, "build provenance"):
            release.check_native_build(build | {"windows_sdk": ""})
        with self.assertRaisesRegex(ValueError, "pinned native Go"):
            release.check_native_build(build | {"go": "go version go0.0.0 windows/amd64"})
