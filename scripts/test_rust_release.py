#!/usr/bin/env python3
import json
import os
from pathlib import Path
import re
import runpy
import shlex
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch
import zipfile


SCRIPTS = Path(__file__).resolve().parent
builder = runpy.run_path(str(SCRIPTS / 'rust-release.py'))
qualifier = builder['qualifier']
release = builder['release']


def touch_linux_app_assets(output):
    for arch in builder['LINUX_APP_ARCHES']:
        (output / f'agentpack-app-linux-{arch}').write_bytes(b'app-' + arch.encode())
        (output / f'libpxui.so.2-linux-{arch}').write_bytes(b'pxui-' + arch.encode())


class RustReleaseTest(unittest.TestCase):
    def test_documented_candidate_build_reaches_library_validation(self):
        guide = (SCRIPTS.parent / 'docs/research/rust-host-parity.md').read_text()
        example = next(line for line in guide.splitlines() if line.startswith('make rust-release VERSION='))
        version, release_args = (arg.split('=', 1)[1] for arg in shlex.split(example)[2:])
        argv = ['rust-release.py', 'build', '--version', version, *shlex.split(release_args)]

        def reached_library_validation(*_):
            raise RuntimeError('checking the library pins')

        with patch.object(sys, 'argv', argv), patch.dict(qualifier, independent_pin=reached_library_validation):
            with self.assertRaisesRegex(RuntimeError, 'checking the library pins'):
                builder['main']()

    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        env = patch.dict(os.environ, qualifier['isolated_env'](self.root / 'env'), clear=True)
        env.start()
        self.addCleanup(env.stop)
        self.libraries = self.root / 'libraries'
        self.host = self.root / 'ap-host'
        self.host.write_bytes(b'Rust host fixture')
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
        return qualifier['package_candidate'](self.host, self.libraries, self.pins, target, '1.2.3', output)

    @unittest.skipIf(os.name == 'nt', 'release target check uses Bash')
    def test_release_target_check_allows_thinning_but_blocks_combining_slices(self):
        subprocess.run(['git', 'init', '-q', self.root], check=True, timeout=5)
        scripts = self.root / 'scripts'
        scripts.mkdir()
        check = scripts / 'check-release-targets.sh'
        check.write_bytes((SCRIPTS / check.name).read_bytes())
        dmg = scripts / 'build-macos-dmg.sh'
        source = (SCRIPTS / dmg.name).read_bytes()
        dmg.write_bytes(source)
        subprocess.run(['bash', check], check=True, timeout=5)

        # Assemble the fixture in two parts so the repository check only scans real commands.
        command = b'xcrun li' + b'po -create arm.bin intel.bin -output release.bin'
        dmg.write_bytes(source + b'\n' + command + b'\n')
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
        touch_linux_app_assets(output)
        builder['write_release_assets'](output, '1.2.3', release['TARGETS'], include_linux_app=True)
        cask = builder['homebrew_cask'](output, '1.2.3', 'example/agentpack')
        for target in ('darwin/arm64', 'linux/amd64', 'linux/arm64'):
            archive = qualifier['archive_path'](output, target, '1.2.3')
            self.assertIn(release['digest'](archive), cask)
            self.assertIn(archive.name.replace('1.2.3', '#{version}'), cask)
        self.assertIn('    depends_on arch: :arm64', cask)
        self.assertIn('  binary "ap"', cask)
        lines = (output / 'checksums.txt').read_text(encoding='ascii').splitlines()
        self.assertEqual(len(lines), 8)
        for target in release['TARGETS']:
            archive = qualifier['archive_path'](output, target, '1.2.3')
            self.assertIn(f"{release['digest'](archive)}  {archive.name}", lines)
        for path in builder['linux_app_asset_paths'](output):
            self.assertIn(f"{release['digest'](path)}  {path.name}", lines)
        for suffix in ('sh', 'ps1'):
            installer = (output / f'agentpack-installer.{suffix}').read_bytes()
            self.assertNotIn(b'@AGENTPACK_VERSION@', installer)
            self.assertIn(b'1.2.3', installer)

    @unittest.skipIf(os.name == 'nt', 'shell installer runs on macOS and Linux')
    def test_shell_installer_accepts_native_archive(self):
        target = qualifier['native_target']()
        archive = self.package(target)
        output = archive.parent
        builder['write_release_assets'](output, '1.2.3', [target])
        destination = self.root / 'install'
        env = dict(os.environ, AGENTPACK_INSTALL_ARCHIVES=str(output), AGENTPACK_INSTALL_DIR=str(destination))
        subprocess.run(['/bin/sh', output / 'agentpack-installer.sh', '--quiet'],
                       env=env, cwd=self.root, check=True, timeout=5)
        self.assertEqual((destination / 'ap').read_bytes(), self.host.read_bytes())
        self.assertEqual(qualifier['read_pins'](destination, release['LIBRARIES']), self.pins)
        self.assertEqual({entry.name for entry in destination.iterdir()},
                         {'ap', 'agentpack-libs', 'release-manifest.json'})

    @unittest.skipIf(os.name == 'nt', 'macOS bundles use POSIX symlinks')
    def test_macos_bundle_keeps_data_out_of_executable_directories(self):
        output = self.root / 'qualified'
        output.mkdir()
        archive = self.package('darwin/arm64')
        archive.replace(output / archive.name)
        contents = self.root.resolve() / 'Agentpack.app/Contents'
        builder['bundle_macos'](output, contents, '1.2.3', signed=False)
        self.assertEqual(list((contents / 'MacOS').iterdir()), [contents / 'MacOS/ap'])
        self.assertEqual((contents / 'MacOS/ap').read_bytes(), self.host.read_bytes())
        resources = contents / 'Resources'
        self.assertEqual({entry.name for entry in resources.iterdir()}, {'agentpack-libs', 'licenses', 'release-manifest.json'})
        self.assertEqual((contents / 'release-manifest.json').resolve(), resources / 'release-manifest.json')
        pins = qualifier['read_pins'](resources, release['LIBRARIES'])
        for name, pin in pins.items():
            library = contents / 'Frameworks' / f'libap_{name}.dylib'
            self.assertEqual(qualifier['installed_library'](contents, 'darwin/arm64', pin).resolve(), library)
            self.assertEqual(release['digest'](library), self.pins[name]['sha256']['darwin/arm64'])

    @unittest.skipIf(os.name == 'nt', 'shell installer runs on macOS and Linux')
    def test_shell_installer_rejects_intel_macos_before_downloading(self):
        shims = self.root / 'bin'
        shims.mkdir()
        uname = shims / 'uname'
        uname.write_text('#!/bin/sh\ncase "$1" in -s) echo Darwin;; -m) echo x86_64;; esac\n', encoding='ascii')
        marker = self.root / 'download-attempted'
        curl = shims / 'curl'
        curl.write_text('#!/bin/sh\ntouch "$DOWNLOAD_MARKER"\nexit 1\n', encoding='ascii')
        for shim in (uname, curl):
            shim.chmod(0o755)
        env = dict(os.environ, PATH=f'{shims}{os.pathsep}{os.environ["PATH"]}', DOWNLOAD_MARKER=str(marker))
        result = subprocess.run(['/bin/sh', SCRIPTS / 'agentpack-installer.sh'], env=env,
                                capture_output=True, text=True, timeout=5)
        self.assertEqual(result.returncode, 1)
        self.assertIn('Intel Macs are not supported; agentpack requires Apple Silicon', result.stderr)
        self.assertFalse(marker.exists())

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
        self.assertIn(prefix + 'agentpack_1.2.3_darwin_arm64.dmg', notes)
        for arch in ('amd64', 'arm64'):
            self.assertIn(f'curl -fLo "$d/agentpack-app" {prefix}agentpack-app-linux-{arch}', notes)
            self.assertIn(f'curl -fLo "$d/libpxui.so.2" {prefix}libpxui.so.2-linux-{arch}', notes)
        self.assertIn('d=~/.local/share/agentpack-app', notes)

    def test_publish_declares_installers_checksums_and_linux_desktop_assets(self):
        workflow = (SCRIPTS.parent / '.github/workflows/release.yml').read_text()
        publish = workflow.split('      - name: Publish the qualified Rust archives and notarized disk image\n', 1)[1]
        publish = publish.split('      - name: Update the stable Homebrew cask\n', 1)[0]
        publish = publish.replace('dist/agentpack-installer.{sh,ps1}', 'dist/agentpack-installer.sh dist/agentpack-installer.ps1')
        for name in ('checksums.txt', 'agentpack-installer.sh', 'agentpack-installer.ps1',
                     'agentpack-app-linux-amd64', 'libpxui.so.2-linux-amd64',
                     'agentpack-app-linux-arm64', 'libpxui.so.2-linux-arm64'):
            self.assertRegex(publish, rf'(?m)^ +assets\+?=\([^\n]*\bdist/{re.escape(name)}(?: |\))')
        self.assertIn('gh release create "$GITHUB_REF_NAME" "${assets[@]}"', publish)

    def test_macos_dmg_checks_the_sparkle_build_before_bundling(self):
        script = (SCRIPTS.parent / "scripts/build-macos-dmg.sh").read_text()
        build = script.index("APP_PROFILE=app APP_FEATURES=sparkle")
        check = script.index('CARGO_TARGET_DIR="$target_dir" bash "$root/scripts/check-app-deps.sh"')
        bundle = script.index('cp "$target_dir/app/agentpack-app" "$app_binary"')
        self.assertLess(build, check)
        self.assertLess(check, bundle)

    @unittest.skipIf(os.name == 'nt', 'The macOS hotfix uses Bash')
    def test_macos_hotfix_stamps_three_part_bundle_versions(self):
        scripts = self.root / 'scripts'
        scripts.mkdir()
        script = scripts / 'app-hotfix.sh'
        script.write_bytes((SCRIPTS / script.name).read_bytes())
        (scripts / 'build-version.sh').write_text('echo 0.15.49-dev.2+abcd.dirty\n')
        (Path.home() / '.cache/agentpack/sparkle/Sparkle.framework').mkdir(parents=True)
        for name, body in {
            'uname': 'echo Darwin',
            'make': 'exit 0',
            'ditto': 'exit 0',
            'plutil': 'if [ "$1" = -extract ]; then echo 14.0; else echo "$2 $4"; fi',
            'cp': 'exit 42',  # Stop before signing or swapping the fixture.
        }.items():
            command = scripts / name
            command.write_text(f'#!/bin/sh\n{body}\n')
            command.chmod(0o755)
        env = dict(os.environ, PATH=f'{scripts}{os.pathsep}{os.environ["PATH"]}')
        for version, expected in (('v0.15.48', '0.15.48'), ('', '0.15.49'), ('0.15.45.1', None)):
            with self.subTest(version=version):
                result = subprocess.run(['bash', script], env=dict(env, VERSION=version),
                                        capture_output=True, text=True)
                if expected is None:
                    self.assertEqual(result.returncode, 1)
                    self.assertEqual(result.stdout, '')
                    self.assertIn('Invalid release version: 0.15.45.1', result.stderr)
                else:
                    self.assertEqual(result.returncode, 42, result.stderr)
                    self.assertEqual(result.stdout.splitlines()[1:], [
                        f'CFBundleShortVersionString {expected}', f'CFBundleVersion {expected}',
                    ])

    def test_linux_desktop_release_notes_state_the_runtime_floor(self):
        notes = builder['release_notes']('1.2.3', 'example/agentpack')
        self.assertIn('glibc 2.39 or newer', notes)
        for dependency in ('libvulkan.so.1', 'libwayland-client.so.0', 'libdbus-1.so.3', 'libfontconfig.so.1', 'libxkbcommon'):
            self.assertIn(dependency, notes)

    def test_linux_desktop_release_notes_register_a_user_local_handler(self):
        notes = builder['release_notes']('1.2.3', 'example/agentpack')
        name = 'space.microapps.agentpack.desktop'
        template = (SCRIPTS.parent / 'linux' / name).read_text()
        entry = template.replace('Exec=agentpack-app %u', 'Exec="$HOME/.local/share/agentpack-app/agentpack-app" %u')
        self.assertIn('applications_dir="${XDG_DATA_HOME:-$HOME/.local/share}/applications"', notes)
        self.assertIn('mkdir -p "$applications_dir" "${XDG_CONFIG_HOME:-$HOME/.config}"', notes)
        self.assertIn(f'cat > "$applications_dir/{name}" <<EOF &&\n{entry}EOF\n', notes)
        self.assertIn(f'xdg-mime default {name} x-scheme-handler/agentpack', notes)

    def test_cli_build_can_write_checksums_without_desktop_assets(self):
        output = self.root / 'cli-dist'
        output.mkdir()
        target = 'linux/arm64'
        archive = qualifier['archive_path'](output, target, '1.2.3')
        archive.write_bytes(b'host archive')
        builder['write_release_assets'](output, '1.2.3', (target,))
        self.assertIn(archive.name, (output / 'checksums.txt').read_text(encoding='ascii'))

    def test_rejects_missing_linux_app_asset(self):
        output = self.root / 'dist'
        output.mkdir()
        for target in release['TARGETS']:
            archive = self.package(target)
            archive.replace(output / archive.name)
        touch_linux_app_assets(output)
        for path in builder['linux_app_asset_paths'](output):
            with self.subTest(asset=path.name):
                path.unlink()
                with self.assertRaisesRegex(ValueError, f'missing linux app asset {re.escape(path.name)}'):
                    builder['write_release_assets'](output, '1.2.3', release['TARGETS'], include_linux_app=True)
                path.touch()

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
