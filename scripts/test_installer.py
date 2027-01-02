#!/usr/bin/env python3
import hashlib
import json
import os
from pathlib import Path
import platform
import shlex
import shutil
import subprocess
import tarfile
import tempfile
import unittest


SCRIPT = Path(__file__).with_name('agentpack-installer.sh').resolve()
NAMES = ('db', 'harness_agy', 'harness_claude', 'harness_codex', 'harness_cursor',
         'harness_grok', 'harness_opencode', 'pm')
# Installed releases that still shipped Oh My Pi must upgrade.
COMBINED = (*NAMES, 'harness_omp', 'secrets', 'codemode')
OS = platform.system().lower()
ARCH = {'aarch64': 'arm64', 'arm64': 'arm64', 'x86_64': 'amd64'}.get(platform.machine())
SUFFIX = {'darwin': 'dylib', 'linux': 'so'}.get(OS)
VERSION = '2.0.0'


def executable(path, version):
    path.write_text(f'#!/bin/sh\necho {shlex.quote(version)}\n')
    path.chmod(0o755)


def library_path(name, version=VERSION):
    return Path('agentpack-libs', name, version, f'libap_{name}.{SUFFIX}')


def fixture(root, marker, names=NAMES):
    root.mkdir(exist_ok=True)
    pins = []
    for name in names:
        version = '1.0.0' if marker == 'old' and name == 'pm' else VERSION
        library = root / library_path(name, version)
        library.parent.mkdir(parents=True, exist_ok=True)
        data = f'{marker} {name}'.encode()
        library.write_bytes(data)
        pins.append({'name': name, 'version': version,
                     'sha256': {f'{OS}/{ARCH}': hashlib.sha256(data).hexdigest()}})
    (root / 'release-manifest.json').write_text(json.dumps({'abi_major': 1, 'libraries': pins}, indent=2) + '\n')
    return root


def snapshot(root):
    return {path.relative_to(root): path.readlink() if path.is_symlink() else
            path.read_bytes() if path.is_file() else None for path in root.rglob('*')}


