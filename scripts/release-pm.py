#!/usr/bin/env python3
"""Pin the five PM builds, stage archives, and smoke the packaged ABI."""
import ctypes
import hashlib
import json
from pathlib import Path
import re
import shutil
import sys
import tarfile
import tempfile
import zipfile


TARGETS = {
    "linux/amd64": "libap_pm.so",
    "linux/arm64": "libap_pm.so",
    "darwin/amd64": "libap_pm.dylib",
    "darwin/arm64": "libap_pm.dylib",
    "windows/amd64": "libap_pm.dll",
}
ABI_MAJOR = 1
VERSION = Path(__file__).with_name("release-pm-version").read_text().strip()
MANIFEST = "release-manifest.json"


def digest(path):
    with path.open("rb") as source:
        return hashlib.file_digest(source, "sha256").hexdigest()


def asset(root, target):
    library = Path(TARGETS[target])
    return root / f"{library.stem}-{target.replace('/', '_')}{library.suffix}"


def pin(root):
    manifest = {
        "abi_major": ABI_MAJOR,
        "libraries": [{
            "name": "pm",
            "version": VERSION,
            "sha256": {target: digest(asset(root, target)) for target in TARGETS},
        }],
    }
    (root / MANIFEST).write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")


def checksums(root):
    manifest = json.loads((root / MANIFEST).read_text(encoding="utf-8"))
    library, = manifest["libraries"]
    if manifest["abi_major"] != ABI_MAJOR or library["name"] != "pm" or library["version"] != VERSION:
        raise ValueError("PM release pin has an incompatible ABI, name, or version")
    return library["sha256"]


def library_path(root, target):
    return root / "agentpack-libs" / "pm" / VERSION / TARGETS[target]


def stage(root, output):
    hashes = checksums(root)
    for target in TARGETS:
        source = asset(root, target)
        if digest(source) != hashes[target]:
            raise ValueError(f"PM release hash mismatch: {target}")
        destination = library_path(output / target.replace("/", "_"), target)
        destination.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(source, destination)
    shutil.copyfile(root / MANIFEST, output / MANIFEST)


def verified_library(root, target):
    path = library_path(root, target)
    if digest(path) != checksums(root)[target]:
        raise ValueError(f"packaged PM hash mismatch: {target}")
    return path


def smoke(root, target):
    smoke_library(verified_library(root, target), target)


def smoke_library(path, target):
    pm = ctypes.CDLL(str(path.resolve()))

    class ABI(ctypes.Structure):
        _fields_ = [("size", ctypes.c_uint32), ("major", ctypes.c_uint16),
                    ("minor", ctypes.c_uint16), ("caps", ctypes.c_uint64)]

    class Buffer(ctypes.Structure):
        _fields_ = [("ptr", ctypes.c_void_p), ("length", ctypes.c_size_t)]

    pm.ap_pm_abi.argtypes = [ctypes.POINTER(ABI)]
    pm.ap_pm_open.argtypes = [ctypes.POINTER(ctypes.c_void_p)]
    pm.ap_pm_call.argtypes = [ctypes.c_void_p, ctypes.c_uint32, ctypes.POINTER(Buffer),
                             ctypes.c_size_t, ctypes.POINTER(Buffer), ctypes.c_size_t]
    pm.ap_pm_free.argtypes = [Buffer]
    pm.ap_pm_free.restype = None
    pm.ap_pm_close.argtypes = [ctypes.c_void_p]
    pm.ap_pm_close.restype = None
    abi = ABI()
    if pm.ap_pm_abi(ctypes.byref(abi)) or abi.size != ctypes.sizeof(abi) or abi.major != ABI_MAJOR:
        raise ValueError(f"packaged PM ABI mismatch: {target}")
    handle = ctypes.c_void_p()
    if pm.ap_pm_open(ctypes.byref(handle)) or not handle:
        raise ValueError(f"could not open packaged PM: {target}")
    try:
        with tempfile.TemporaryDirectory() as directory:
            name = ctypes.create_string_buffer(directory.encode())
            inputs = Buffer(ctypes.addressof(name), len(name) - 1)
            result = Buffer()
            if pm.ap_pm_call(handle, 1, ctypes.byref(inputs), 1, ctypes.byref(result), 1):
                raise ValueError(f"packaged PM digest failed: {target}")
            try:
                expected = b"sha256-tree-v2:" + hashlib.sha256(b"").hexdigest().encode()
                if ctypes.string_at(result.ptr, result.length) != expected:
                    raise ValueError(f"packaged PM returned an incorrect digest: {target}")
            finally:
                pm.ap_pm_free(result)
    finally:
        pm.ap_pm_close(handle)


def extract(dist, output, target):
    extension = 'zip' if target.startswith('windows/') else 'tar.gz'
    archive, = dist.glob(f"agentpack_*_{target.replace('/', '_')}.{extension}")
    with (zipfile.ZipFile(archive) if extension == 'zip' else tarfile.open(archive)) as package:
        if extension == 'zip':
            package.extractall(output)
        else:
            package.extractall(output, filter='data')
    verified_library(output, target)
    verify_ui(output)


def verify_ui(root):
    expected = (root / 'ui.current').read_text(encoding='ascii').strip()
    if not re.fullmatch('[0-9a-f]{64}', expected):
        raise ValueError('invalid packaged UI pointer')
    bundle = root / 'ui' / expected
    if not (bundle / 'index.html').is_file():
        raise ValueError('missing packaged UI index')
    names = {path.relative_to(bundle).as_posix() for path in bundle.rglob('*') if path.is_file()}
    compressed = {name + '.gz' for name in names if re.fullmatch(r'assets/.*[.](js|css|svg)', name)}
    sha = hashlib.sha256()
    for name in sorted(names - compressed, key=lambda value: value.encode('utf-16-be')):
        if name.endswith(('.map', '.map.gz')):
            raise ValueError(f'packaged UI contains a source map: {name}')
        for entry in (name, name + '.gz') if name + '.gz' in compressed else (name,):
            body = (bundle / entry).read_bytes()
            sha.update(entry.encode() + bytes(1) + str(len(body)).encode() + bytes(1))
            sha.update(body)
    if sha.hexdigest() != expected:
        raise ValueError('packaged UI content does not match ui.current')


def pin_macos_bundle(root):
    manifest_path = root / MANIFEST
    manifest = json.loads(manifest_path.read_text(encoding='utf-8'))
    signed_hash = digest(library_path(root, 'darwin/arm64'))
    manifest['libraries'][0]['sha256'] = dict.fromkeys(('darwin/amd64', 'darwin/arm64'), signed_hash)
    manifest_path.write_text(json.dumps(manifest, indent=2) + "\n", encoding='utf-8')


if __name__ == "__main__":
    match sys.argv[1:]:
        case ["pin", root]:
            pin(Path(root))
        case ["stage", root, output]:
            stage(Path(root), Path(output))
        case ["smoke", root, target]:
            smoke(Path(root), target)
        case ["extract" | "archive" as mode, dist, output, target]:
            extract(Path(dist), Path(output), target)
            if mode == "archive":
                smoke(Path(output), target)
        case ["smoke-asset", root, target]:
            smoke_library(asset(Path(root), target), target)
        case ["pin-macos-bundle", root]:
            pin_macos_bundle(Path(root))
        case _:
            sys.exit("usage: release-pm.py pin ASSETS | stage ASSETS OUTPUT | smoke ROOT TARGET | extract DIST ROOT TARGET | archive DIST ROOT TARGET | smoke-asset ASSETS TARGET | pin-macos-bundle ROOT")
