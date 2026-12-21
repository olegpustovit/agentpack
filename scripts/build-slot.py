#!/usr/bin/env python3
"""Run a command while holding one of AP_BUILD_SLOTS (default 2) machine-wide build slots.

Several agents compiling at once on one machine make every build slower; heavy entry points
(make gate, ci-full and the hotfix lane) take a slot first. Nested calls reuse their parent's slot.
"""
import fcntl
import os
import sys
import time

command = sys.argv[1:]
if not command:
    sys.exit("usage: build-slot.py COMMAND [ARG...]")
if os.environ.get("AP_BUILD_SLOT"):
    os.execvp(command[0], command)
slots = max(1, int(os.environ.get("AP_BUILD_SLOTS", "2")))
root = os.path.expanduser("~/.cache/agentpack/build-slots")
os.makedirs(root, exist_ok=True)
waited = None
while True:
    for slot in range(slots):
        path = os.path.join(root, f"slot-{slot}")
        fd = os.open(path, os.O_RDWR | os.O_CREAT, 0o644)
        try:
            fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            os.close(fd)
            continue
        os.ftruncate(fd, 0)
        os.write(fd, f"{os.getpid()} {os.getcwd()} {' '.join(command)}\n".encode())
        if waited is not None:
            print(f"build-slot: got slot {slot} after {time.time() - waited:.0f}s", file=sys.stderr)
        os.set_inheritable(fd, True)  # the lock lives as long as the command
        os.environ["AP_BUILD_SLOT"] = str(slot)
        os.execvp(command[0], command)
    if waited is None:
        waited = time.time()
        holders = []
        for slot in range(slots):
            try:
                with open(os.path.join(root, f"slot-{slot}")) as f:
                    holders.append(f.read().strip())
            except OSError:
                pass
        print("build-slot: waiting; busy: " + " | ".join(holders), file=sys.stderr)
    time.sleep(2)
