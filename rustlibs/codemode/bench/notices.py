#!/usr/bin/env python3
"""Collect notices for a target-specific Code Mode qualification library."""

import argparse
import hashlib
import json
import shutil
import struct
import subprocess
import tempfile
from pathlib import Path


ROOT = Path(__file__).resolve().parents[3]
MANIFEST = ROOT / "rustlibs/codemode/runtime/Cargo.toml"
GUEST = ROOT / "rustlibs/codemode/guest/qjs-ng.wasm"
WINDOWS = "x86_64-pc-windows-msvc"
TARGETS = {
    "x86_64-unknown-linux-gnu": ("ELF", "shared object", "x86-64"),
    "aarch64-unknown-linux-gnu": ("ELF", "shared object", "aarch64"),
    "x86_64-apple-darwin": ("Mach-O", "shared library", "x86_64"),
    "aarch64-apple-darwin": ("Mach-O", "shared library", "arm64"),
    WINDOWS: (),
}
GUEST_NOTICES = {"LICENSE", "LICENSE.quickjs-ng", "LICENSE.wasi-libc", "LICENSE.compiler-rt"}
WASMTIME_REVISION = "4a166e807614dfd4fd21a7deff9b53983e1b7651"
WASMTIME_LICENSE_HASH = "268872b9816f90fd8e85db5a28d33f8150ebb8dd016653fb39ef1f94f2686bc5"
WASMTIME_LICENSE = f"https://github.com/bytecodealliance/wasmtime/blob/{WASMTIME_REVISION}/LICENSE"
ROOT_LICENSE_CRATES = {
    "cranelift-bitset",
    "pulley-interpreter",
    "wasmtime-internal-component-util",
    "wasmtime-internal-core",
    "wasmtime-internal-jit-icache-coherence",
    "wasmtime-wasi-io",
}


def command(*args):
    return subprocess.check_output(args, cwd=ROOT, encoding="utf-8").strip()


def digest(path):
    with path.open("rb") as file:
        return hashlib.file_digest(file, "sha256").hexdigest()


def packages_for(target, manifest):
    args = ("--locked", "--manifest-path", str(manifest))
    metadata = json.loads(command(
        "cargo", "metadata", *args, "--format-version", "1", "--filter-platform", target,
    ))
    packages = {(p["name"], f"v{p['version']}"): p for p in metadata["packages"]}
    tree = command(
        "cargo", "tree", *args, "--target", target, "-e", "normal,no-proc-macro", "--prefix", "none",
    )
    runtime_packages = {tuple(line.split()[:2]) for line in tree.splitlines()}
    return [packages[key] for key in sorted(runtime_packages) if packages[key]["source"]]


def notice_sources(package, upstream):
    source = Path(package["manifest_path"]).parent
    paths = {
        path for path in source.iterdir()
        if path.is_file() and path.name.lower().startswith(("license", "copying", "notice", "copyright", "authors"))
    }
    if package["license_file"]:
        paths.add(source / package["license_file"])
    if not package["license"] and not package["license_file"]:
        raise ValueError(f"missing license metadata for {package['name']}")
    if paths:
        return [(str(path.relative_to(source)), path) for path in sorted(paths)]
    revision = json.loads((source / ".cargo_vcs_info.json").read_text())["git"]["sha1"]
    if (
        package["name"] not in ROOT_LICENSE_CRATES
        or revision != WASMTIME_REVISION
        or digest(upstream) != WASMTIME_LICENSE_HASH
    ):
        raise ValueError(f"missing verified notice for {package['name']}")
    return [(WASMTIME_LICENSE, upstream)]


def windows_x64_dll(library):
    with library.open("rb") as source:
        dos = source.read(64)
        if len(dos) != 64 or dos[:2] != b"MZ":
            return False
        source.seek(struct.unpack_from("<I", dos, 60)[0])
        pe = source.read(26)
    if len(pe) != 26 or pe[:4] != b"PE\0\0":
        return False
    machine, optional_size, flags, magic = struct.unpack_from("<H14xHHH", pe, 4)
    return machine == 0x8664 and optional_size >= 112 and flags & 0x2002 == 0x2002 and magic == 0x20B


def collect(target, library, output, manifest=MANIFEST):
    if target == WINDOWS:
        matches = windows_x64_dll(library)
    else:
        description = command("file", "-b", str(library))
        matches = all(token in description for token in TARGETS[target])
    if not matches:
        raise ValueError(f"{library.name} does not match {target}")
    packages = packages_for(target, manifest)
    wasmtime = next(package for package in packages if package["name"] == "wasmtime")
    upstream = Path(wasmtime["manifest_path"]).with_name("LICENSE")
    texts, inventory = {}, []
    for package in packages:
        name = f"{package['name']} {package['version']}"
        notices = []
        for origin, path in notice_sources(package, upstream):
            sha256 = digest(path)
            if sha256 not in texts:
                texts[sha256] = (path.read_bytes(), [])
            texts[sha256][1].append(f"{name} / {origin}")
            notices.append({"source": origin, "sha256": sha256})
        inventory.append({
            "package": name,
            "license": package["license"],
            "registry": package["source"],
            "notices": notices,
        })

    rust = Path(command("rustc", "--print", "sysroot")) / "share/doc/rust"
    copyright = rust / "COPYRIGHT-library.html"
    guest_notices = sorted(GUEST.parent.glob("LICENSE*"))
    if not copyright.is_file() or not GUEST_NOTICES.issubset(path.name for path in guest_notices):
        raise ValueError("missing Rust standard-library or QuickJS guest notices")
    output.mkdir(parents=True, exist_ok=False)
    report = output / "THIRD_PARTY_NOTICES.txt"
    with report.open("wb") as file:
        file.write(f"Code Mode AOT qualification for {target}\n\n".encode())
        file.write(b"QuickJS guest notices: qjs/\nRust distribution library notices: rust/COPYRIGHT-library.html\n\n")
        for sha256, (body, names) in sorted(texts.items()):
            file.write((f"SHA-256 {sha256}\n" + "\n".join(names) + "\n\n").encode())
            file.write(body + b"\n\n")
    (output / "qjs").mkdir()
    for path in guest_notices:
        shutil.copyfile(path, output / "qjs" / path.name)
    shutil.copytree(rust / "licenses", output / "rust/licenses")
    shutil.copyfile(copyright, output / "rust" / copyright.name)
    shutil.copyfile(ROOT / "LICENSE", output / "agentpack-LICENSE.txt")
    files = {path.relative_to(output).as_posix(): digest(path) for path in sorted(output.rglob("*")) if path.is_file()}
    data = {
        "target": target,
        "library": {"name": library.name, "sha256": digest(library)},
        "rustc": command("rustc", "--version"),
        "cargo_lock_sha256": digest(manifest.with_name("Cargo.lock")),
        "guest_sha256": digest(GUEST),
        "runtime_packages": inventory,
        "notice_files": files,
    }
    (output / "notice-manifest.json").write_text(json.dumps(data, indent=2) + "\n", encoding="utf-8")
    print(f"{target}: {len(inventory)} runtime crates, {len(texts)} distinct notice texts, {data['library']['sha256']}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("target", choices=TARGETS)
    parser.add_argument("library", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument('--zip', action='store_true')
    args = parser.parse_args()
    library = args.library.resolve(strict=True)
    if args.zip:
        with tempfile.TemporaryDirectory() as work:
            output = Path(work) / 'notices'
            collect(args.target, library, output)
            shutil.make_archive(str(args.output), 'zip', output)
    else:
        collect(args.target, library, args.output)
