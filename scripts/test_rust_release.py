#!/usr/bin/env python3
import hashlib
import json
import os
from pathlib import Path
import runpy
import shutil
import subprocess
import tempfile
import unittest
from unittest.mock import patch
import zipfile


SCRIPTS = Path(__file__).resolve().parent
builder = runpy.run_path(str(SCRIPTS / 'rust-release.py'))
qualifier = builder['qualifier']
release = builder['release']


class RustReleaseTest(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        env = patch.dict(os.environ, qualifier['isolated_env'](self.root / 'env'), clear=True)
        env.start()
        self.addCleanup(env.stop)
        self.ui = self.root / 'ui-input'
        self.libraries = self.root / 'libraries'
        self.host = self.root / 'ap-host'
        self.host.write_bytes(b'Rust host fixture')
        index = b'index'
        ui_hash = hashlib.sha256(b'index.html\x005\x00' + index).hexdigest()
        bundle = self.ui / 'ui' / ui_hash
        bundle.mkdir(parents=True)
        (bundle / 'index.html').write_bytes(index)
        (self.ui / 'ui.current').write_text(ui_hash + '\n', encoding='ascii', newline='\n')
        self.pins = {}
        for name in sorted(release['LIBRARIES']):
            root = self.libraries / name
            root.mkdir(parents=True)
            for target in release['TARGETS']:
                release['asset'](root, target, name).write_bytes((name + target).encode())
                if name == 'codemode':
                    with zipfile.ZipFile(root / f"codemode-notices-{target.replace('/', '_')}.zip", 'w') as archive:
                        archive.writestr('THIRD_PARTY_NOTICES.txt', 'fixture')
            release['pin'](root, name, '1.2.3')
            self.pins[name] = qualifier['independent_pin'](root, name)

    def package(self, target):
        output = self.root / target.replace('/', '_')
        output.mkdir()
        return qualifier['package_candidate'](self.host, self.ui, self.libraries, self.pins, target, '1.2.3', output)

    def test_release_matrix_and_checksums(self):
        output = self.root / 'dist'
        output.mkdir()
        for target in release['TARGETS']:
            with self.subTest(target=target):
                archive = self.package(target)
                qualifier['validate_archive'](archive, target, self.pins)
                archive.replace(output / archive.name)
        builder['write_release_assets'](output, '1.2.3', release['TARGETS'])
        cask = builder['homebrew_cask'](output, '1.2.3', 'example/agentpack')
        for target in ('darwin/amd64', 'darwin/arm64', 'linux/amd64', 'linux/arm64'):
            archive = qualifier['archive_path'](output, target, '1.2.3')
            self.assertIn(release['digest'](archive), cask)
            self.assertIn(archive.name.replace('1.2.3', '#{version}'), cask)
        self.assertIn('  binary "ap"', cask)
        lines = (output / 'checksums.txt').read_text(encoding='ascii').splitlines()
        self.assertEqual(len(lines), 5)
        for target in release['TARGETS']:
            archive = qualifier['archive_path'](output, target, '1.2.3')
            self.assertIn(f"{release['digest'](archive)}  {archive.name}", lines)
        for suffix in ('sh', 'ps1'):
            installer = (output / f'agentpack-installer.{suffix}').read_bytes()
            self.assertNotIn(b'@AGENTPACK_VERSION@', installer)
            self.assertIn(b'1.2.3', installer)

    @unittest.skipIf(os.name == 'nt', 'macOS bundles use POSIX symlinks')
    def test_macos_bundle_keeps_data_out_of_executable_directories(self):
        output = self.root / 'qualified'
        output.mkdir()
        for target in ('darwin/amd64', 'darwin/arm64'):
            archive = self.package(target)
            archive.replace(output / archive.name)
        contents = self.root.resolve() / 'Agentpack.app/Contents'

        def lipo(args, *, check):
            self.assertTrue(check)
            if args[2] == '-create':
                shutil.copyfile(args[3], args[-1])

        with patch.object(subprocess, 'run', side_effect=lipo):
            builder['bundle_macos'](output, contents, '1.2.3', signed=False)
        self.assertEqual(list((contents / 'MacOS').iterdir()), [contents / 'MacOS/ap'])
        resources = contents / 'Resources'
        self.assertEqual((contents / 'ui').resolve(), resources / 'ui')
        pins = qualifier['read_pins'](resources, release['LIBRARIES'])
        for name, pin in pins.items():
            library = contents / 'Frameworks' / f'libap_{name}.dylib'
            self.assertEqual(qualifier['installed_library'](contents, 'darwin/arm64', pin).resolve(), library)
            self.assertEqual(release['digest'](library), pin['sha256']['darwin/arm64'])

    def test_release_notes_use_version_pinned_installers(self):
        notes = builder['release_notes']('1.2.3', 'example/agentpack')
        prefix = 'https://github.com/example/agentpack/releases/download/v1.2.3/'
        self.assertIn(prefix + 'agentpack-installer.sh | sh', notes)
        self.assertIn(prefix + 'agentpack-installer.ps1 | iex', notes)
        self.assertIn(prefix + 'agentpack_1.2.3_darwin_universal.dmg', notes)

    def test_rejects_go_build_info(self):
        target = 'linux/amd64'
        self.host.write_bytes(b'ELF fixture with \xff Go buildinf: header')
        with self.assertRaisesRegex(ValueError, 'Go build info found'):
            qualifier['validate_archive'](self.package(target), target, self.pins)

    def test_rejects_missing_and_corrupt_pins(self):
        target = 'windows/amd64'
        archive = self.package(target)
        install = self.root / 'install'
        qualifier['extract_candidate'](archive, target, install)
        manifest_path = install / 'release-manifest.json'
        self.assertNotIn(b'\r', manifest_path.read_bytes())
        manifest = json.loads(manifest_path.read_bytes())
        manifest['abi_major'] += 1
        manifest_path.write_text(json.dumps(manifest), encoding='utf-8')
        with self.assertRaisesRegex(ValueError, 'ABI mismatch'):
            qualifier['validate_tree'](install, target)
        manifest['abi_major'] = release['ABI_MAJOR']
        manifest['libraries'] = manifest['libraries'][1:]
        manifest_path.write_text(json.dumps(manifest), encoding='utf-8')
        with self.assertRaisesRegex(ValueError, 'missing library pins'):
            qualifier['validate_tree'](install, target)
        qualifier['extract_candidate'](archive, target, install)
        qualifier['installed_library'](install, target, self.pins['db']).write_bytes(b'tampered')
        with self.assertRaisesRegex(ValueError, 'hash mismatch: db'):
            qualifier['validate_tree'](install, target)
        source = release['asset'](self.libraries / 'db', 'darwin/arm64', 'db')
        source.write_bytes(b'tampered')
        with self.assertRaisesRegex(ValueError, 'independent library hash mismatch'):
            qualifier['independent_pin'](self.libraries / 'db', 'db')

    def test_signing_requires_developer_id_hardened_runtime_and_timestamp(self):
        target = 'darwin/arm64'
        archive = self.package(target)
        with (
            patch.dict('os.environ', {'MACOS_NOTARY_TEAM_ID': 'ABCDEFGHIJ'}),
            patch.object(subprocess, 'run') as codesign,
            patch.object(subprocess, 'check_output', return_value='CodeDirectory flags=0x10000(runtime)\nTimestamp=fixture') as details,
        ):
            qualifier['validate_archive'](archive, target, self.pins, signed=True)
            self.assertEqual(codesign.call_count, len(self.pins) + 1)
            self.assertEqual(details.call_count, len(self.pins) + 1)
            for call in codesign.call_args_list:
                args, = call.args
                self.assertEqual(args[:5], ['codesign', '--verify', '--strict', '--all-architectures', '-R'])
                self.assertIn('certificate leaf[subject.OU] = "ABCDEFGHIJ"', args[5])
            details.return_value = 'CodeDirectory flags=0x0(none)\nTimestamp=fixture'
            with self.assertRaisesRegex(ValueError, 'requires hardened runtime'):
                qualifier['validate_archive'](archive, target, self.pins, signed=True)
            details.return_value = 'CodeDirectory flags=0x10000(runtime)'
            with self.assertRaisesRegex(ValueError, 'requires hardened runtime and timestamp'):
                qualifier['validate_archive'](archive, target, self.pins, signed=True)


if __name__ == '__main__':
    unittest.main()
