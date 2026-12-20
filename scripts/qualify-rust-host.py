"""Qualify a Rust host release archive on its native target."""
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
    return 'ap.exe' if target.startswith('windows/') else 'ap'


def valid_release_version(version):
    return re.fullmatch(r'[0-9]+[.][0-9]+[.][0-9]+(?:[-+][0-9A-Za-z.+-]+)?', version) is not None


def archive_path(output, target, version):
    suffix = '.zip' if target.startswith('windows/') else '.tar.gz'
    return output / f"agentpack_{version}_{target.replace('/', '_')}{suffix}"


def read_pins(root, expected_names, *, published=False):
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
        targets = release['TARGETS'].keys()
        if (not targets <= hashes.keys() or (not published and hashes.keys() != targets)
                or any(not re.fullmatch(r'[0-9a-f]{64}', hashes[target]) for target in targets)):
            raise ValueError(f'incomplete or invalid SHA-256 pins for {name}')
        pins[name] = {**entry, 'sha256': {target: hashes[target] for target in targets}}
    if pins.keys() != expected_names:
        raise ValueError(f'missing library pins: {sorted(expected_names - pins.keys())}')
    return pins


def independent_pin(root, name):
    # Older immutable releases may have additional hashes. Ship only supported pins.
    pin = read_pins(root, {name}, published=True)[name]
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


def package_candidate(host, ui, libraries, pins, target, version, dist, signed=False):
    stage = dist / 'stage'
    stage.mkdir()
    binary = stage / binary_name(target)
    shutil.copy2(host, binary)
    if signed:
        subprocess.run(['bash', SCRIPTS / 'sign-macos-library.sh', binary], check=True)
    for name in ('LICENSE', 'README.md'):
        shutil.copyfile(ROOT / name, stage / name)
    notices = libraries / 'codemode' / f"codemode-notices-{target.replace('/', '_')}.zip"
    with zipfile.ZipFile(notices) as package:
        package.extractall(stage / 'licenses/codemode')
    for name, pin in pins.items():
        source = release['asset'](libraries / name, target, name)
        destination = installed_library(stage, target, pin)
        destination.parent.mkdir(parents=True)
        shutil.copyfile(source, destination)
    manifest = {'abi_major': release['ABI_MAJOR'], 'libraries': list(pins.values())}
    (stage / 'release-manifest.json').write_text(json.dumps(manifest, indent=2) + '\n', encoding='utf-8', newline='\n')
    release['copy_pinned_ui'](ui, release['ui_pointer'](ui), stage)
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


def validate_tree(root, target, inputs=None, signed=False):
    pins = read_pins(root, release['LIBRARIES'])
    if inputs is not None and pins != inputs:
        raise ValueError('packaged library pins differ from the selected independent manifests')
    binary = root / binary_name(target)
    libraries = [installed_library(root, target, pin) for pin in pins.values()]
    for path, pin in zip(libraries, pins.values(), strict=True):
        if path.is_symlink() or not path.is_file() or release['digest'](path) != pin['sha256'][target]:
            raise ValueError(f'packaged library hash mismatch: {pin["name"]}')
    bundle = release['verify_ui'](root)
    notices = root / 'licenses/codemode'
    if not (notices / 'THIRD_PARTY_NOTICES.txt').is_file():
        raise ValueError('missing Code Mode third-party notices')
    allowed = {binary, root / 'release-manifest.json', root / 'ui.current', root / 'LICENSE', root / 'README.md',
               *libraries, *(path for directory in (bundle, notices) for path in directory.rglob('*') if path.is_file())}
    actual = {path for path in root.rglob('*') if not path.is_dir()}
    if actual != allowed:
        raise ValueError('unexpected or missing files in Rust release layout')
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
    return pins, bundle


def validate_archive(archive, target, inputs=None, signed=False):
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        extract_candidate(archive, target, root)
        validate_tree(root, target, inputs, signed)


