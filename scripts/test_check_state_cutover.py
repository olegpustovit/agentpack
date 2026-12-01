import base64
import importlib.util
import pathlib
import sqlite3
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
        for response in [{"changes": [{}]}, {"transfer": {"id": "test"}}]:
            with self.subTest(response=response), self.assertRaisesRegex(ValueError, "unpulled"):
                self.check_peer(**response)

    def test_blocks_legacy_archive_deferrals(self):
        self.db.execute("INSERT INTO sync_deferred VALUES (1)")
        with self.assertRaisesRegex(ValueError, "deferred archive"):
            self.check_peer(changes=[])
