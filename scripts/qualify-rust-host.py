"""Qualify an Agentpack CLI archive on its native target."""
import argparse
from functools import partial
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
import hashlib
import json
import mmap
import os
from pathlib import Path
import platform
import re
import runpy
import shutil
import subprocess
import tarfile
import tempfile
import tomllib
from threading import Thread
import zipfile


SCRIPTS = Path(__file__).resolve().parent
ROOT = SCRIPTS.parent
release = runpy.run_path(str(SCRIPTS / 'release-native.py'))



def native_target():
    system = platform.system().lower()
    machine = platform.machine().lower()
    arch = {'amd64': 'amd64', 'x86_64': 'amd64', 'arm64': 'arm64', 'aarch64': 'arm64'}.get(machine)
    target = f'{system}/{arch}'
    if target not in release['TARGETS']:
        raise ValueError(f'Unsupported release platform: {system} {machine}. macOS requires Apple Silicon.')
    return target


def isolated_env(root):
    env = {key: value for key, value in os.environ.items()
           if not key.upper().startswith(('AGENTPACK_', 'INSTALLER_', 'MACOS_SIGNING_', 'XDG_'))
           and key.upper() not in ('GH_TOKEN', 'GITHUB_TOKEN', 'TS_SOCKET', 'CODEX_CONFIG', 'OPENCODE_CONFIG',
                                   'OPENCODE_CONFIG_CONTENT', 'PI_CONFIG_FILES')}
    for key in ('HOME', 'USERPROFILE', 'APPDATA', 'LOCALAPPDATA', 'TMPDIR', 'TEMP', 'TMP',
                'AGENTPACK_HOME', 'XDG_CONFIG_HOME', 'XDG_DATA_HOME', 'XDG_CACHE_HOME',
                'XDG_STATE_HOME', 'XDG_RUNTIME_DIR', 'CODEX_HOME', 'CLAUDE_CONFIG_DIR', 'GROK_HOME',
                'OPENCODE_DATA_DIR', 'OPENCODE_CONFIG_DIR', 'OPENCODE_STATE_DIR', 'OPENCODE_HOME',
                'CLAUDE_SECURESTORAGE_CONFIG_DIR', 'CURSOR_HOME', 'CURSOR_DATA_DIR', 'CURSOR_CONFIG_DIR',
                'PI_CODING_AGENT_DIR', 'OMP_HOME', 'AGY_HOME', 'ANTIGRAVITY_HOME', 'GH_CONFIG_DIR'):
        directory = root / key
        directory.mkdir(mode=0o700, parents=True)
        env[key] = str(directory)
    env['AGENTPACK_HEADLESS'] = '1'
    env['AGENTPACK_TEST_HOME'] = env['AGENTPACK_HOME']
    env['AGENTPACK_ACTIVE_PROBES'] = '0'
    env['NO_PROXY'] = '127.0.0.1,localhost'
    return env


def binary_name(target):
    return 'agentpack.exe' if target.startswith('windows/') else 'agentpack'


def valid_release_version(version):
    return re.fullmatch(r'[0-9]+[.][0-9]+[.][0-9]+(?:[-+][0-9A-Za-z.+-]+)?', version) is not None


def archive_path(output, target, version):
    suffix = '.zip' if target.startswith('windows/') else '.tar.gz'
    return output / f"agentpack_{version}_{target.replace('/', '_')}{suffix}"


def read_pins(root, expected_names, *, targets=release['TARGETS'].keys(), published=False):
    path = root / 'release-manifest.json'
    if path.is_symlink() or not path.is_file():
        raise ValueError(f'missing regular manifest in {root}')
    manifest = json.loads(path.read_bytes())
    if type(manifest['abi_major']) is not int or manifest['abi_major'] != release['ABI_MAJOR']:
        raise ValueError('release manifest ABI mismatch')
    pins = {}
    for entry in manifest['libraries']:
        name, version, hashes = entry['name'], entry['version'], entry['sha256']
        if name not in expected_names or name in pins:
            raise ValueError(f'unexpected or duplicate pin {name}')
        component = name.replace('harness_', 'harness/') if name.startswith('harness_') else name
        if version.endswith('.') or release['release_selection'](f'lib/{component}/v{version}') != (name, version):
            raise ValueError(f'invalid library version for {name}')
        if (not targets <= hashes.keys() or (not published and hashes.keys() != targets)
                or any(not re.fullmatch(r'[0-9a-f]{64}', hashes[target]) for target in targets)):
            raise ValueError(f'incomplete or invalid SHA-256 pins for {name}')
        pins[name] = {**entry, 'sha256': {target: hashes[target] for target in targets}}
    if pins.keys() != expected_names:
        raise ValueError(f'missing library pins: {sorted(expected_names - pins.keys())}')
    return pins


