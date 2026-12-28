import hashlib
import json
from pathlib import Path
import runpy
import tempfile
import unittest


NATIVE = runpy.run_path(str(Path(__file__).with_name('release-native.py')))


class NativeReleaseTests(unittest.TestCase):
    def test_selects_only_agentpack_release_tags(self):
        select = NATIVE['release_selection']
        self.assertEqual(select('lib/db/v0.2.0'), ('db', '0.2.0'))
        self.assertEqual(select('lib/harness/codex/v1.0.0-rc.2'), ('harness_codex', '1.0.0-rc.2'))
        self.assertEqual(select('lib/pm/v0.2.0'), ('pm', '0.2.0'))
        for tag in ('', 'v1.0.0', 'lib/codemode/v0.1.0', 'lib/secrets/v0.1.0',
                    'lib/harness/other/v1.0.0', 'lib/harness_agy/v1.0.0', 'lib/db/v../../pm'):
            with self.subTest(tag=tag), self.assertRaises(ValueError):
                select(tag)

    def test_library_pin_covers_every_supported_target(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            hashes = {}
            for target in NATIVE['TARGETS']:
                body = target.encode()
                NATIVE['asset'](root, target, 'pm').write_bytes(body)
                hashes[target] = hashlib.sha256(body).hexdigest()
            NATIVE['pin'](root, 'pm', '0.2.0')
            manifest = json.loads((root / 'release-manifest.json').read_text(encoding='utf-8'))
            self.assertEqual(manifest, {'abi_major': 1, 'libraries': [
                {'name': 'pm', 'version': '0.2.0', 'sha256': hashes},
            ]})

    def test_release_tags_cover_each_package_library_once(self):
        tags = Path(__file__).with_name('release-library-tags.txt').read_text().splitlines()
        names = [NATIVE['release_selection'](tag)[0] for tag in tags]
        self.assertCountEqual(names, NATIVE['LIBRARIES'])


if __name__ == '__main__':
    unittest.main()
