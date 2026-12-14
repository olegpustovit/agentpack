import hashlib
import json
from pathlib import Path
import runpy
import tempfile
import unittest


NATIVE = runpy.run_path(str(Path(__file__).with_name('release-native.py')))


class NativeReleaseTests(unittest.TestCase):
    def test_selects_only_supported_release_tags(self):
        select = NATIVE['release_selection']
        self.assertEqual(select(''), ('pm', NATIVE['PM_VERSION']))
        self.assertEqual(select('lib/db/v0.2.0'), ('db', '0.2.0'))
        self.assertEqual(select('lib/harness/codex/v1.0.0-rc.2'), ('harness_codex', '1.0.0-rc.2'))
        for tag in ('v1.0.0', 'lib/harness/other/v1.0.0', 'lib/harness_agy/v1.0.0', 'lib/db/v../../pm', 'lib/pm/v999.0.0'):
            with self.subTest(tag=tag), self.assertRaises(ValueError):
                select(tag)

    def test_independent_libraries_cannot_replace_the_product_pm_pin(self):
        for name in ('db', 'harness_agy'):
            with self.subTest(name=name), tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                hashes = {}
                for target, extension in NATIVE['TARGETS'].items():
                    body = target.encode()
                    (root / f"libap_{name}-{target.replace('/', '_')}{extension}").write_bytes(body)
                    hashes[target] = hashlib.sha256(body).hexdigest()
                NATIVE['pin'](root, name, '0.2.0')
                manifest = json.loads((root / 'release-manifest.json').read_text(encoding='utf-8'))
                self.assertEqual(manifest, {'abi_major': 1, 'libraries': [
                    {'name': name, 'version': '0.2.0', 'sha256': hashes},
                ]})
                with self.assertRaisesRegex(ValueError, 'incompatible ABI, name, or version'):
                    NATIVE['stage'](root, root / 'product')
                self.assertFalse((root / 'product').exists())
