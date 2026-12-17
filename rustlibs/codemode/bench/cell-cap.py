"""Compare complete gateway cells and isolated cap operations on one MCP binary."""

import os
from pathlib import Path
import re
import statistics
import subprocess
import sys


MCP = Path(__file__).resolve().parents[3] / "internal/gateway/mcp"
VARIANTS = ("shipping", "quickjs-ng", "native")


def measure(binary, library, variant, bench, duration, cold=False):
    command = [binary, "-test.timeout=60s", "-test.bench=" + bench, "-test.benchtime=" + duration,
               "-test.run=^$" if cold else "-test.run=^TestCodeCellLinearMemoryLimit$"]
    engine = variant
    if variant == "native":
        engine = "quickjs-ng"
        command.append("-code-test-aot-library=" + str(library))
    process = subprocess.run(command, cwd=MCP, stdout=subprocess.PIPE, text=True, env=dict(
        os.environ, GOMAXPROCS="2", AGENTPACK_CODEMODE="" if variant == "native" else "off",
        AGENTPACK_CODEMODE_ENGINE=engine))
    output = process.stdout
    if process.returncode:
        sys.exit(output)
    results = re.findall(r"^BenchmarkCodeCell(?:Cap)?/(\w+)-2\s+\d+\s+([\d.]+) ns/op", output, re.M)
    return {"cold" if cold else name: float(ns) for name, ns in results}


def compare(binary, library):
    samples = {}
    for trial in range(5):
        for variant in VARIANTS if trial % 2 == 0 else VARIANTS[::-1]:
            row = measure(binary, library, variant, "^BenchmarkCodeCell$/^return$", "1x", cold=True)
            row.update(measure(binary, library, variant, "^BenchmarkCodeCell$", "500ms"))
            row.update(measure(binary, library, variant, "^BenchmarkCodeCellCap$/^(grow|touched62MiB|guestOOM|first33MiB|second33MiB)$", "30x"))
            row.update(measure(binary, library, variant, "^BenchmarkCodeCellCap$/^reject$", "350ms"))
            if row.keys() != {"cold", "return", "parallel", "grow", "touched62MiB", "guestOOM",
                              "first33MiB", "second33MiB", "reject"}:
                raise ValueError(f"incomplete benchmarks for {variant}: {row}")
            print(trial + 1, variant, row, flush=True)
            for name, ns in row.items():
                samples.setdefault((name, variant), []).append(ns)
    for (name, variant), times in samples.items():
        print(f"{name:14} {variant:10} {statistics.median(times):12g} ns ({min(times):g}–{max(times):g})")


if __name__ == "__main__":
    if len(sys.argv) != 3:
        sys.exit(f"Usage: {sys.argv[0]} MCP_TEST_BINARY NATIVE_LIBRARY")
    compare(Path(sys.argv[1]).resolve(), Path(sys.argv[2]).resolve())
