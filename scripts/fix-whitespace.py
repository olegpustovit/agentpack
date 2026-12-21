#!/usr/bin/env python3
"""Fix what git diff --cached --check reports in staged files, then restage them.

Only fully staged files are touched (no unstaged edits to sweep in). Markdown is left alone:
trailing spaces are line breaks there.
"""
import re
import subprocess
import sys

report = subprocess.run(["git", "diff", "--cached", "--check"], capture_output=True, text=True).stdout
problems = {}
for line in report.splitlines():
    match = re.match(r"^(.+):(\d+): (trailing whitespace|new blank line at EOF)\.$", line)
    if match:
        problems.setdefault(match[1], set()).add(int(match[2]) if match[3] == "trailing whitespace" else 0)
for path, lines in problems.items():
    if path.endswith(".md") or subprocess.run(["git", "diff", "--quiet", "--", path]).returncode:
        continue
    with open(path, "rb") as f:
        rows = f.read().decode("utf-8").split("\n")
    for number in lines - {0}:
        crlf = rows[number - 1].endswith("\r")
        rows[number - 1] = rows[number - 1].rstrip(" \t\r") + ("\r" if crlf else "")
    text = "\n".join(rows)
    if 0 in lines:
        text = text.rstrip("\r\n") + "\n"
    with open(path, "wb") as f:
        f.write(text.encode("utf-8"))
    subprocess.run(["git", "add", "--", path], check=True)
    print(f"pre-commit: fixed whitespace in {path}", file=sys.stderr)
