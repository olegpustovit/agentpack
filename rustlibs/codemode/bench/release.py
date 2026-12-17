#!/usr/bin/env python3
"""Build, qualify and assemble a local libap_codemode candidate."""

import argparse
import json
import os
from pathlib import Path
import re
import runpy
import shutil
import subprocess
import tempfile
import tomllib

import notices


ROOT = notices.ROOT
BENCH = Path(__file__).resolve().parent
RUNTIME = notices.MANIFEST
PRODUCER = BENCH.parent / "qualification" / "Cargo.toml"
VERSION = tomllib.loads(RUNTIME.read_text())["package"]["version"]
TOOLCHAIN = tomllib.loads((ROOT / "rustlibs/rust-toolchain.toml").read_text())["toolchain"]["channel"]
NATIVE = runpy.run_path(str(ROOT / "scripts/release-native.py"))
TARGETS = {
    "linux/amd64": "x86_64-unknown-linux-gnu",
    "linux/arm64": "aarch64-unknown-linux-gnu",
    "darwin/amd64": "x86_64-apple-darwin",
    "darwin/arm64": "aarch64-apple-darwin",
    "windows/amd64": notices.WINDOWS,
}
NAME = "codemode"
MANIFEST = NATIVE["MANIFEST"]
CHECKSUMS = "checksums.txt"
AOT = ("qjs.cwasm", "wasi_wait.cwasm")
COMPILER_CRATES = {"cranelift-codegen", "wasmtime-internal-cranelift", "wasmtime-internal-winch", "winch-codegen", "wat"}
ALLOCATION_TEST = "tests::allocations::warm_allocations"
RUST_TESTS = (
    ALLOCATION_TEST,
    "bridge::synthetic_prelude_and_out_of_order_replies",
    "tests::cancellation_is_cell_local",
    "tests::fresh_guest_and_memory_cap",
    "tests::store_limit_applies_without_module_maximum",
    "wasi_wait::tests::cancel_during_preview1_wait",
)
GO_TESTS = (
    "TestAOTLibraryABI",
    "TestAOTGuestReentrantExport",
    "TestCodeCellLinearMemoryLimit",
    "TestCodeCellHardMemoryLimit",
    "TestCodeModeSandboxGlobals",
    "TestCodeToolDispatchRequiresEnabledChat",
    "TestCodeCellTimersAndExit",
    "TestCodeCellTerminationCancelsNestedTool",
    "TestTerminateStopsCell",
    "TestConcurrentCodeCellsKeepGuestAndToolsSeparate",
    "TestWaitCellRejectsOtherChats",
)


def output(*args, env=None):
    return subprocess.check_output(args, cwd=ROOT, env=env, encoding="utf-8").strip()


def json_read(path):
    return json.loads(path.read_text(encoding="utf-8"))


def json_write(path, data):
    path.write_text(json.dumps(data, indent=2) + "\n", encoding="utf-8")


def file_hashes(directory):
    result = {}
    for path in sorted(directory.rglob("*")):
        if path.is_symlink() or path.is_junction() or not (path.is_dir() or path.is_file()):
            raise ValueError(f"unsupported package entry: {path}")
        if path.is_file():
            result[path.relative_to(directory).as_posix()] = NATIVE["digest"](path)
    return result


def sums(hashes):
    return "".join(f"{sha256}  {name}\n" for name, sha256 in sorted(hashes.items()))


def build_inputs():
    return {path.relative_to(ROOT).as_posix(): NATIVE["digest"](path) for path in (
        ROOT / "third_party/qjs/qjs-ng.wasm", PRODUCER.with_name("Cargo.lock"),
        PRODUCER, PRODUCER.parent / "src/precompile.rs", PRODUCER.parent / "src/engine_config.rs",
        PRODUCER.parent / "src/wasi_wait.wat", RUNTIME.with_name("Cargo.lock"), RUNTIME,
        RUNTIME.with_name("build.rs"),
    )}


def host_target(target):
    actual = output("go", "env", "GOHOSTOS") + "/" + output("go", "env", "GOHOSTARCH")
    if actual != target:
        raise ValueError(f"{target} needs its native fixture runner, found {actual}")


