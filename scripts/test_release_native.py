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
        self.assertEqual(select('lib/codemode/v0.1.0'), ('codemode', '0.1.0'))
        self.assertEqual(select('lib/db/v0.2.0'), ('db', '0.2.0'))
        self.assertEqual(select('lib/harness/codex/v1.0.0-rc.2'), ('harness_codex', '1.0.0-rc.2'))
        self.assertEqual(select('lib/pm/v0.2.0'), ('pm', '0.2.0'))
        for tag in ('v1.0.0', 'lib/harness/other/v1.0.0', 'lib/harness_agy/v1.0.0', 'lib/db/v../../pm'):
            with self.subTest(tag=tag), self.assertRaises(ValueError):
                select(tag)

    def test_independent_libraries_cannot_replace_the_product_pm_pin(self):
        for name in ('pm', 'db', 'harness_agy', 'secrets', 'codemode'):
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

    def test_independent_pin_checks_version_digest_and_active_location(self):
        verify = NATIVE['verified_independent_library']
        target, body = 'linux/amd64', b'independent release bytes'
        sha = hashlib.sha256(body).hexdigest()
        for name in ('db', 'pm'):
            tag = f'lib/{name}/v0.1.1'
            manifest = {'abi_major': 1, 'libraries': [{'name': name, 'version': '0.1.1', 'sha256': {target: sha}}]}
            with self.subTest(name=name), tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                (root / 'release-manifest.json').write_text(json.dumps(manifest), encoding='utf-8')
                asset = root / f'libap_{name}-linux_amd64.so'
                asset.write_bytes(body)
                self.assertEqual(verify(root, target, tag), asset.resolve())
                lock = manifest if name == 'pm' else {'pins': {name: manifest}}
                (root / 'libs.lock').write_text(json.dumps(lock), encoding='utf-8')
                installed = root / 'agentpack-libs' / name / '0.1.1' / sha / f'libap_{name}.so'
                installed.parent.mkdir(parents=True)
                installed.write_bytes(body)
                self.assertEqual(verify(root, target, tag, installed=True), installed.resolve())
                with self.assertRaisesRegex(ValueError, 'expected independent pin'):
                    verify(root, target, f'lib/{name}/v0.1.0', installed=True)
                installed.write_bytes(b'wrong bytes')
                with self.assertRaisesRegex(ValueError, 'hash mismatch'):
                    verify(root, target, tag, installed=True)
