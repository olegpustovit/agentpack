import ctypes
from ctypes import wintypes
import json
import msvcrt
import os
import subprocess
import sys
import time

read_end, write_end = os.pipe()
try:
    os.set_handle_inheritable(msvcrt.get_osfhandle(write_end), True)
    startup = subprocess.STARTUPINFO(lpAttributeList={
        'handle_list': [msvcrt.get_osfhandle(write_end)],
    })
    with subprocess.Popen([sys.argv[1], 'gateway', 'start'],
                          stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                          startupinfo=startup) as child:
        os.close(write_end)
        write_end = None
        try:
            out, err = child.communicate(timeout=3)
        except subprocess.TimeoutExpired:
            child.kill()
            child.wait()
            raise
        if child.returncode != 0:
            sys.exit(err.decode('utf-8'))
    peek = ctypes.WinDLL('kernel32', use_last_error=True).PeekNamedPipe
    peek.argtypes = [wintypes.HANDLE, wintypes.LPVOID, wintypes.DWORD,
                     wintypes.LPDWORD, wintypes.LPDWORD, wintypes.LPDWORD]
    deadline = time.monotonic() + 0.3
    while peek(msvcrt.get_osfhandle(read_end), None, 0, None, None, None):
        if time.monotonic() >= deadline:
            raise AssertionError('gateway inherited the unrelated launcher pipe')
        time.sleep(0.005)
    assert ctypes.get_last_error() == 109
    print(json.dumps({'cold': out.decode('utf-8').strip(), 'pipe_closed': True}))
finally:
    os.close(read_end)
    if write_end is not None:
        os.close(write_end)
