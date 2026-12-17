#!/usr/bin/env python3
"""Compare engine-only startup through the native ABI and both wazero images."""

import ctypes as c
import os
import re
import statistics
import subprocess
import sys
import time
from pathlib import Path


def load_fixture(path):
    fixture = c.CDLL(path).libap_codemode_qualification_fixture
    fixture.argtypes = [c.c_uint32]
    fixture.restype = c.c_int32
    return fixture


def run_fixture(fixture, operation=1):
    if fixture(operation) != 0:
        raise RuntimeError(f"native fixture {operation} failed")


def native_sample(path, mode):
    start = time.perf_counter_ns()
    fixture = load_fixture(path)
    run_fixture(fixture)
    if mode == "cold":
        return time.perf_counter_ns() - start
    start = time.perf_counter_ns()
    iterations = 0
    while time.perf_counter_ns() - start < 500_000_000:
        run_fixture(fixture)
        iterations += 1
    return (time.perf_counter_ns() - start) / iterations


def wazero_sample(binary, engine, mode):
    command = [binary, "-test.run=^$", "-test.bench=^BenchmarkCodeVM$"]
    if mode == "cold":
        command.extend(("-test.benchtime=1x", "-code-vm-cold-start"))
    else:
        command.append("-test.benchtime=500ms")
    result = subprocess.check_output(
        command,
        env=dict(os.environ, GOMAXPROCS="2", AGENTPACK_CODEMODE_ENGINE=engine),
        text=True,
    )
    sample = re.search(r"^BenchmarkCodeVM.*?\s+(\d+(?:\.\d+)?)\s+ns/op", result, re.M)
    if sample is None:
        raise RuntimeError(result)
    return float(sample.group(1))


def measure(binary, library_path):
    native = load_fixture(library_path)
    for fixture in (1, 2, 3, 4, 1, 5):
        run_fixture(native, fixture)
    print("Native return, linear-memory cap, touched 62 MiB, OOM, recovery, and synthetic bridge passed.", flush=True)
    variants = ["shipping", "quickjs-ng", "native"]
    modes = ["cold", "warm"]
    measurements = {(mode, variant): [] for mode in modes for variant in variants}
    for trial in range(5):
        order = variants if trial % 2 == 0 else variants[::-1]
        for variant in order:
            for mode in modes:
                if variant == "native":
                    sample = float(subprocess.check_output([sys.executable, __file__, "--native", library_path, mode], text=True))
                else:
                    sample = wazero_sample(binary, variant, mode)
                measurements[mode, variant].append(sample / 1e6)
                print(f"{trial + 1} {mode:4} {variant:10} {sample / 1e6:.3f} ms", flush=True)
    for (mode, variant), times in measurements.items():
        print(f"{mode:4} {variant:10} {statistics.median(times):.3f} ms ({min(times):.3f}–{max(times):.3f})")


if __name__ == "__main__":
    if len(sys.argv) == 4 and sys.argv[1] == "--native":
        print(native_sample(sys.argv[2], sys.argv[3]))
    elif len(sys.argv) == 3:
        measure(Path(sys.argv[1]).resolve(), Path(sys.argv[2]).resolve())
    else:
        sys.exit(f"Usage: {sys.argv[0]} MCP_TEST_BINARY NATIVE_LIBRARY")