def independent_pin(root, name, *, targets=release['TARGETS'].keys()):
    # Older immutable releases may have additional hashes. Ship only supported pins.
    pin = read_pins(root, {name}, targets=targets, published=True)[name]
    for target, expected in pin['sha256'].items():
        path = release['asset'](root, target, name)
        if path.is_symlink() or not path.is_file() or release['digest'](path) != expected:
            raise ValueError(f'independent library hash mismatch: {name} {target}')
    return pin


def installed_library(root, target, pin):
    return root / 'agentpack-libs' / pin['name'] / pin['version'] / ('libap_' + pin['name'] + release['TARGETS'][target])


def verify_macos_signature(path):
    team = os.environ.get('MACOS_NOTARY_TEAM_ID', '')
    if not re.fullmatch(r'[A-Z0-9]{10}', team):
        raise ValueError('MACOS_NOTARY_TEAM_ID must be the Developer ID team')
    requirement = ('=anchor apple generic and certificate leaf[field.1.2.840.113635.100.6.1.13] '
                   f'exists and certificate leaf[subject.OU] = "{team}"')
    subprocess.run(['codesign', '--verify', '--strict', '--all-architectures', '-R', requirement, path], check=True)
    details = subprocess.check_output(['codesign', '--display', '--verbose=4', path], stderr=subprocess.STDOUT, text=True)
    if not re.search(r'^CodeDirectory .*flags=.*[(]runtime[)]', details, re.MULTILINE) or 'Timestamp=' not in details:
        raise ValueError(f'macOS release executable requires hardened runtime and timestamp: {path.name}')


def package_candidate(host, libraries, pins, target, version, dist, signed=False):
    stage = dist / 'stage'
    stage.mkdir()
    binary = stage / binary_name(target)
    shutil.copy2(host, binary)
    if signed:
        subprocess.run(['bash', SCRIPTS / 'sign-macos-library.sh', binary], check=True)
    for name in ('LICENSE', 'README.md'):
        shutil.copyfile(ROOT / name, stage / name)
    for name, pin in pins.items():
        source = release['asset'](libraries / name, target, name)
        destination = installed_library(stage, target, pin)
        destination.parent.mkdir(parents=True)
        shutil.copyfile(source, destination)
    manifest = {'abi_major': release['ABI_MAJOR'], 'libraries': list(pins.values())}
    (stage / 'release-manifest.json').write_text(json.dumps(manifest, indent=2) + '\n', encoding='utf-8', newline='\n')
    archive = archive_path(dist, target, version)
    windows = target.startswith('windows/')
    suffix = '.zip' if windows else '.tar.gz'
    return Path(shutil.make_archive(str(archive).removesuffix(suffix), 'zip' if windows else 'gztar', stage))


def extract_candidate(archive, target, output):
    if target.startswith('windows/'):
        with zipfile.ZipFile(archive) as package:
            package.extractall(output)
    else:
        with tarfile.open(archive, 'r:gz') as package:
            if any(not (entry.isfile() or entry.isdir()) for entry in package):
                raise ValueError('release archive contains a link or unsupported file type')
            package.extractall(output, filter='data')


