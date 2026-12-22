#!/usr/bin/env python3
"""Exercise the app dependency gate without building any crates."""
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

GATE = Path(__file__).with_name("check-app-deps.sh")


class AppDependencyGate(unittest.TestCase):
    def test_rejects_pxui_in_core_and_filesystem_or_network_in_ui(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            scripts = root / "scripts"
            scripts.mkdir()
            shutil.copyfile(GATE, scripts / GATE.name)
            source = root / "rustlibs/app_ui/src/lib.rs"
            source.parent.mkdir(parents=True)
            cargo = root / "cargo"
            cargo.write_text('#!/bin/sh\ncase "$*" in *"-p app_core"*) printf "%s\n" "$TEST_CORE_TREE";; esac\n')
            cargo.chmod(0o700)
            for tree, code, error in (
                ("app_core v0.1.0", "use std::{fmt, io};", ""),
                ("pxui v0.1.0", "", "Forbidden app_core dependency"),
                ("", "use std::fs as files;", "Filesystem or network access"),
                ("", "use std::{\n    fmt, net::{TcpStream},\n};", "Filesystem or network access"),
                ("", 'fn work() { std::fs::read("config"); }', "Filesystem or network access"),
            ):
                with self.subTest(tree=tree, code=code):
                    source.write_text(code)
                    result = subprocess.run(["bash", str(scripts / GATE.name)],
                                            env=dict(os.environ, PATH=f"{root}{os.pathsep}{os.environ['PATH']}",
                                                     CARGO_TARGET_DIR=str(root / "target"), TEST_CORE_TREE=tree),
                                            capture_output=True, text=True)
                    self.assertEqual(result.returncode, int(bool(error)), result.stderr)
                    self.assertIn(error, result.stderr)


if __name__ == "__main__":
    unittest.main()