@unittest.skipUnless(SUFFIX and ARCH and (OS != 'darwin' or ARCH == 'arm64'), 'requires a supported Unix installer target')
class ShellInstallerTest(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.install = self.root / 'install bin'
        self.install.mkdir()
        self.package = fixture(self.root / 'package', 'new')
        executable(self.package / 'agentpack', f'agentpack {VERSION}')
        self.env = {**os.environ, 'AGENTPACK_INSTALL_ARCHIVES': str(self.root),
                    'AGENTPACK_INSTALL_DIR': str(self.install), 'AGENTPACK_VERSION': VERSION}

    def run_installer(self):
        archive = self.root / f'agentpack_{VERSION}_{OS}_{ARCH}.tar.gz'
        with tarfile.open(archive, 'w:gz') as package:
            package.add(self.package, arcname='.')
        (self.root / 'checksums.txt').write_text(f'{hashlib.sha256(archive.read_bytes()).hexdigest()}  {archive.name}\n')
        return subprocess.run(['sh', SCRIPT], env=self.env, capture_output=True, text=True, timeout=10)

    def assert_rejected(self, message):
        before = snapshot(self.install)
        result = self.run_installer()
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertIn(message, result.stderr)
        self.assertEqual(snapshot(self.install), before)

    def test_upgrades_combined_release_with_different_binary_versions(self):
        fixture(self.install, 'old', COMBINED)
        executable(self.install / 'agentpack', 'agentpack 0.3.12')
        executable(self.install / 'ap', 'agentpack 0.4.0-dev')
        result = self.run_installer()
        self.assertEqual(result.returncode, 0, result.stderr)
        for entry in ('agentpack', 'ap'):
            version = subprocess.check_output([self.install / entry, '--version'], text=True).strip()
            self.assertEqual(version, f'agentpack {VERSION}')
        installed = snapshot(self.install)
        for path, value in snapshot(self.package).items():
            self.assertEqual(installed[path], value)
        for name in ('secrets', 'codemode'):
            self.assertEqual((self.install / library_path(name)).read_text(), f'old {name}')

    def test_upgrades_standalone_release_with_oh_my_pi(self):
        fixture(self.install, 'old', (*NAMES, 'harness_omp'))
        executable(self.install / 'agentpack', 'agentpack 0.3.12')
        executable(self.install / 'ap', 'agentpack 0.4.0')
        result = self.run_installer()
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_fresh_install_and_keeps_canonical_relative_alias(self):
        result = self.run_installer()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual((self.install / 'ap').read_bytes(), (self.package / 'agentpack').read_bytes())
        (self.install / 'ap').unlink()
        (self.install / 'ap').symlink_to('agentpack')
        result = self.run_installer()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual((self.install / 'ap').readlink(), Path('agentpack'))

    def test_unrelated_alias_file_executable_and_symlink(self):
        alias = self.install / 'ap'
        alias.write_text('unrelated file')
        self.assert_rejected('refusing to replace unrelated')
        executable(alias, 'unrelated 1.0.0')
        self.assert_rejected('refusing to replace unrelated')
        alias.unlink()
        alias.symlink_to(self.root / 'missing')
        self.assert_rejected('refusing redirected or non-file path')

    def test_manifest_and_native_file_collisions(self):
        manifest = self.install / 'release-manifest.json'
        shutil.copyfile(self.package / manifest.name, manifest)
        self.assert_rejected('refusing to replace unrelated')
        executable(self.install / 'ap', 'agentpack 0.4.0')
        manifest.write_text('{"unrelated": true}')
        self.assert_rejected('refusing to replace unrelated')
        shutil.copyfile(self.package / manifest.name, manifest)
        library = self.install / library_path('pm')
        library.parent.mkdir(parents=True)
        library.write_bytes(b'unrelated native library')
        self.assert_rejected('refusing to replace unrelated')
        manifest.unlink()
        (self.install / 'ap').unlink()
        self.assert_rejected('refusing to replace unrelated')

    def test_rejects_directory_and_library_redirects(self):
        outside = self.root / 'outside'
        outside.mkdir()
        store = self.install / 'agentpack-libs'
        store.symlink_to(outside, target_is_directory=True)
        self.assert_rejected('refusing redirected or non-directory path')
        store.unlink()
        library = self.install / library_path('pm')
        library.parent.mkdir(parents=True)
        library.symlink_to(self.package / library_path('pm'))
        self.assert_rejected('refusing redirected or non-file path')
        self.assertEqual(list(outside.iterdir()), [])
        self.env['AGENTPACK_INSTALL_DIR'] = str(self.root / 'redirect' / 'bin')
        (self.root / 'redirect').symlink_to(outside, target_is_directory=True)
        self.assert_rejected('refusing redirected or non-directory path')
        self.assertEqual(list(outside.iterdir()), [])

    def test_requires_exact_standalone_pins(self):
        fixture(self.package, 'new', NAMES[:-1])
        self.assert_rejected('invalid release manifest')
        fixture(self.package, 'new', (*NAMES[:-1], NAMES[0]))
        self.assert_rejected('invalid release manifest')
        fixture(self.package, 'new', (*NAMES, 'secrets', 'codemode'))
        self.assert_rejected('invalid release manifest')

    def test_rolls_back_publication_failure(self):
        fixture(self.install, 'old', COMBINED)
        executable(self.install / 'agentpack', 'agentpack 0.3.12')
        executable(self.install / 'ap', 'agentpack 0.4.0')
        tools = self.root / 'tools'
        tools.mkdir()
        mv = tools / 'mv'
        real_mv = shlex.quote(shutil.which('mv'))
        mv.write_text(f'''#!/bin/sh
case "$2" in */.agentpack-install/new/ap) echo 'fixture: alias is locked' >&2; exit 1 ;; esac
exec {real_mv} "$@"
''')
        mv.chmod(0o755)
        self.env['PATH'] = f'{tools}{os.pathsep}{self.env["PATH"]}'
        self.assert_rejected('fixture: alias is locked')


if __name__ == '__main__':
    unittest.main()