def assets(directory, target):
    extension = ".exe" if target.startswith("windows/") else ""
    return [NATIVE["asset"](directory, target, NAME), directory / ("native.test" + extension),
            directory / ("mcp.test" + extension)]


def asset_hashes(directory, target):
    return {path.name: NATIVE["digest"](path) for path in assets(directory, target)}


def check_native_build(build):
    packages = {package.split()[0] for package in build["runtime_build_packages"]}
    if not {"ap_codemode_runtime", "wasmtime", "wasmtime-wasi"} <= packages or packages & COMPILER_CRATES:
        raise ValueError("unexpected runtime build dependencies")
    if build["cargo"].split()[1] != TOOLCHAIN:
        raise ValueError("incorrect Cargo toolchain")
    target = build["target"]
    go_version = re.search(r"^go (\S+)$", (ROOT / "go.mod").read_text(), re.MULTILINE)[1]
    if build["go"] != f"go version go{go_version} {target}":
        raise ValueError("qualification requires the pinned native Go toolchain")
    if target == "windows/amd64":
        if not build["msvc_toolset"] or not build["windows_sdk"]:
            raise ValueError("missing Windows MSVC build provenance")
    elif (build["rust_host"] != TARGETS[target] or not build["macos_sdk"] or not build["macos_version"]
          or not re.fullmatch("[0-9a-f]{64}", build["aot_producer_sha256"])):
        raise ValueError("missing macOS build provenance")


def prepare(target, work, cache):
    host_target(target)
    if output("git", "status", "--porcelain"):
        raise ValueError("prepare from a clean qualification checkout")
    commit = output("git", "rev-parse", "HEAD")
    inputs = build_inputs()
    rustc = output("rustc", "--version")
    if rustc.split()[1] != TOOLCHAIN:
        raise ValueError(f"run prepare with rustup run {TOOLCHAIN} python3")
    triple = TARGETS[target]
    go = output("go", "version")
    is_linux = target.startswith("linux/")
    if not is_linux and f"host: {triple}" not in output("rustc", "-vV").splitlines():
        raise ValueError(f"qualification requires native Rust for {triple}")
    work.mkdir()
    args = ("--locked", "--release", "--target-dir", str(cache),
            "-j", "2", "--message-format", "json-render-diagnostics")

    def cargo(subcommand, manifest, *options, env=None):
        records = output("cargo", subcommand, "--manifest-path", str(manifest), *args, *options, env=env)
        return [json.loads(line) for line in records.splitlines()]

    producer, = (Path(record["executable"]) for record in cargo("build", PRODUCER, "--bin", "ap_codemode_precompile")
                 if record["reason"] == "compiler-artifact" and record["target"]["name"] == "ap_codemode_precompile")
    producer_hash = NATIVE["digest"](producer)
    out = work / "prepared"
    out.mkdir()
    subprocess.run((str(producer), triple, str(out)), cwd=ROOT, check=True)
    aot = {name: NATIVE["digest"](out / name) for name in AOT}
    env = os.environ | {"AP_CODEMODE_AOT_DIR": str(out)}
    # Use the product's glibc floor for the library and run the test executable on the native runner.
    build_target = triple + ".2.17" if is_linux else triple
    subcommand = "zigbuild" if is_linux else "build"
    library, rust_test, go_test = assets(work, target)
    lib_name = ("ap_codemode" if target.startswith("windows/") else "libap_codemode") + library.suffix
    cargo(subcommand, RUNTIME, "--lib", "--target", build_target, env=env)
    shutil.copyfile(cache / triple / "release" / lib_name, library)
    test, = (Path(record["executable"]) for record in cargo("test", RUNTIME, "--no-run", "--lib", "--target", triple, env=env)
             if record["reason"] == "compiler-artifact" and record["target"]["name"] == "ap_codemode"
             and record["profile"]["test"])
    shutil.copy2(test, rust_test)
    subprocess.run(("go", "test", "-p", "2", "-c", "-tags", "codemode_aot", "-o", str(go_test),
                    "./internal/gateway/mcp"), cwd=ROOT, env=os.environ | {"CGO_ENABLED": "0"}, check=True)
    if producer_hash != NATIVE["digest"](producer) or aot != {name: NATIVE["digest"](out / name) for name in AOT}:
        raise ValueError("AOT inputs changed during build")
    if inputs != build_inputs() or output("git", "rev-parse", "HEAD") != commit or output("git", "status", "--porcelain"):
        raise ValueError("source changed during build")
    build = {
        "version": VERSION, "target": target, "source_commit": commit,
        "rustc": rustc, "go": go, "inputs": inputs, "aot_sha256": aot,
    }
    if not is_linux:
        tree = output("cargo", "tree", "--locked", "--manifest-path", str(RUNTIME), "--target", triple,
                      "-e", "normal,build", "--prefix", "none", "--format", "{p}", "--color", "never")
        build.update(
            cargo=output("cargo", "--version"),
            runner_image=os.environ.get("ImageOS", ""), runner_image_version=os.environ.get("ImageVersion", ""),
            runtime_build_packages=sorted({" ".join(line.split()[:2]) for line in tree.splitlines()}),
        )
        if target == "windows/amd64":
            build.update(msvc_toolset=os.environ.get("VCToolsVersion", ""),
                         windows_sdk=os.environ.get("WindowsSDKVersion", "").rstrip("\\/"))
        else:
            build.update(aot_producer_sha256=producer_hash, rust_host=triple,
                         macos_sdk=output("xcrun", "--sdk", "macosx", "--show-sdk-version"),
                         macos_version=output("sw_vers", "-productVersion"))
        check_native_build(build)
    json_write(work / "build.json", build)
    (work / "UNSIGNED-SHA256SUMS").write_text(sums(asset_hashes(work, target)), encoding="ascii")