def validate_tree(root, target, inputs=None, signed=False, *, local=False):
    targets = {target} if local else release['TARGETS'].keys()
    pins = read_pins(root, release['LIBRARIES'], targets=targets)
    if inputs is not None and pins != inputs:
        raise ValueError('packaged library pins differ from the selected independent manifests')
    binary = root / binary_name(target)
    libraries = [installed_library(root, target, pin) for pin in pins.values()]
    for path, pin in zip(libraries, pins.values(), strict=True):
        if path.is_symlink() or not path.is_file() or release['digest'](path) != pin['sha256'][target]:
            raise ValueError(f'packaged library hash mismatch: {pin["name"]}')
    allowed = {binary, root / 'release-manifest.json', root / 'LICENSE', root / 'README.md', *libraries}
    actual = {path for path in root.rglob('*') if path.is_symlink() or not path.is_dir()}
    if actual != allowed:
        raise ValueError('unexpected or missing files in Agentpack archive')
    if not target.startswith('windows/') and os.name != 'nt' and not binary.lstat().st_mode & 0o111:
        raise ValueError('the archive binary is missing execute permissions')
    for path in allowed:
        if path.is_symlink() or not path.is_file():
            raise ValueError(f'release member is not a regular file: {path.name}')
        with path.open('rb') as source:
            if path.stat().st_size:
                with mmap.mmap(source.fileno(), 0, access=mmap.ACCESS_READ) as data:
                    if data.find(b'\xff Go buildinf:') >= 0:
                        raise ValueError(f'Go build info found in {path.name}')
    if signed:
        for path in [binary, *libraries]:
            verify_macos_signature(path)
    return pins


def validate_archive(archive, target, inputs=None, signed=False, *, local=False):
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        extract_candidate(archive, target, root)
        return validate_tree(root, target, inputs, signed, local=local)


def qualify_candidate(output, version, signed=False, *, local=False, notarize=False):
    target = native_target()
    archive = archive_path(output, target, version)
    expected_line = f"{release['digest'](archive)}  {archive.name}"
    if expected_line not in (output / 'checksums.txt').read_text(encoding='ascii').splitlines():
        raise ValueError('archive checksum does not match release assets')
    with tempfile.TemporaryDirectory() as directory:
        scratch = Path(directory)
        root = scratch / 'archive'
        extract_candidate(archive, target, root)
        pins = validate_tree(root, target, signed=signed, local=local)
        env = isolated_env(scratch / 'env')
        home = Path(env['AGENTPACK_HOME'])
        destination = Path(env['HOME']) / '.local' / 'bin'
        if target.startswith('windows/'):
            installer = ['pwsh', '-NoLogo', '-NoProfile', '-File', output / 'agentpack-installer.ps1']
            env['AGENTPACK_INSTALL_DIR'] = str(destination)
        else:
            installer = ['sh', output / 'agentpack-installer.sh', '--quiet']
        profile = Path(env['HOME']) / '.profile'
        profile.write_bytes(b'keep profile intact\n')

        class QuietHandler(SimpleHTTPRequestHandler):
            def log_message(self, *_):
                pass

        with ThreadingHTTPServer(('127.0.0.1', 0), partial(QuietHandler, directory=output)) as server:
            thread = Thread(target=server.serve_forever)
            thread.start()
            try:
                env['AGENTPACK_DOWNLOAD_URL'] = f'http://127.0.0.1:{server.server_port}'
                subprocess.run(installer, cwd=home, env=env, check=True, timeout=60)
            finally:
                server.shutdown()
                thread.join()
        env.pop('AGENTPACK_DOWNLOAD_URL')
        env['AGENTPACK_INSTALL_ARCHIVES'] = str(output.resolve())
        subprocess.run(installer, cwd=home, env=env, check=True, timeout=60)
        env.pop('AGENTPACK_INSTALL_ARCHIVES')
        if profile.read_bytes() != b'keep profile intact\n':
            raise ValueError('installer modified the shell profile')
        binary = destination / binary_name(target)
        alias = destination / ('ap.exe' if target.startswith('windows/') else 'ap')
        if any(release['digest'](path) != release['digest'](root / binary.name) for path in (binary, alias)):
            raise ValueError('installer changed the archive executable')
        for pin in pins.values():
            if release['digest'](installed_library(destination, target, pin)) != pin['sha256'][target]:
                raise ValueError(f'installer published the wrong library: {pin["name"]}')
        if (destination / 'release-manifest.json').read_bytes() != (root / 'release-manifest.json').read_bytes():
            raise ValueError('installer changed the manifest')

        def run(*args):
            return subprocess.check_output([binary, *args], env=env, cwd=home, text=True, timeout=30).strip()

        if run('--version') != 'agentpack ' + version:
            raise ValueError('wrong Agentpack version')
        verified = run('verify-installed').splitlines()
        expected = [f"libap_{name} version={pin['version']} sha256={pin['sha256'][target]} abi_major={release['ABI_MAJOR']}"
                    for name, pin in pins.items()]
        if sorted(verified) != sorted(expected):
            raise ValueError('Agentpack did not verify every installed library')
        fixture = scratch / 'package'
        fixture.mkdir()
        (fixture / 'a.txt').write_bytes(b'top')
        expected_digest = 'sha256-tree-v2:' + hashlib.sha256(b'f\x00a.txt\x003\x00top').hexdigest()
        if run('pm', 'verify', fixture, expected_digest) != expected_digest:
            raise ValueError('packaged PM returned an unexpected digest')
        if notarize:
            if target != 'darwin/arm64' or not signed:
                raise ValueError('notarization requires the signed macOS archive')
            notarize_tree(root, scratch)
    print(f'{target} {version}: installers, {len(pins)} ABI pins, and PM verification passed')


