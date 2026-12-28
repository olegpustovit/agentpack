#!/usr/bin/env python3
import json
import os
from pathlib import Path
import re
import runpy
import subprocess
import tempfile
import unittest
from unittest.mock import patch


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
        self.libraries = self.root / 'libraries'
        self.host = self.root / 'agentpack'
        self.host.write_bytes(b'Rust CLI fixture')
        self.host.chmod(0o755)
        self.pins = {}
        for name in sorted(release['LIBRARIES']):
            root = self.libraries / name
            root.mkdir(parents=True)
            for target in release['TARGETS']:
                release['asset'](root, target, name).write_bytes((name + target).encode())
            release['pin'](root, name, '1.2.3')
            self.pins[name] = qualifier['independent_pin'](root, name)

    def package(self, target):
        output = self.root / target.replace('/', '_')
        output.mkdir()
        return qualifier['package_candidate'](self.host, self.libraries, self.pins, target, '1.2.3', output)

    @unittest.skipIf(os.name == 'nt', 'release target check uses Bash')
    def test_release_target_check_blocks_non_arm_macos_builds(self):
        subprocess.run(['git', 'init', '-q', self.root], check=True, timeout=5)
        scripts = self.root / 'scripts'
        scripts.mkdir()
        check = scripts / 'check-release-targets.sh'
        check.write_bytes((SCRIPTS / check.name).read_bytes())
        subprocess.run(['bash', check], check=True, timeout=5)

        command = b'cargo build --target x86_64-' + b'apple-darwin'
        (scripts / 'build.sh').write_bytes(command + b'\n')
        result = subprocess.run(['bash', check], capture_output=True, timeout=5)
        self.assertEqual(result.returncode, 1)
        self.assertIn(command, result.stdout)

    def test_release_matrix_and_checksums(self):
        output = self.root / 'dist'
        output.mkdir()
        for target in release['TARGETS']:
            with self.subTest(target=target):
                archive = self.package(target)
                qualifier['validate_archive'](archive, target, self.pins)
                archive.replace(output / archive.name)
        builder['assemble_release'](output, '1.2.3', 'example/agentpack')
        cask = (output / 'agentpack.rb').read_text()
        for target in ('darwin/arm64', 'linux/amd64', 'linux/arm64'):
            archive = qualifier['archive_path'](output, target, '1.2.3')
            self.assertIn(release['digest'](archive), cask)
            self.assertIn(archive.name.replace('1.2.3', '#{version}'), cask)
        self.assertIn('    depends_on arch: :arm64', cask)
        self.assertIn('  binary "agentpack"', cask)
        self.assertIn('  binary "agentpack", target: "ap"', cask)
        lines = (output / 'checksums.txt').read_text(encoding='ascii').splitlines()
        self.assertEqual(len(lines), 4)
        for target in release['TARGETS']:
            archive = qualifier['archive_path'](output, target, '1.2.3')
            self.assertIn(f"{release['digest'](archive)}  {archive.name}", lines)
        for suffix in ('sh', 'ps1'):
            installer = (output / f'agentpack-installer.{suffix}').read_bytes()
            self.assertNotIn(b'@AGENTPACK_VERSION@', installer)
            self.assertIn(b'1.2.3', installer)

    def test_local_archive_has_only_the_native_pin_and_canonical_executable(self):
        target = 'windows/amd64'
        pins = {}
        for name in self.pins:
            root = self.libraries / name
            release['pin'](root, name, '1.2.3', (target,))
            pins[name] = qualifier['independent_pin'](root, name, targets={target})
        output = self.root / 'local'
        output.mkdir()
        archive = qualifier['package_candidate'](self.host, self.libraries, pins, target, '1.2.3', output)
        extracted = self.root / 'extracted'
        qualifier['extract_candidate'](archive, target, extracted)
        self.assertEqual({entry.name for entry in extracted.iterdir()},
                         {'agentpack.exe', 'agentpack-libs', 'release-manifest.json', 'LICENSE', 'README.md'})
        self.assertEqual(qualifier['validate_archive'](archive, target, pins, local=True), pins)
        with self.assertRaisesRegex(ValueError, 'incomplete or invalid SHA-256 pins'):
            qualifier['validate_archive'](archive, target)

    def test_published_pins_project_onto_supported_targets(self):
        root = self.libraries / 'db'
        manifest_path = root / 'release-manifest.json'
        manifest = json.loads(manifest_path.read_bytes())
        manifest['libraries'][0]['sha256']['retired/platform'] = '0' * 64
        manifest_path.write_text(json.dumps(manifest), encoding='utf-8')
        self.assertEqual(qualifier['independent_pin'](root, 'db'), self.pins['db'])
        with self.assertRaisesRegex(ValueError, 'incomplete or invalid SHA-256 pins'):
            qualifier['read_pins'](root, {'db'})

    def test_release_notes_use_version_pinned_installers(self):
        notes = builder['release_notes']('1.2.3', 'example/agentpack')
        prefix = 'https://github.com/example/agentpack/releases/download/v1.2.3/'
        self.assertIn(prefix + 'agentpack-installer.sh | sh', notes)
        self.assertIn(prefix + 'agentpack-installer.ps1 | iex', notes)

    def test_publish_uploads_both_installers_checksums_and_all_platform_archives(self):
        workflow = (SCRIPTS.parent / '.github/workflows/release.yml').read_text()
        publish = workflow.split('      - name: Publish the qualified Agentpack assets\n', 1)[1]
        publish = publish.split('      - name: Update the stable Homebrew cask\n', 1)[0]
        local_publish = (SCRIPTS / 'publish-release.sh').read_text()
        for name in ('checksums.txt', 'agentpack-installer.sh', 'agentpack-installer.ps1'):
            self.assertRegex(publish, rf'(?m)^ +assets=\([^\n]*\bdist/{re.escape(name)}(?: |\))')
            self.assertIn(f'"$dist/{name}"', local_publish.split('assets=(', 1)[1].split('options=', 1)[0])
        self.assertIn('dist/agentpack_*.tar.gz dist/agentpack_*.zip', publish)
        self.assertIn('gh release create "$GITHUB_REF_NAME" "${assets[@]}"', publish)
        self.assertIn('gh release create "$tag" "${assets[@]}"', local_publish)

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