def check_fixtures(log):
    lines = set(log.splitlines())
    for test in RUST_TESTS:
        if f"test {test} ... ok" not in lines:
            raise ValueError(f"missing Rust fixture result: {test}")
    check_broker(lines)


def check_broker(lines):
    for test in GO_TESTS:
        if not any(line.startswith(f"--- PASS: {test} (") for line in lines):
            raise ValueError(f"missing broker fixture result: {test}")


def check_macos_signatures(log, target, hashes):
    arch = {"darwin/amd64": "x86_64", "darwin/arm64": "arm64"}[target]
    records = {line for line in log.splitlines() if line.startswith("Hardened Runtime ")}
    if records != {f"Hardened Runtime {arch} {sha256} {name}" for name, sha256 in hashes.items()}:
        raise ValueError(f"missing macOS signature evidence: {target}")


def run_fixture(report, *args, timeout, env=None):
    result = subprocess.run(args, cwd=ROOT, timeout=timeout, env=env, encoding="utf-8",
                            errors="replace", stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    with report.open("a", encoding="utf-8") as log:
        log.write(result.stdout)
    print(result.stdout, end="")
    result.check_returncode()


def qualify(target, work):
    host_target(target)
    before = asset_hashes(work, target)
    library, rust_test, go_test = assets(work, target)
    signed = target.startswith("darwin/")
    sums_file = work / ("SIGNED-SHA256SUMS" if signed else "UNSIGNED-SHA256SUMS")
    if sums(before) != sums_file.read_text(encoding="ascii"):
        raise ValueError("fixture inputs differ from recorded bytes")
    if signed:
        signature = output("bash", str(BENCH / "hardened-macos.sh"), *(str(p) for p in (library, rust_test, go_test)))
        check_macos_signatures(signature, target, before)
    else:
        signature = ""
    report = work / "qualification.log"
    report.write_text(signature + "\n", encoding="utf-8")
    run_fixture(report, str(rust_test), "--show-output", timeout=30)
    run_fixture(report, str(rust_test), ALLOCATION_TEST, "--exact", "--ignored", "--test-threads=1",
                "--show-output", timeout=5)
    run_fixture(report, str(go_test), "-test.count=1", "-test.v", "-test.timeout=90s",
                "-test.run", "^(" + "|".join(GO_TESTS) + ")$",
                "-code-test-aot-library=" + str(library), timeout=120, env=os.environ | {"GOMAXPROCS": "2"})
    check_fixtures(report.read_text(encoding="utf-8"))
    if asset_hashes(work, target) != before:
        raise ValueError("fixture inputs changed during qualification")
    notices.collect(TARGETS[target], library, work / "notices", manifest=RUNTIME)
    if asset_hashes(work, target) != before:
        raise ValueError("fixture inputs changed during notice collection")
    json_write(work / "qualification.json", {"assets": before, "hardened_macos": signed})


def verify_lane(root, target):
    evidence = root / target.replace("/", "_")
    build = json_read(evidence / "build.json")
    if build["target"] != target or build["version"] != VERSION or build["inputs"] != build_inputs():
        raise ValueError(f"incorrect input or release identity: {target}")
    if build["rustc"].split()[1] != TOOLCHAIN:
        raise ValueError(f"incorrect Rust toolchain: {target}")
    if not target.startswith("linux/"):
        check_native_build(build)
    if set(build["aot_sha256"]) != set(AOT) or any(
        not re.fullmatch("[0-9a-f]{64}", sha) for sha in build["aot_sha256"].values()
    ):
        raise ValueError(f"incorrect AOT provenance: {target}")
    qualification = json_read(evidence / "qualification.json")
    signed = target.startswith("darwin/")
    asset_hash = NATIVE["digest"](NATIVE["asset"](root, target, NAME))
    for path in assets(evidence, target)[1:]:
        if qualification["assets"][path.name] != NATIVE["digest"](path):
            raise ValueError(f"fixture digest mismatch: {path.name}")
    if qualification["hardened_macos"] is not signed or qualification["assets"].get(
        NATIVE["asset"](root, target, NAME).name
    ) != asset_hash:
        raise ValueError(f"runtime qualification digest mismatch: {target}")
    sums_file = evidence / ("SIGNED-SHA256SUMS" if signed else "UNSIGNED-SHA256SUMS")
    if sums_file.read_text(encoding="ascii") != sums(qualification["assets"]):
        raise ValueError(f"qualification checksum mismatch: {target}")
    log = (evidence / "qualification.log").read_text(encoding="utf-8")
    check_fixtures(log)
    if signed:
        check_macos_signatures(log, target, qualification["assets"])
    directory = evidence / "notices"
    manifest = json_read(directory / "notice-manifest.json")
    files = file_hashes(directory)
    del files["notice-manifest.json"]
    required_notices = {"agentpack-LICENSE.txt", "THIRD_PARTY_NOTICES.txt", "rust/COPYRIGHT-library.html"}
    required_notices.update("qjs/" + name for name in notices.GUEST_NOTICES)
    if (not required_notices.issubset(files) or not manifest["runtime_packages"]
        or manifest["target"] != TARGETS[target]
        or manifest["library"] != {"name": NATIVE["asset"](root, target, NAME).name, "sha256": asset_hash}
        or manifest["notice_files"] != files
        or manifest["cargo_lock_sha256"] != NATIVE["digest"](RUNTIME.with_name("Cargo.lock"))
        or manifest["guest_sha256"] != NATIVE["digest"](notices.GUEST)
        or manifest["rustc"] != build["rustc"]):
        raise ValueError(f"notice manifest mismatch: {target}")
    return build["source_commit"]


def verify(root):
    hashes = file_hashes(root)
    del hashes[CHECKSUMS]
    if (root / CHECKSUMS).read_text(encoding="ascii") != sums(hashes):
        raise ValueError("release checksum mismatch")
    manifest = json_read(root / MANIFEST)
    library, = manifest["libraries"]
    pins = library["sha256"]
    if (manifest["abi_major"] != NATIVE["ABI_MAJOR"] or library["name"] != NAME
        or library["version"] != VERSION or not pins or pins.keys() - TARGETS.keys()):
        raise ValueError("invalid Code Mode release manifest")
    if any(hashes.get(NATIVE["asset"](root, t, NAME).name) != sha256 for t, sha256 in pins.items()):
        raise ValueError("native release manifest checksum mismatch")
    expected_entries = {MANIFEST, CHECKSUMS} | {NATIVE["asset"](root, t, NAME).name for t in pins} | {
        target.replace("/", "_") for target in pins
    }
    if {path.name for path in root.iterdir()} != expected_entries:
        raise ValueError("unexpected release assets")
    commits = {verify_lane(root, t) for t in pins}
    if len(commits) != 1 or not re.fullmatch("[0-9a-f]{40}", next(iter(commits))):
        raise ValueError("release assets need the same source commit")
    if commits != {output("git", "rev-parse", "HEAD")}:
        raise ValueError("verify with the committed source used to build the release")
    print(f"lib/{NAME}/v{VERSION}: verified {', '.join(pins)}")
    return pins


def assemble(root, lanes):
    if root.exists():
        raise ValueError(f"release output already exists: {root}")
    targets = set()
    with tempfile.TemporaryDirectory(prefix=".codemode-release-", dir=root.parent) as temp:
        stage = Path(temp) / "release"
        stage.mkdir()
        inputs = []
        for path in lanes:
            if (path / MANIFEST).is_file():
                inputs.extend((target, path, path / target.replace("/", "_")) for target in verify(path))
            else:
                inputs.append((json_read(path / "build.json")["target"], path, path))
        for target, libraries, work in inputs:
            if target not in TARGETS or target in targets:
                raise ValueError(f"unexpected or duplicate release target: {target}")
            targets.add(target)
            library = NATIVE["asset"](libraries, target, NAME)
            _, rust_test, go_test = assets(work, target)
            evidence = stage / target.replace("/", "_")
            evidence.mkdir()
            shutil.copyfile(library, stage / library.name)
            for path in (rust_test, go_test, *(work / name for name in (
                "build.json", "qualification.json", "qualification.log", "UNSIGNED-SHA256SUMS",
            ))):
                shutil.copy2(path, evidence / path.name)
            if target.startswith("darwin/"):
                shutil.copyfile(work / "SIGNED-SHA256SUMS", evidence / "SIGNED-SHA256SUMS")
            file_hashes(work / "notices")
            shutil.copytree(work / "notices", evidence / "notices")
        NATIVE["pin"](stage, NAME, VERSION, targets=sorted(targets))
        (stage / CHECKSUMS).write_text(sums(file_hashes(stage)), encoding="ascii")
        verify(stage)
        stage.rename(root)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="phase", required=True)
    for name in ("prepare", "qualify"):
        command = commands.add_parser(name)
        command.add_argument("target", choices=TARGETS)
        command.add_argument("work", type=Path)
    command = commands.add_parser("notices")
    command.add_argument("target", choices=TARGETS)
    command.add_argument("directory", type=Path)
    command = commands.add_parser("broker")
    command.add_argument("library", type=Path)
    command.add_argument("report", type=Path)
    commands.choices["prepare"].add_argument("cache", type=Path)
    commands.add_parser("assemble").add_argument("output", type=Path)
    commands.choices["assemble"].add_argument("lanes", type=Path, nargs="+")
    commands.add_parser("verify").add_argument("output", type=Path)
    opts = parser.parse_args()
    match opts.phase:
        case "notices":
            directory = opts.directory.resolve(strict=True)
            with tempfile.TemporaryDirectory() as work:
                output = Path(work) / "notices"
                notices.collect(TARGETS[opts.target], NATIVE["asset"](directory, opts.target, NAME), output)
                archive = directory / ("codemode-notices-" + opts.target.replace("/", "_"))
                shutil.make_archive(str(archive), "zip", output)
        case "broker":
            opts.report.write_text("", encoding="utf-8")
            run_fixture(opts.report, "go", "test", "-count=1", "-v", "-timeout=60s", "-tags", "codemode_aot",
                        "-run", "^(" + "|".join(GO_TESTS) + ")$", "./internal/gateway/mcp", "-args",
                        "-code-test-aot-library=" + str(opts.library.resolve(strict=True)), timeout=600)
            check_broker(opts.report.read_text(encoding="utf-8").splitlines())
        case "prepare":
            prepare(opts.target, opts.work.resolve(), opts.cache.resolve())
        case "qualify":
            qualify(opts.target, opts.work.resolve())
        case "assemble":
            assemble(opts.output.resolve(), [lane.resolve() for lane in opts.lanes])
        case "verify":
            verify(opts.output.resolve())


if __name__ == "__main__":
    main()
