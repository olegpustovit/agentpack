"""Build and exercise an unsigned Rust host archive on the current release target."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import runpy
import shutil
import subprocess
import tempfile


SCRIPTS = Path(__file__).resolve().parent
ROOT = SCRIPTS.parent
release = runpy.run_path(str(SCRIPTS / 'release-native.py'))


def build_host(target, version):
    system, arch = target.split('/')
    triple = {'arm64': 'aarch64', 'amd64': 'x86_64'}[arch] + {
        'linux': '-unknown-linux-gnu', 'darwin': '-apple-darwin', 'windows': '-pc-windows-msvc',
    }[system]
    build = ['zigbuild', '--target', triple + '.2.17'] if system == 'linux' else ['build', '--target', triple]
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
    for path in (ROOT / 'third_party/qjs').glob('LICENSE*'):
        shutil.copyfile(path, notices / path.name)
    shutil.copyfile(payload / 'release-manifest.json', stage / 'release-manifest.json')
    installed = release['library_path'](stage, target)
    installed.parent.mkdir(parents=True)
    shutil.copyfile(pm, installed)
    release['copy_pinned_ui'](payload, ui_pin, stage)
    name = f"agentpack_{version}_{target.replace('/', '_')}"
    return Path(shutil.make_archive(str(dist / name), 'zip' if windows else 'gztar', stage))


def qualify(payload, db, output, require_bootstrap):
    system = platform.system().lower()
    arch = {'amd64': 'amd64', 'x86_64': 'amd64', 'arm64': 'arm64', 'aarch64': 'arm64'}[platform.machine().lower()]
    target = system + '/' + arch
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
        home = scratch / 'home'
        home.mkdir(mode=0o700)
        env = {k: v for k, v in os.environ.items() if not k.upper().startswith('AGENTPACK_')}
        env['AGENTPACK_HOME'] = str(home)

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
    parser.add_argument('payload', type=Path)
    parser.add_argument('db', type=Path)
    parser.add_argument('output', type=Path)
    parser.add_argument('--require-bootstrap', action='store_true', help='require fresh managed gateway startup with DB op 39')
    args = parser.parse_args()
    qualify(args.payload.resolve(), args.db.resolve(), args.output.resolve(), args.require_bootstrap)
