#!/usr/bin/env python3
"""Assemble a Go-free Agentpack release from independently pinned libraries."""
import argparse
import json
import os
from pathlib import Path
import runpy
import shutil
import subprocess
import sys
import tempfile


SCRIPTS = Path(__file__).resolve().parent
qualifier = runpy.run_path(str(SCRIPTS / 'qualify-rust-host.py'))
release = qualifier['release']
TARGETS = release['TARGETS']
LIBRARIES = release['LIBRARIES']
LINUX_APP_ARCHES = ('amd64', 'arm64')


def linux_app_asset_paths(output):
    paths = []
    for arch in LINUX_APP_ARCHES:
        paths.append(output / f'agentpack-app-linux-{arch}')
        paths.append(output / f'libpxui.so.2-linux-{arch}')
    return paths



def fetch_libraries(tags, destination):
    pins = {}
    for tag in tags.split():
        name, _ = release['release_selection'](tag)
        if name in pins:
            raise ValueError(f'duplicate release for {name}')
        pins[name] = tag
    if pins.keys() != LIBRARIES:
        raise ValueError(f'provide one release tag per library, missing: {sorted(LIBRARIES - pins.keys())}')
    for name, tag in sorted(pins.items()):
        published = json.loads(subprocess.check_output(
            ['gh', 'release', 'view', tag, '--json', 'isDraft,publishedAt'], text=True))
        if published['isDraft'] or not published['publishedAt']:
            raise ValueError(f'{tag} is not a published release')
        download = ['gh', 'release', 'download', tag, '--pattern', 'release-manifest.json',
                    '--dir', destination / name]
        for target in TARGETS:
            download.extend(['--pattern', release['asset'](Path(), target, name).name])
            if name == 'codemode':
                download.extend(['--pattern', f"codemode-notices-{target.replace('/', '_')}.zip"])
        subprocess.run(download, check=True)
        pin = qualifier['independent_pin'](destination / name, name)
        if release['release_selection'](tag)[1] != pin['version']:
            raise ValueError(f'library version differs from {tag}')


def write_release_assets(output, version, targets, *, include_linux_app=False):
    archives = [qualifier['archive_path'](output, target, version) for target in targets]
    if any(not archive.is_file() for archive in archives):
        raise ValueError('release archives are incomplete')
    linux_assets = []
    if include_linux_app:
        for path in linux_app_asset_paths(output):
            if not path.is_file():
                raise ValueError(f'missing linux app asset {path.name}')
            linux_assets.append(path)
    for suffix in ('sh', 'ps1'):
        name = f'agentpack-installer.{suffix}'
        (output / name).write_bytes((SCRIPTS / name).read_bytes().replace(b'@AGENTPACK_VERSION@', version.encode('ascii')))
    checksum_files = sorted(archives) + sorted(linux_assets)
    body = ''.join(f"{release['digest'](path)}  {path.name}\n" for path in checksum_files)
    (output / 'checksums.txt').write_text(body, encoding='ascii', newline='\n')


def bundle_macos(dist, contents, version, signed):
    with tempfile.TemporaryDirectory() as directory:
        target = 'darwin/arm64'
        root = Path(directory)
        qualifier['extract_candidate'](qualifier['archive_path'](dist, target, version), target, root)
        pins = qualifier['validate_tree'](root, target, signed=signed)
        programs = contents / 'MacOS'
        resources = contents / 'Resources'
        frameworks = contents / 'Frameworks'

        programs.mkdir(parents=True, exist_ok=True)
        frameworks.mkdir(parents=True, exist_ok=True)
        shutil.copy2(root / 'ap', programs / 'ap').chmod(0o755)
        for pin in pins.values():
            source = qualifier['installed_library'](Path(), target, pin)
            destination = frameworks / source.name
            shutil.copy2(root / source, destination)
            link = resources / source
            link.parent.mkdir(parents=True, exist_ok=True)
            link.symlink_to(os.path.relpath(destination, link.parent))
        shutil.copyfile(root / 'release-manifest.json', resources / 'release-manifest.json')
        shutil.copytree(root / 'licenses/codemode', resources / 'licenses/codemode')
        # The host searches Contents after MacOS. Keep data and code in their signed bundle locations.
        for name in ('agentpack-libs', 'release-manifest.json'):
            (contents / name).symlink_to(Path('Resources') / name)