def qualify_candidate(output, version, signed=False):
    target = native_target()
    archive = archive_path(output, target, version)
    expected_line = f"{release['digest'](archive)}  {archive.name}"
    if expected_line not in (output / 'checksums.txt').read_text(encoding='ascii').splitlines():
        raise ValueError('archive checksum does not match release assets')
    with tempfile.TemporaryDirectory() as directory:
        scratch = Path(directory)
        root = scratch / 'archive'
        extract_candidate(archive, target, root)
        pins, ui = validate_tree(root, target, signed=signed)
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
        if release['digest'](binary) != release['digest'](root / binary.name):
            raise ValueError('installer changed the archive executable')
        for pin in pins.values():
            if release['digest'](installed_library(destination, target, pin)) != pin['sha256'][target]:
                raise ValueError(f'installer published the wrong library: {pin["name"]}')
        if (destination / 'release-manifest.json').read_bytes() != (root / 'release-manifest.json').read_bytes():
            raise ValueError('installer changed the manifest')
        bundle = release['verify_ui'](destination, ui.name)

        def run(*args):
            return subprocess.check_output([binary, *args], env=env, cwd=home, text=True, timeout=30).strip()

        if run('--version') != 'agentpack ' + version:
            raise ValueError('wrong Rust host version')
        verified = run('verify-installed').splitlines()
        expected = [f"libap_{name} version={pin['version']} sha256={pin['sha256'][target]} abi_major={release['ABI_MAJOR']}"
                    for name, pin in pins.items()]
        if sorted(verified) != sorted(expected):
            raise ValueError('Rust host did not verify every installed library')
        if run('state-selfcheck') != 'ok':
            raise ValueError('state exchange failed')
        run('gateway', 'sharing', 'off')
        with tempfile.TemporaryFile() as log:
            release['smoke_gateway_ui'](binary, home, env, bundle, log)
        run('state', 'inspect')
    print(f'{target} {version}: installers, {len(pins)} ABI pins, WAL state exchange, and managed UI passed')


def build_host(target, version):
    if target not in release['TARGETS']:
        raise ValueError(f'Unsupported release target: {target}')
    system, arch = target.split('/')
    triple = {'arm64': 'aarch64', 'amd64': 'x86_64'}[arch] + {
        'linux': '-unknown-linux-gnu', 'darwin': '-apple-darwin', 'windows': '-pc-windows-msvc',
    }[system]
    if system == 'linux':
        build = ['zigbuild', '--target', triple + '.2.17']
    elif system == 'windows' and platform.system() != 'Windows':
        triple = 'x86_64-pc-windows-gnu'
        build = ['zigbuild', '--target', triple]
    else:
        build = ['build', '--target', triple]
    workspace = ROOT / 'rustlibs'
    subprocess.run(['cargo', *build, '--locked', '--release', '-p', 'ap-host', '--target-dir', 'target'],
                   cwd=workspace, env=dict(os.environ, AGENTPACK_VERSION=version), check=True)
    return workspace / 'target' / triple / 'release' / ('ap-host.exe' if system == 'windows' else 'ap-host')


def package(host, payload, target, version, dist):
    target_root = payload / target.replace('/', '_')
    pm = release['library_path'](target_root, target)
    if release['digest'](pm) != release['checksums'](payload)[target]:
        raise ValueError('PM payload differs from the release manifest')
    _, ui_pin, _ = release['read_ui_release_pin'](SCRIPTS / 'release-ui-pin.json')
    windows = target.startswith('windows/')
    stage = dist / 'stage'
    stage.mkdir()
    shutil.copy2(host, stage / ('ap.exe' if windows else 'ap'))
    for name in ('LICENSE', 'README.md'):
        shutil.copyfile(ROOT / name, stage / name)
    notices = stage / 'licenses/qjs'
    notices.mkdir(parents=True)
    for path in (ROOT / 'rustlibs/codemode/guest').glob('LICENSE*'):
        shutil.copyfile(path, notices / path.name)
    shutil.copyfile(payload / 'release-manifest.json', stage / 'release-manifest.json')
    installed = release['library_path'](stage, target)
    installed.parent.mkdir(parents=True)
    shutil.copyfile(pm, installed)
    release['copy_pinned_ui'](payload, ui_pin, stage)
    name = f"agentpack_{version}_{target.replace('/', '_')}"
    return Path(shutil.make_archive(str(dist / name), 'zip' if windows else 'gztar', stage))