def notarize_tree(root, scratch):
    if 'ASC_KEY_PATH' in os.environ:
        auth = ['--key', os.environ['ASC_KEY_PATH'], '--key-id', os.environ['ASC_KEY_ID'],
                '--issuer', os.environ['ASC_ISSUER_ID']]
    else:
        auth = ['--keychain-profile', os.environ['MACOS_NOTARY_PROFILE']]
        if 'MACOS_NOTARY_KEYCHAIN' in os.environ:
            auth += ['--keychain', os.environ['MACOS_NOTARY_KEYCHAIN']]
    # ditto preserves executable permissions and signatures in the notarization ZIP.
    notarization = scratch / 'notarization.zip'
    subprocess.run(['ditto', '-c', '-k', root, notarization], check=True)
    submission = subprocess.run(['xcrun', 'notarytool', 'submit', notarization, *auth,
                                 '--wait', '--timeout', '30m', '--output-format', 'json'],
                                stdout=subprocess.PIPE, check=False)
    receipt = json.loads(submission.stdout)
    if submission.returncode or receipt.get('status') != 'Accepted':
        if receipt.get('id'):
            subprocess.run(['xcrun', 'notarytool', 'log', receipt['id'], *auth], check=False)
        raise ValueError(f"notarization failed: {receipt.get('status')}")


def build_host(target, version, local_libraries=None):
    if target not in release['TARGETS']:
        raise ValueError(f'Unsupported release target: {target}')
    system, arch = target.split('/')
    triple = {'arm64': 'aarch64', 'amd64': 'x86_64'}[arch] + {
        'linux': '-unknown-linux-gnu', 'darwin': '-apple-darwin', 'windows': '-pc-windows-msvc',
    }[system]
    if local_libraries is not None:
        build = ['build', '--target', triple]
    elif system == 'linux':
        build = ['zigbuild', '--target', triple + '.2.17']
    elif system == 'windows' and platform.system() != 'Windows':
        triple = 'x86_64-pc-windows-gnu'
        build = ['zigbuild', '--target', triple]
    else:
        build = ['build', '--target', triple]
    workspace = ROOT / 'rustlibs'
    target_dir = Path(os.environ.get('CARGO_TARGET_DIR', workspace / 'target')).resolve()
    crates = ['-p', 'ap-host']
    if local_libraries is not None:
        for name in sorted(release['LIBRARIES']):
            crates.extend(['-p', f'ap_{name}'])
    subprocess.run(['cargo', *build, '--locked', '--release', '--target-dir', target_dir, *crates],
                   cwd=workspace, env=dict(os.environ, AGENTPACK_VERSION=version), check=True)
    built = target_dir / triple / 'release'
    if local_libraries is not None:
        for name in sorted(release['LIBRARIES']):
            source = built / (('ap_' if system == 'windows' else 'libap_') + name + release['TARGETS'][target])
            output = local_libraries / name
            output.mkdir(parents=True)
            shutil.copyfile(source, release['asset'](output, target, name))
            with (workspace / name / 'Cargo.toml').open('rb') as manifest:
                library_version = tomllib.load(manifest)['package']['version']
            release['pin'](output, name, library_version, (target,))
    return built / binary_name(target)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--candidate', type=Path, required=True)
    parser.add_argument('--version', required=True)
    parser.add_argument('--signed', action='store_true', help='require Developer ID signatures')
    parser.add_argument('--local', action='store_true', help='expect pins only for this platform')
    parser.add_argument('--notarize', action='store_true', help='submit the signed macOS binaries to Apple')
    args = parser.parse_args()
    if not valid_release_version(args.version):
        parser.error('version must be a release version without the v prefix')
    qualify_candidate(args.candidate.resolve(), args.version, args.signed, local=args.local, notarize=args.notarize)
