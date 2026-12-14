#!/usr/bin/env python3
"""Pin the five PM builds, stage archives, and smoke the packaged ABI."""
import ctypes
import hashlib
import json
from pathlib import Path
import shutil
import sys
import tempfile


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


def smoke(root, target):
    path = library_path(root, target)
    if digest(path) != checksums(root)[target]:
        raise ValueError(f"packaged PM hash mismatch: {target}")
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


if __name__ == "__main__":
    match sys.argv[1:]:
        case ["pin", root]:
            pin(Path(root))
        case ["stage", root, output]:
            stage(Path(root), Path(output))
        case ["smoke", root, target]:
            smoke(Path(root), target)
        case _:
            sys.exit("usage: release-pm.py pin ASSETS | stage ASSETS OUTPUT | smoke ROOT TARGET")
