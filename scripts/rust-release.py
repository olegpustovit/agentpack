#!/usr/bin/env python3
"""Assemble a Go-free Agentpack release from independently pinned libraries."""
import argparse
import json
import os
from pathlib import Path
import re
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
    output.mkdir(parents=True, exist_ok=True)
    for suffix in ('sh', 'ps1'):
        name = f'agentpack-installer.{suffix}'
        (output / name).write_bytes((SCRIPTS / name).read_bytes().replace(b'@AGENTPACK_VERSION@', version.encode('ascii')))
    body = ''.join(f"{release['digest'](archive)}  {archive.name}\n" for archive in sorted(archives))
    (output / 'checksums.txt').write_text(body, encoding='ascii', newline='\n')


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
    args = parser.parse_args()
    if args.command == 'fetch-libraries':
        fetch_libraries(os.environ['RUST_LIBRARY_TAGS'], args.output)
        return
    if not re.fullmatch(r'[0-9]+[.][0-9]+[.][0-9]+(?:[-+][0-9A-Za-z.+-]+)?', args.version):
        parser.error('version must be a release version without the v prefix')
    if args.command == 'assemble':
        write_release_assets(args.output, args.version, TARGETS)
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