def qualify(payload, db, output, require_bootstrap):
    target = native_target()
    system = target.split('/')[0]
    revision = subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=ROOT, text=True).strip()
    subprocess.run(['git', 'diff', '--quiet', 'HEAD'], cwd=ROOT, check=True)
    version = '0.0.0-dev.' + revision
    host = build_host(target, version)
    output.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=output) as directory:
        scratch = Path(directory)
        archive = package(host, payload, target, version, scratch)
        root = scratch / 'install'
        release['extract'](scratch, root, target)
        binary = root / ('ap.exe' if system == 'windows' else 'ap')
        if release['digest'](binary) != release['digest'](host):
            raise ValueError('archive executable differs from the Rust build')
        env = isolated_env(scratch / 'env')
        home = Path(env['AGENTPACK_HOME'])

        def run(*args):
            return subprocess.check_output([binary, *args], env=env, cwd=home, text=True, timeout=30).strip()

        if run('--version') != 'agentpack ' + version:
            raise ValueError('wrong Rust host revision')
        print(run('verify-installed'))
        fixture = scratch / 'package'
        fixture.mkdir()
        (fixture / 'a.txt').write_bytes(b'top')
        expected = 'sha256-tree-v2:' + hashlib.sha256(b'f\x00a.txt\x003\x00top').hexdigest()
        if run('pm', 'verify', fixture, expected) != expected:
            raise ValueError('packaged PM returned an unexpected digest')
        manifest = json.loads((db / 'release-manifest.json').read_bytes())
        pin, = manifest['libraries']
        source = release['verified_independent_library'](db, target, 'lib/db/v' + pin['version'])
        library = home / 'agentpack-libs' / 'db' / pin['version'] / pin['sha256'][target] / ('libap_db' + release['TARGETS'][target])
        library.parent.mkdir(parents=True)
        shutil.copyfile(source, library)
        (home / 'libs.lock').write_text(json.dumps({'pins': {'db': manifest}}), encoding='utf-8')
        print(run('verify-upgrade', home))
        if run('state-selfcheck') != 'ok':
            raise ValueError('state exchange failed')
        bundle = release['verify_ui'](root)
        if require_bootstrap:
            with tempfile.TemporaryFile() as log:
                release['smoke_gateway_ui'](binary, home, env, bundle, log)
            run('state', 'inspect')
            print('Fresh managed gateway and state reopen passed')
        else:
            with subprocess.Popen([binary, 'serve-ui'], env=env, cwd=home, text=True, stdout=subprocess.PIPE) as server:
                try:
                    release['check_served_ui'](server.stdout.readline().strip(), bundle)
                finally:
                    server.terminate()
                    try:
                        server.wait(timeout=5)
                    except subprocess.TimeoutExpired:
                        server.kill()
        archive.replace(output / archive.name)
        print(release['digest'](output / archive.name), archive.name)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--candidate', type=Path, help='qualify a complete release assets directory')
    parser.add_argument('--version', help='expected candidate version')
    parser.add_argument('--signed', action='store_true', help='require Developer ID signatures on macOS')
    parser.add_argument('payload', type=Path, nargs='?')
    parser.add_argument('db', type=Path, nargs='?')
    parser.add_argument('output', type=Path, nargs='?')
    parser.add_argument('--require-bootstrap', action='store_true', help='require fresh managed gateway startup with DB op 39')
    args = parser.parse_args()
    if args.candidate is not None:
        if not args.version or not valid_release_version(args.version) or any((args.payload, args.db, args.output, args.require_bootstrap)):
            parser.error('--candidate requires only a release --version without the v prefix')
        qualify_candidate(args.candidate.resolve(), args.version, args.signed)
    else:
        if not all((args.payload, args.db, args.output)) or args.signed or args.version:
            parser.error('provide legacy payload, db and output, or --candidate and --version')
        qualify(args.payload.resolve(), args.db.resolve(), args.output.resolve(), args.require_bootstrap)
