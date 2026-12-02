import base64
import os
import importlib.util
import pathlib
import sqlite3
import subprocess
import tempfile
import unittest

spec = importlib.util.spec_from_file_location(
    "check_state_cutover", pathlib.Path(__file__).with_name("check-state-cutover.py")
)
cutover = importlib.util.module_from_spec(spec)
spec.loader.exec_module(cutover)


class CutoverTest(unittest.TestCase):
    def setUp(self):
        self.db = sqlite3.connect(":memory:")
        self.addCleanup(self.db.close)
        self.db.executescript("""
            CREATE TABLE sync_deferred(id INTEGER);
            CREATE TABLE local_node(id INTEGER, node_id TEXT);
            INSERT INTO local_node VALUES (1,'controller');
            CREATE TABLE sessions(node_id TEXT, ended_at INTEGER, archived_at INTEGER);
            CREATE TABLE crsql_site_id(site_id BLOB, ordinal INTEGER);
            INSERT INTO crsql_site_id VALUES (x'10101010101010101010101010101010',0);
            CREATE TABLE crsql_tracked_peers(site_id BLOB, version INTEGER, event INTEGER, tag INTEGER);
            INSERT INTO crsql_tracked_peers VALUES (x'20202020202020202020202020202020',17,0,0);
        """)
        self.page = {
            "site_id": base64.b64encode(bytes([32]) * 16),
            "schema": cutover.LEGACY_SCHEMA,
        }

    def check_peer(self, **response):
        def request(peer, **query):
            if peer == "offline":
                return None
            if not query:
                return self.page
            self.assertEqual(query, {"since": 17, "exclude": "10" * 16})
            return dict(self.page, **response)

        cutover.check(self.db, request, ["offline", "reachable"])

    def test_ignores_offline_and_accepts_drained_peer(self):
        self.check_peer(changes=[], next=18)

    def test_blocks_unread_changes_and_oversized_transactions(self):
        for response in [{"changes": [{}], "next": 18}, {"transfer": {"id": "test"}}]:
            with self.subTest(response=response), self.assertRaisesRegex(ValueError, "unpulled"):
                self.check_peer(**response)

    def test_blocks_legacy_archive_deferrals(self):
        self.db.execute("INSERT INTO sync_deferred VALUES (1)")
        with self.assertRaisesRegex(ValueError, "deferred archive"):
            self.check_peer(changes=[])

    def test_refuses_missing_changes_and_rewound_cursor(self):
        for response in [{"next": 18}, {"changes": [], "next": 16}]:
            with self.subTest(response=response), self.assertRaisesRegex(ValueError, "invalid legacy replication page"):
                self.check_peer(**response)

    def test_blocks_live_sessions_on_reachable_nodes_and_controller(self):
        for node in ("controller", "reachable"):
            with self.subTest(node=node):
                self.db.execute("INSERT INTO sessions VALUES (?,0,0)", (node,))
                with self.assertRaisesRegex(ValueError, "legacy session is still running"):
                    self.check_peer(changes=[], next=18)
                self.db.execute("DELETE FROM sessions")
        self.db.execute("INSERT INTO sessions VALUES ('offline',0,0),('controller',1,0),('reachable',0,1)")
        self.check_peer(changes=[], next=18)


class ReleaseGuardTest(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        home = pathlib.Path(temp.name)
        self.log = home / "calls"
        self.env = dict(os.environ, AGENTPACK_HOME=str(home), FORCE="0", PROBE_LOG=str(self.log))
        self.env["PATH"] = str(home) + os.pathsep + os.environ["PATH"]
        self.root = pathlib.Path(__file__).resolve().parents[1]
        db = sqlite3.connect(home / "state.db")
        with db:
            db.executescript("""
                CREATE TABLE crsql_site_id(site_id BLOB, ordinal INTEGER);
                INSERT INTO crsql_site_id VALUES (randomblob(16),0);
                CREATE TABLE sync_deferred(id INTEGER);
                CREATE TABLE registry_peers(node_id TEXT, mesh INTEGER, removed INTEGER);
                CREATE TABLE local_node(id INTEGER, node_id TEXT);
                INSERT INTO local_node VALUES (1,'controller');
                CREATE TABLE sessions(node_id TEXT, ended_at INTEGER, archived_at INTEGER);
            """)
        db.close()
        self.add_executable(home / "ps", """#!/bin/sh
if [ "${PROBE_HOST:-}" = unix-busy ]; then printf '%s\n' '/home/test/.local/bin/ap session-worker'; fi
""")
        self.add_executable(home / "ssh", """#!/usr/bin/env python3
import base64, os, subprocess, sys
args = sys.argv[1:]
while args[0] == "-o":
    args = args[2:]
host, *cmd = args
with open(os.environ["PROBE_LOG"], "a") as out:
    print(host, cmd[0].split()[0], file=out)
if cmd == ["uname", "-s"]:
    if host.startswith("win-"):
        sys.exit(1)
    print("MINGW64_NT-10.0-26200" if host == "msys-busy" else "Linux")
    sys.exit(0)
if cmd == ["/bin/sh", "-s"]:
    sys.exit(subprocess.call(cmd, env=dict(os.environ, PROBE_HOST=host)))
if cmd[0].startswith("powershell "):
    script = base64.b64decode(cmd[0].split()[-1]).decode("utf-16le")
    assert "Get-CimInstance Win32_Process" in script and "session-worker" in script
    sys.exit(1 if host in ("win-busy", "msys-busy") else 0)
sys.exit(2)
""")
        self.add_executable(home / "fake-make", """#!/bin/sh
printf 'make %s\n' "$*" >>"$PROBE_LOG"
""")

    def add_executable(self, path, text):
        path.write_text(text)
        path.chmod(0o700)

    def test_checks_every_target_before_the_first_install(self):
        result = subprocess.run(
            ["sh", "scripts/local-release.sh", "--check-cutover-only", "unix-ready", "win-ready", "win-busy"],
            cwd=self.root, env=self.env, capture_output=True, text=True, timeout=5,
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("win-busy: cutover worker check failed", result.stderr)
        self.assertEqual(self.log.read_text().splitlines(), [
            "unix-ready uname", "unix-ready /bin/sh", "win-ready uname", "win-ready powershell",
            "win-busy uname", "win-busy powershell",
        ])

    def test_msys_uses_the_native_windows_worker_probe(self):
        result = subprocess.run(
            ["sh", "scripts/local-release.sh", "--check-cutover-only", "msys-busy"],
            cwd=self.root, env=self.env, capture_output=True, text=True, timeout=5,
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("msys-busy: cutover worker check failed", result.stderr)
        self.assertEqual(self.log.read_text().splitlines(), ["msys-busy uname", "msys-busy powershell"])

    def test_dev_deploy_stops_before_install_when_a_host_has_a_worker(self):
        result = subprocess.run(
            ["make", "dev-deploy", "MAKE=fake-make", "HOSTS=unix-busy"],
            cwd=self.root, env=self.env, capture_output=True, text=True, timeout=5,
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("unix-busy: cutover worker check failed", result.stderr)
        self.assertEqual(self.log.read_text().splitlines(), [
            "make ui-stage", "oracle-vm uname", "oracle-vm /bin/sh", "unix-busy uname", "unix-busy /bin/sh",
        ])
