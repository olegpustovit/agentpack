"""Run the confined child with a fixed, in-memory tool catalog."""

import argparse
import asyncio
import json
from pathlib import Path
import statistics
import tempfile
import time

MAX_BYTES = 4096
CATALOG = {"echo": "Return the supplied integer"}
PROBES = {"limit": b"ENOMEM", "confine": b"EPERM", "heap": b"heap capped"}


class SizeLimit(Exception):
    pass


async def exchange(child, fixture, callbacks, started):
    sent = received = 0

    async def send(payload):
        nonlocal sent
        sent += len(payload) + 1
        if sent > MAX_BYTES:
            raise SizeLimit("parent write budget")
        child.stdin.write(payload + b"\n")
        await child.stdin.drain()

    async def receive():
        nonlocal received
        try:
            line = await child.stdout.readuntil(b"\n")
        except asyncio.LimitOverrunError as exc:
            raise SizeLimit("parent read budget") from exc
        received += len(line)
        if received > MAX_BYTES:
            raise SizeLimit("parent read budget")
        return line[:-1]

    outcome = None
    await send(fixture.encode())
    if fixture in PROBES:
        assert await receive() == PROBES[fixture]
    else:
        await send(b"{}")
        second_replied = asyncio.Event()
        replies = []
        discovered = False

        async def echo(call_id, value):
            if fixture == "cancel":
                if started is not None and call_id == 2:
                    started.set()
                await asyncio.Future()
            if call_id == 1:
                await second_replied.wait()
            payload = json.dumps(["", json.dumps(value)]).encode()
            await send(str(call_id).encode() + b"\t" + payload)
            replies.append(call_id)
            if call_id == 2:
                second_replied.set()

        while True:
            try:
                frame = await receive()
            except asyncio.IncompleteReadError as exc:
                if fixture == "mem62" and not exc.partial:
                    status = await child.wait()
                    if status < 0:
                        return f"terminated by signal {-status} before result"
                raise
            if frame == b"L":
                assert not discovered and not callbacks
                discovered = True
                await send(json.dumps(CATALOG).encode())
            elif frame.startswith(b"T\t"):
                _, call_id, name, data = frame.split(b"\t", 3)
                call_id = int(call_id)
                assert discovered and name.decode() in CATALOG
                assert call_id == len(callbacks) + 1 and call_id <= 2
                value = json.loads(data)
                assert type(value) is int
                callbacks.append(asyncio.create_task(echo(call_id, value)))
            else:
                if fixture == "mem62":
                    outcomes = {b"F\t0\t65011712": "fits", b"F\t1\tmemory": "out of memory"}
                    assert frame in outcomes, frame
                    outcome = outcomes[frame]
                    break
                assert frame == b"F\t0\t42", frame
                if fixture == "parallel":
                    assert discovered and replies == [2, 1]
                break
    assert await child.stdout.read(1) == b""
    assert await child.wait() == 0
    return outcome


async def run(command, scratch, fixture, *, started=None, timeout=2):
    callbacks = []
    child = await asyncio.create_subprocess_exec(
        *command, stdin=asyncio.subprocess.PIPE, stdout=asyncio.subprocess.PIPE,
        stderr=asyncio.subprocess.DEVNULL, env={}, cwd=scratch, limit=MAX_BYTES,
    )
    try:
        return await asyncio.wait_for(exchange(child, fixture, callbacks, started), timeout)
    finally:
        for callback in callbacks:
            callback.cancel()
        if child.returncode is None:
            try:
                child.kill()
            except ProcessLookupError:
                pass
        child.stdin.close()
        # Drain the bounded pipe after kill so a paused transport can finish.
        while await child.stdout.read(MAX_BYTES):
            pass
        await child.wait()
        await asyncio.gather(*callbacks, return_exceptions=True)
        if fixture == "cancel":
            assert len(callbacks) == 2 and all(task.cancelled() for task in callbacks)


async def main(command, scratch):
    for fixture in (*PROBES, "return", "parallel"):
        await run(command, scratch, fixture)
    started = asyncio.Event()
    cancelled = asyncio.create_task(run(command, scratch, "cancel", started=started))
    try:
        await asyncio.wait_for(started.wait(), 2)
    finally:
        cancelled.cancel()
        outcome, = await asyncio.gather(cancelled, return_exceptions=True)
        assert isinstance(outcome, asyncio.CancelledError), outcome

    for fixture, failure in (("oversize", SizeLimit), ("cancel", asyncio.TimeoutError)):
        try:
            await run(command, scratch, fixture, timeout=0.25)
        except failure:
            pass
        else:
            raise AssertionError(f"{fixture}: parent budget did not fire")
    print("memory, syscall, catalog, reverse replies, cancellation and size probes passed")

    for fixture in ("return", "parallel"):
        samples = []
        for _ in range(5):
            start = time.perf_counter()
            count = 0
            while True:
                await run(command, scratch, fixture)
                count += 1
                elapsed = time.perf_counter() - start
                if elapsed >= 0.25:
                    break
            samples.append(elapsed * 1000 / count)
        print(f"{fixture}: {statistics.median(samples):.3f} ms/cell median, "
              f"{min(samples):.3f}–{max(samples):.3f} range")


async def memory_parity(command, scratch):
    for cap, child in ((64, [*command, "64"]), (96, command)):
        for fixture in ("limit", "confine", "parallel"):
            await run(child, scratch, fixture)
        outcome = await run(child, scratch, "mem62")
        if cap == 96:
            assert outcome == "fits", outcome
        print(f"{cap} MiB RLIMIT_AS, touched 62 MiB typed array: {outcome}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("child", type=Path)
    parser.add_argument("--memory-parity", action="store_true")
    args = parser.parse_args()
    root = Path(__file__).resolve().parents[3]
    command = [args.child.resolve(), root / "internal/gateway/mcp/code_runtime.js"]
    with tempfile.TemporaryDirectory() as scratch:
        exercise = memory_parity if args.memory_parity else main
        asyncio.run(exercise(command, scratch))