def smoke_macos_bundle(contents, version):
    install = contents / 'MacOS'
    target = qualifier['native_target']()
    resources = contents / 'Resources'
    pins = qualifier['read_pins'](resources, LIBRARIES)
    with tempfile.TemporaryDirectory() as directory:
        env = qualifier['isolated_env'](Path(directory) / 'env')
        binary = install / 'ap'
        home = Path(env['AGENTPACK_HOME'])

        def run(*args):
            return subprocess.check_output([binary, *args], env=env, cwd=home, text=True, timeout=30).strip()

        if run('--version') != 'agentpack ' + version or run('state-selfcheck') != 'ok':
            raise ValueError('bundled Rust host failed version or WAL state exchange')
        expected = [f"libap_{name} version={pin['version']} sha256={pin['sha256'][target]} abi_major={release['ABI_MAJOR']}"
                    for name, pin in pins.items()]
        if sorted(run('verify-installed').splitlines()) != sorted(expected):
            raise ValueError('bundled Rust host could not verify each library')
        run('gateway', 'sharing', 'off')
        with tempfile.TemporaryFile() as log:
            with release['running_gateway'](binary, home, env, log) as base:
                if run('gateway', 'desktop-url') != base:
                    raise ValueError('bundled gateway discovery returned an unexpected origin')
        print(f'{target} bundled host version, state, libraries, and loopback gateway verified')


def install_macos_app(source, destination, force):
    def check_destination():
        if os.path.lexists(destination) and not force:
            raise SystemExit(f'{destination} already exists. Set FORCE=1 to replace it.')

    check_destination()
    destination.parent.mkdir(parents=True, exist_ok=True)
    stage = Path(tempfile.mkdtemp(prefix='.agentpack-install-', dir=destination.parent))
    candidate = stage / 'Agentpack.app'
    previous = stage / 'previous.app'
    installed = False
    try:
        subprocess.run(['ditto', source, candidate], check=True)
        check_destination()
        if os.path.lexists(destination):
            destination.rename(previous)
        try:
            candidate.rename(destination)
        except OSError:
            if os.path.lexists(previous) and not os.path.lexists(destination):
                previous.rename(destination)
            raise
        installed = True
    finally:
        if installed or not os.path.lexists(previous):
            shutil.rmtree(stage)
        else:
            print(f'The previous bundle is saved at {previous}', file=sys.stderr)
    print(destination)


def release_notes(version, repository):
    base = f'https://github.com/{repository}/releases/download/v{version}'
    desktop = (SCRIPTS.parent / 'linux/space.microapps.agentpack.desktop').read_text(encoding='utf-8').rstrip()
    desktop = desktop.replace('Exec=agentpack-app %u', 'Exec="$HOME/.local/share/agentpack-app/agentpack-app" %u')
    return f'''## Install agentpack {version}

### macOS and Linux

```sh
curl --proto '=https' --tlsv1.2 -LsSf {base}/agentpack-installer.sh | sh
```

### Windows PowerShell

```powershell
powershell -ExecutionPolicy ByPass -c "irm {base}/agentpack-installer.ps1 | iex"
```

The installers verify the archive checksum and install in `$HOME/.local/bin` by default.

The Linux desktop app requires glibc 2.39 or newer, a Wayland session (`libwayland-client.so.0`), Vulkan (`libvulkan.so.1`) with a compatible driver, Fontconfig (`libfontconfig.so.1`), and libxkbcommon. D-Bus (`libdbus-1.so.3`) supports accessibility.

### Linux desktop app (amd64)

```sh
d=~/.local/share/agentpack-app && mkdir -p "$d" && \
curl -fLo "$d/agentpack-app" {base}/agentpack-app-linux-amd64 && \
curl -fLo "$d/libpxui.so.2" {base}/libpxui.so.2-linux-amd64 && \
chmod +x "$d/agentpack-app"
```

### Linux desktop app (arm64)

```sh
d=~/.local/share/agentpack-app && mkdir -p "$d" && \
curl -fLo "$d/agentpack-app" {base}/agentpack-app-linux-arm64 && \
curl -fLo "$d/libpxui.so.2" {base}/libpxui.so.2-linux-arm64 && \
chmod +x "$d/agentpack-app"
```

After installing either Linux pair, register `agentpack://` links for your account with `xdg-mime`.

```sh
applications_dir="${{XDG_DATA_HOME:-$HOME/.local/share}}/applications"
mkdir -p "$applications_dir" "${{XDG_CONFIG_HOME:-$HOME/.config}}" &&
cat > "$applications_dir/space.microapps.agentpack.desktop" <<EOF &&
{desktop}
EOF
xdg-mime default space.microapps.agentpack.desktop x-scheme-handler/agentpack
```

[Download Agentpack for macOS (Apple Silicon)]({base}/agentpack_{version}_darwin_arm64.dmg)
'''


