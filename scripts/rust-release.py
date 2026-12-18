#!/usr/bin/env python3
"""Assemble a Go-free Agentpack release from independently pinned libraries."""
import argparse
import json
import os
from pathlib import Path
import runpy
import shutil
import subprocess
import tempfile


SCRIPTS = Path(__file__).resolve().parent
qualifier = runpy.run_path(str(SCRIPTS / 'qualify-rust-host.py'))
release = qualifier['release']
TARGETS = release['TARGETS']
LIBRARIES = release['LIBRARIES']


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
        download = ['gh', 'release', 'download', tag, '--pattern', f'libap_{name}-*', '--pattern',
                    'release-manifest.json', '--dir', destination / name]
        if name == 'codemode':
            download.extend(['--pattern', 'codemode-notices-*.zip'])
        subprocess.run(download, check=True)
        pin = qualifier['independent_pin'](destination / name, name)
        if release['release_selection'](tag)[1] != pin['version']:
            raise ValueError(f'library version differs from {tag}')


def write_release_assets(output, version, targets):
    archives = [qualifier['archive_path'](output, target, version) for target in targets]
    if any(not archive.is_file() for archive in archives):
        raise ValueError('release archives are incomplete')
    for suffix in ('sh', 'ps1'):
        name = f'agentpack-installer.{suffix}'
        (output / name).write_bytes((SCRIPTS / name).read_bytes().replace(b'@AGENTPACK_VERSION@', version.encode('ascii')))
    body = ''.join(f"{release['digest'](archive)}  {archive.name}\n" for archive in sorted(archives))
    (output / 'checksums.txt').write_text(body, encoding='ascii', newline='\n')


def bundle_macos(dist, contents, version, signed):
    with tempfile.TemporaryDirectory() as directory:
        roots = {}
        for arch in ('amd64', 'arm64'):
            target = f'darwin/{arch}'
            root = Path(directory) / arch
            qualifier['extract_candidate'](qualifier['archive_path'](dist, target, version), target, root)
            roots[arch] = root
        intel, arm = roots.values()
        pins, ui = qualifier['validate_tree'](arm, 'darwin/arm64', signed=signed)
        qualifier['validate_tree'](intel, 'darwin/amd64', inputs=pins, signed=signed)
        release['verify_ui'](intel, ui.name)
        programs = contents / 'MacOS'
        resources = contents / 'Resources'
        frameworks = contents / 'Frameworks'

        def combine(source, destination):
            destination.parent.mkdir(parents=True, exist_ok=True)
            for arch, native in [('amd64', 'x86_64'), ('arm64', 'arm64')]:
                subprocess.run(['xcrun', 'lipo', roots[arch] / source, '-verify_arch', native], check=True)
            subprocess.run(['xcrun', 'lipo', '-create', intel / source, arm / source, '-output', destination], check=True)
            if signed:
                subprocess.run(['bash', SCRIPTS / 'sign-macos-library.sh', destination], check=True)
                qualifier['verify_macos_signature'](destination)

        combine(Path('ap'), programs / 'ap')
        (programs / 'ap').chmod(0o755)
        for pin in pins.values():
            source = qualifier['installed_library'](Path(), 'darwin/arm64', pin)
            destination = frameworks / source.name
            combine(source, destination)
            link = resources / source
            link.parent.mkdir(parents=True, exist_ok=True)
            link.symlink_to(os.path.relpath(destination, link.parent))
            for arch in roots:
                pin['sha256'][f'darwin/{arch}'] = release['digest'](destination)
        (resources / 'release-manifest.json').write_text(
            json.dumps({'abi_major': release['ABI_MAJOR'], 'libraries': list(pins.values())}, indent=2) + '\n',
            encoding='utf-8', newline='\n')
        release['copy_pinned_ui'](arm, ui.name, resources)
        shutil.copytree(arm / 'licenses/codemode', resources / 'licenses/codemode')
        # The host searches Contents after MacOS. Keep data and code in their signed bundle locations.
        for name in ('agentpack-libs', 'release-manifest.json', 'ui.current', 'ui'):
            (contents / name).symlink_to(Path('Resources') / name)


def smoke_macos_bundle(contents, version):
    install = contents / 'MacOS'
    target = qualifier['native_target']()
    resources = contents / 'Resources'
    bundle = release['verify_ui'](resources)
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
            release['smoke_gateway_ui'](binary, home, env, bundle, log)


def release_notes(version, repository):
    base = f'https://github.com/{repository}/releases/download/v{version}'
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

[Download Agentpack for macOS (Intel and Apple silicon)]({base}/agentpack_{version}_darwin_universal.dmg)
'''


def homebrew_cask(output, version, repository):
    body = ['# Generated by the Agentpack release workflow.', 'cask "agentpack" do',
            f'  version "{version}"', '']
    for system, platform_name in [('darwin', 'macos'), ('linux', 'linux')]:
        body.append(f'  on_{platform_name} do')
        for arch, brew_arch in [('arm64', 'arm'), ('amd64', 'intel')]:
            archive = qualifier['archive_path'](output, f'{system}/{arch}', version)
            url = f'https://github.com/{repository}/releases/download/v#{{version}}/agentpack_#{{version}}_{system}_{arch}.tar.gz'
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
    build.add_argument('--ui', required=True, type=Path)
    build.add_argument('--libraries', required=True, type=Path)
    build.add_argument('--output', required=True, type=Path)
    build.add_argument('--sign-macos', action='store_true')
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
    args = parser.parse_args()
    if args.command == 'fetch-libraries':
        fetch_libraries(os.environ['RUST_LIBRARY_TAGS'], args.output)
        return
    if not qualifier['valid_release_version'](args.version):
        parser.error('version must be a release version without the v prefix')
    if args.command == 'assemble':
        write_release_assets(args.output, args.version, TARGETS)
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
    ui_sha = release['read_ui_release_pin'](SCRIPTS / 'release-ui-pin.json')[1]
    release['verify_ui'](args.ui, ui_sha)
    output = args.output.resolve()
    output.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=output) as directory:
        scratch = Path(directory)
        write_targets = []
        for target in targets:
            host = qualifier['build_host'](target, args.version)
            signed = args.sign_macos and target.startswith('darwin/')
            target_dir = scratch / target.replace('/', '_')
            target_dir.mkdir()
            archive = qualifier['package_candidate'](host, args.ui, args.libraries, inputs,
                                                     target, args.version, target_dir, signed)
            qualifier['validate_archive'](archive, target, inputs, signed=signed)
            write_targets.append(archive)
        for archive in write_targets:
            shutil.move(archive, output / archive.name)
    write_release_assets(output, args.version, targets)


if __name__ == '__main__':
    main()
