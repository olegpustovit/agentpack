#!/usr/bin/env python3
"""Pin Agentpack native libraries and exercise the packaged ABI."""
import ctypes
import hashlib
import json
import os
from pathlib import Path
import re
import sys
import tempfile


TARGETS = {
    "linux/amd64": ".so",
    "linux/arm64": ".so",
    "darwin/arm64": ".dylib",
    "windows/amd64": ".dll",
}
ABI_MAJOR = 1
MANIFEST = "release-manifest.json"


LIBRARIES = {
    "pm", "db", "harness_agy", "harness_claude", "harness_codex", "harness_cursor",
    "harness_grok", "harness_omp", "harness_opencode",
}


def release_selection(tag):
    match = re.fullmatch(r"lib/(pm|db|harness/[a-z]+)/v([0-9]+[.][0-9]+[.][0-9]+(?:[-+][0-9A-Za-z.+-]+)?)", tag)
    if not match:
        raise ValueError("unsupported native library release tag")
    component, version = match.groups()
    name = component.replace("/", "_")
    if name not in LIBRARIES:
        raise ValueError("unsupported native library release tag")
    return name, version


def digest(path):
    with path.open("rb") as source:
        return hashlib.file_digest(source, "sha256").hexdigest()


def asset(root, target, name):
    return root / f"libap_{name}-{target.replace('/', '_')}{TARGETS[target]}"


def pin(root, name, version, targets=TARGETS):
    manifest = {
        "abi_major": ABI_MAJOR,
        "libraries": [{
            "name": name,
            "version": version,
            "sha256": {target: digest(asset(root, target, name)) for target in targets},
        }],
    }
    (root / MANIFEST).write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")


def smoke_library(path, target, name):
    library = ctypes.CDLL(str(path.resolve()))
    prefix = "libap_" if name.startswith("harness_") else "ap_"
    abi = getattr(library, f"{prefix}{name}_abi")

    class ABI(ctypes.Structure):
        _fields_ = [("size", ctypes.c_uint32), ("major", ctypes.c_uint16),
                    ("minor", ctypes.c_uint16), ("caps", ctypes.c_uint64)]

    class Buffer(ctypes.Structure):
        _fields_ = [("ptr", ctypes.c_void_p), ("length", ctypes.c_size_t)]

    abi.argtypes = [ctypes.POINTER(ABI)]
    info = ABI()
    if abi(ctypes.byref(info)) or info.size != ctypes.sizeof(info) or info.major != ABI_MAJOR:
        raise ValueError(f"packaged {name} ABI mismatch: {target}")
    open_handle, call, free, close = (
        getattr(library, f"{prefix}{name}_{symbol}") for symbol in ("open", "call", "free", "close")
    )
    open_handle.argtypes = [ctypes.POINTER(ctypes.c_void_p)]
    call.argtypes = [ctypes.c_void_p, ctypes.c_uint32, ctypes.POINTER(Buffer),
                     ctypes.c_size_t, ctypes.POINTER(Buffer), ctypes.c_size_t]
    free.argtypes = [Buffer]
    free.restype = None
    close.argtypes = [ctypes.c_void_p]
    close.restype = None
    handle = ctypes.c_void_p()
    if open_handle(ctypes.byref(handle)) or not handle:
        raise ValueError(f"could not open packaged {name}: {target}")

    def invoke(op, *data, outputs=1, expected_status=0):
        payloads = [ctypes.create_string_buffer(value) for value in data]
        inputs = (Buffer * len(data))(*(
            Buffer(ctypes.addressof(payload), len(value)) for payload, value in zip(payloads, data)
        )) if data else None
        result = (Buffer * outputs)()
        status = call(handle, op, inputs, len(data), result, outputs)
        try:
            if status != expected_status:
                raise ValueError(f"packaged {name} operation {op} returned {status}, expected {expected_status}: {target}")
            return [ctypes.string_at(out.ptr, out.length) if out.ptr else b"" for out in result]
        finally:
            for out in result:
                if out.ptr:
                    free(out)

    try:
        if name == "pm":
            with tempfile.TemporaryDirectory() as directory:
                result, = invoke(1, directory.encode())
                expected = b"sha256-tree-v2:" + hashlib.sha256(b"").hexdigest().encode()
                if result != expected:
                    raise ValueError(f"packaged PM returned an incorrect digest: {target}")
                invoke(3, directory.encode(), expected, outputs=0)
                (Path(directory) / 'changed').write_bytes(b'changed')
                invoke(3, directory.encode(), expected, outputs=0, expected_status=3)
        elif name == "db":
            invoke(1, b":memory:")
            rows, error = invoke(2, b"SELECT 1", outputs=2)
            if not rows or error:
                raise ValueError(f"packaged DB returned no rows: {target}")
        else:
            result, = invoke(1)
            if not result:
                raise ValueError(f"packaged {name} returned no harness data: {target}")
    finally:
        close(handle)
    print(f'{target} {name} sha256={digest(path)} ABI={info.major}.{info.minor} caps={info.caps:#x}')


if __name__ == "__main__":
    match sys.argv[1:]:
        case ["pin", root, tag]:
            pin(Path(root), *release_selection(tag))
        case ["select", tag]:
            name, version = release_selection(tag)
            print(f"library={name}\nversion={version}")
        case ["smoke-asset", root, target, tag]:
            name, _ = release_selection(tag)
            smoke_library(asset(Path(root), target, name), target, name)
        case _:
            sys.exit("usage: release-native.py select TAG | pin ASSETS TAG | smoke-asset ASSETS TARGET TAG")
