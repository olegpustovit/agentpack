import hashlib
import json
from contextlib import chdir
from pathlib import Path
import runpy
import tempfile
import unittest
from unittest import mock


NATIVE = runpy.run_path(str(Path(__file__).with_name('release-native.py')))


class NativeReleaseTests(unittest.TestCase):
    def test_release_ui_pin_contains_exact_artifact_identity(self):
        read_pin = NATIVE['read_ui_release_pin']
        valid = {'run_id': '49290003327', 'ui_sha256': 'a' * 64, 'maps_sha256': 'b' * 64}
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / 'release-ui-pin.json'
            path.write_text(json.dumps(valid), encoding='utf-8')
            self.assertEqual(read_pin(path), tuple(valid.values()))
            for bad in ({'run_id': 1234}, {'run_id': '01'}, {'run_id': '1\nGOFLAGS=bad'},
                        {'maps_sha256': 'c' * 63}, {'ui_sha256': 'A' * 64}, {'version': '1'}):
                with self.subTest(bad=bad), self.assertRaisesRegex(ValueError, 'run ID and two SHA-256 digests'):
                    path.write_text(json.dumps(valid | bad), encoding='utf-8')
                    read_pin(path)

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

    def test_pinned_ui_checks_both_hashes_before_staging(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            payload = root / 'payload'
            files = {'assets/index-test.js': b'entry', 'assets/index-test.js.gz': b'gzip fixture', 'index.html': b'index'}
            ui_sha = hashlib.sha256(b''.join(
                name.encode() + bytes(1) + str(len(body)).encode() + bytes(1) + body
                for name, body in sorted(files.items())
            )).hexdigest()
            bundle = payload / 'ui' / ui_sha
            (bundle / 'assets').mkdir(parents=True)
            (payload / 'ui.current').write_text(ui_sha + '\n', encoding='ascii')
            for name, body in files.items():
                (bundle / name).write_bytes(body)
            maps = root / 'maps'
            maps.mkdir()
            (maps / 'index-test.js.map').write_text(json.dumps({
                'version': 3, 'file': 'index-test.js', 'sourcesContent': ['entry'], 'mappings': 'AAAA',
            }), encoding='utf-8')
            maps_sha = NATIVE['verify_source_maps'](maps, bundle)
            with chdir(root):
                webdist = Path('internal/gateway/webdist')
                webdist.mkdir(parents=True)
                (webdist / 'placeholder.html').write_bytes(b'placeholder')
                for ui_pin, maps_pin in (('0' * 64, maps_sha), (ui_sha, '0' * 64)):
                    with self.assertRaisesRegex(ValueError, 'expected hash'):
                        NATIVE['stage_pinned_ui'](payload, maps, ui_pin, maps_pin)
                    self.assertFalse(Path('ui/dist').exists())
                    self.assertEqual(list(webdist.iterdir()), [webdist / 'placeholder.html'])
                NATIVE['stage_pinned_ui'](payload, maps, ui_sha, maps_sha, external_only=True)
                self.assertEqual(list(webdist.iterdir()), [webdist / 'placeholder.html'])
                self.assertTrue(Path('ui/dist/assets/index-test.js.map').is_file())
                NATIVE['stage_pinned_ui'](payload, maps, ui_sha, maps_sha)
                self.assertEqual((webdist / 'index.html').read_bytes(), b'index')
                self.assertTrue(Path('ui/dist/assets/index-test.js.map').is_file())

    def test_ui_install_and_rollback_preserve_host_and_active_pointer_on_failure(self):
        def payload(root, body):
            pin = hashlib.sha256(b'index.html\0' + str(len(body)).encode() + b'\0' + body).hexdigest()
            bundle = root / 'ui' / pin
            bundle.mkdir(parents=True)
            (bundle / 'index.html').write_bytes(body)
            (root / 'ui.current').write_bytes(pin.encode() + b'\n')
            return pin

        install, rollback, pointer = (NATIVE[name] for name in ('install_ui', 'rollback_ui', 'ui_pointer'))
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            dest, source = root / 'installed', root / 'download'
            prior, current = payload(dest, b'prior UI'), payload(source, b'new UI')
            host = dest / 'ap'
            host.write_bytes(b'host executable')
            with self.assertRaisesRegex(ValueError, 'expected hash'):
                install(dest, source, prior)
            self.assertEqual(pointer(dest), prior)
            self.assertFalse((dest / 'ui' / current).exists())

            with mock.patch.object(Path, 'replace', side_effect=PermissionError('interrupted activation')):
                with self.assertRaises(PermissionError):
                    install(dest, source, current)
            self.assertEqual(pointer(dest), prior)
            self.assertEqual(list(dest.glob('.ui.current-*')), [])
            install(dest, source, current)
            self.assertEqual(pointer(dest), current)
            self.assertEqual(host.read_bytes(), b'host executable')

            prior_index = dest / 'ui' / prior / 'index.html'
            prior_index.write_bytes(b'corrupted UI')
            with self.assertRaisesRegex(ValueError, 'content does not match'):
                rollback(dest, prior)
            self.assertEqual(pointer(dest), current)
            prior_index.write_bytes(b'prior UI')
            rollback(dest, prior)
            self.assertEqual(pointer(dest), prior)
            self.assertEqual(host.read_bytes(), b'host executable')

    def test_ui_updater_rejects_macos_app_paths(self):
        with tempfile.TemporaryDirectory() as directory:
            resources = Path(directory) / 'Agentpack.app' / 'Contents' / 'Resources'
            resources.mkdir(parents=True)
            with self.assertRaisesRegex(ValueError, 'signed app release'):
                NATIVE['rollback_ui'](resources, '0' * 64)

    def test_ui_runs_must_be_successful_dispatches_from_same_repository(self):
        repo = 'example/agentpack'
        run = {
            'event': 'workflow_dispatch', 'conclusion': 'success', 'display_title': 'ui-only',
            'head_repository': {'full_name': repo}, 'repository': {'full_name': repo},
            'path': '.github/workflows/release.yml@main',
        }
        NATIVE['verify_ui_run'](run, repo)
        for change in ({'head_repository': {'full_name': 'fork/agentpack'}},
                       {'repository': {'full_name': 'other/agentpack'}},
                       {'event': 'pull_request'}, {'conclusion': 'failure'}, {'display_title': 'host-snapshot'},
                       {'path': '.github/workflows/other.yml'}):
            with self.subTest(change=change), self.assertRaisesRegex(ValueError, 'same-repository'):
                NATIVE['verify_ui_run'](run | change, repo)