class SigningKeychainTest(unittest.TestCase):
    """setup-macos-signing.sh must keep and restore the user's keychain search list on a local Mac."""

    @unittest.skipIf(os.name == 'nt', 'the signing script runs on macOS')
    def test_temporary_keychain_keeps_and_restores_search_list(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            fakes, log = root / 'bin', root / 'calls.log'
            fakes.mkdir()
            scripts = {
                'security': f'''#!/bin/sh
echo "$*" >> "{log}"
case "$1 $*" in
  "list-keychains list-keychains -d user") printf '    "/Users/me/Library/Keychains/login.keychain-db"\\n    "/Users/me/other keychain.keychain-db"\\n' ;;
  find-identity*) printf '  1) 0123456789ABCDEF0123456789ABCDEF01234567 "Developer ID Application: Test (ABCDEFGHIJ)"\\n     1 valid identities found\\n' ;;
  find-certificate*) echo 'SHA-256 hash: F16CD3C54C7F83CEA4BF1A3E6A0819C8AAA8E4A1528FD144715F350643D2DF3A' ;;
esac
''',
                'curl': '#!/bin/sh\nwhile [ $# -gt 0 ]; do [ "$1" = -fsSLo ] && : > "$2"; shift; done\n',
                'shasum': '#!/bin/sh\ncat >/dev/null\n',
                'openssl': '#!/bin/sh\necho 00\n',
            }
            for name, body in scripts.items():
                (fakes / name).write_text(body)
                (fakes / name).chmod(0o755)
            env = dict(os.environ, PATH=f'{fakes}:{os.environ["PATH"]}', TMPDIR=directory,
                       MACOS_SIGNING_CERTIFICATE='eA==', MACOS_SIGNING_PASSWORD='p')
            env.pop('MACOS_SIGNING_IDENTITY', None)
            env.pop('RUNNER_TEMP', None)
            result = subprocess.run(['bash', '-c', 'set -euo pipefail; source scripts/setup-macos-signing.sh; echo "ID=$MACOS_SIGNING_IDENTITY KC=$MACOS_SIGNING_KEYCHAIN"'],
                                    cwd=Path(__file__).resolve().parent.parent, env=env, capture_output=True, text=True)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn('ID=0123456789ABCDEF0123456789ABCDEF01234567', result.stdout)
            keychain = result.stdout.split('KC=')[1].strip()
            searches = [line for line in log.read_text().splitlines() if line.startswith('list-keychains -d user -s')]
            user = '/Users/me/Library/Keychains/login.keychain-db /Users/me/other keychain.keychain-db'
            self.assertEqual(searches, [f'list-keychains -d user -s {keychain} {user}', f'list-keychains -d user -s {user}'])
            self.assertFalse(Path(keychain).parent.exists())

if __name__ == '__main__':
    unittest.main()