def homebrew_cask(output, version, repository):
    body = ['# Generated by the Agentpack release workflow.', 'cask "agentpack" do',
            f'  version "{version}"', '']
    for system, platform_name in [('darwin', 'macos'), ('linux', 'linux')]:
        body.append(f'  on_{platform_name} do')
        if system == 'darwin':
            body.append('    depends_on arch: :arm64')
        for target in TARGETS:
            os_name, arch = target.split('/')
            if os_name != system:
                continue
            brew_arch = {'arm64': 'arm', 'amd64': 'intel'}[arch]
            archive = qualifier['archive_path'](output, target, version)
            url = f'https://github.com/{repository}/releases/download/v#{{version}}/{archive.name.replace(version, "#{version}", 1)}'
            body.extend([f'    on_{brew_arch} do', f'      sha256 "{release["digest"](archive)}"',
                         f'      url "{url}"', '    end'])
        body.append('  end')
    body.extend(['', '  name "agentpack"', '  desc "Pin and stage agent skills and plugins reproducibly"',
                 f'  homepage "https://github.com/{repository}"', '', '  binary "ap"', '', '  zap :not_required', 'end'])
    return '\n'.join(body) + '\n'


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest='command', required=True)
    fetch = commands.add_parser('fetch-libraries')
    fetch.add_argument('output', type=Path)
    build = commands.add_parser('build')
    build.add_argument('--target', choices=TARGETS, action='append')
    build.add_argument('--version', required=True)
    build.add_argument('--libraries', required=True, type=Path)
    build.add_argument('--output', required=True, type=Path)
    build.add_argument('--sign-macos', action='store_true')
    build.add_argument('--hosts', type=Path, help='package the hosts already built there, one per target (linux_amd64)')
    assemble = commands.add_parser('assemble')
    assemble.add_argument('--version', required=True)
    assemble.add_argument('output', type=Path)
    assemble.add_argument('--repository')
    dmg = commands.add_parser('bundle-macos')
    dmg.add_argument('--version', required=True)
    dmg.add_argument('dist', type=Path)
    dmg.add_argument('contents', type=Path)
    dmg.add_argument('--signed', action='store_true')
    smoke = commands.add_parser('smoke-macos-bundle')
    smoke.add_argument('--version', required=True)
    smoke.add_argument('contents', type=Path)
    install = commands.add_parser('install-macos-app')
    install.add_argument('source', type=Path)
    install.add_argument('destination', type=Path)
    install.add_argument('--force', action='store_true')
    args = parser.parse_args()
    if args.command == 'fetch-libraries':
        fetch_libraries(os.environ['RUST_LIBRARY_TAGS'], args.output)
        return
    if args.command == 'install-macos-app':
        install_macos_app(args.source, args.destination, args.force)
        return
    if not qualifier['valid_release_version'](args.version):
        parser.error('version must be a release version without the v prefix')
    if args.command == 'assemble':
        write_release_assets(args.output, args.version, TARGETS, include_linux_app=True)
        if args.repository:
            (args.output / 'release-notes.md').write_text(release_notes(args.version, args.repository),
                                                          encoding='utf-8', newline='\n')
            (args.output / 'agentpack.rb').write_text(homebrew_cask(args.output, args.version, args.repository),
                                                     encoding='utf-8', newline='\n')
        return
    if args.command == 'bundle-macos':
        bundle_macos(args.dist, args.contents, args.version, args.signed)
        return
    if args.command == 'smoke-macos-bundle':
        smoke_macos_bundle(args.contents, args.version)
        return
    targets = args.target or list(TARGETS)
    if len(set(targets)) != len(targets):
        parser.error('duplicate build target')
    inputs = {name: qualifier['independent_pin'](args.libraries / name, name) for name in sorted(LIBRARIES)}
    output = args.output.resolve()
    output.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=output) as directory:
        scratch = Path(directory)
        write_targets = []
        for target in targets:
            host = args.hosts / target.replace('/', '_') if args.hosts else qualifier['build_host'](target, args.version)
            signed = args.sign_macos and target.startswith('darwin/')
            target_dir = scratch / target.replace('/', '_')
            target_dir.mkdir()
            archive = qualifier['package_candidate'](host, args.libraries, inputs,
                                                     target, args.version, target_dir, signed)
            qualifier['validate_archive'](archive, target, inputs, signed=signed)
            write_targets.append(archive)
        for archive in write_targets:
            shutil.move(archive, output / archive.name)
    write_release_assets(output, args.version, targets)


if __name__ == '__main__':
    main()
