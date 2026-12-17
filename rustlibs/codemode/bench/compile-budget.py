"""Check the Wasmtime exception with empty target directories on the M1 reference host."""

import os
from pathlib import Path
import subprocess
import tempfile
import time


# Seconds, four build jobs. These ceilings may only decrease.
DEBUG_LIMIT = 115
RELEASE_LIMIT = 150
RUNTIME = Path(__file__).resolve().parents[1] / "runtime"


def measure(profile, limit):
    with tempfile.TemporaryDirectory() as target:
        command = ["cargo", "build", "--locked", "--offline", "--lib", "-j", "4",
                   "--profile", profile, "--target-dir", target]
        start = time.monotonic()
        subprocess.run(command, cwd=RUNTIME, check=True)
        elapsed = time.monotonic() - start
        print(f"Wasmtime {profile}: {elapsed:.2f}s (limit {limit}s)", flush=True)
        if elapsed > limit:
            raise SystemExit(f"Code Mode {profile} compile ceiling exceeded")


if __name__ == "__main__":
    aot = Path(os.environ["AP_CODEMODE_AOT_DIR"])
    if not aot.is_absolute() or not all((aot / name).is_file() for name in ("qjs.cwasm", "wasi_wait.cwasm")):
        raise SystemExit("Set AP_CODEMODE_AOT_DIR to the local producer's absolute output directory")
    measure("dev", DEBUG_LIMIT)
    measure("release", RELEASE_LIMIT)
