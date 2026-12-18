import importlib.util
import json
import pathlib
import tempfile
import unittest

spec = importlib.util.spec_from_file_location("host_parity", pathlib.Path(__file__).with_name("host-parity.py"))
parity = importlib.util.module_from_spec(spec)
spec.loader.exec_module(parity)

DOC = """### WP01 Core

<!-- inventory:summary -->
<!-- /inventory:summary -->
<!-- inventory:routes -->
| Go item | Rust | Rust ref | Proof | WP |
| --- | --- | --- | --- | --- |
| `GET /kept` | done | `scripts/host-parity.py#def main` | `scripts/test_host_parity.py` | — |
| `GET /stale` | missing | — | — | WP01 |
<!-- /inventory:routes -->
"""


class HostParityTest(unittest.TestCase):
    def test_render_keeps_status_adds_new_rows_and_drops_stale_ones(self):
        rendered, rows = parity.render(DOC, {"routes": ["GET /kept", "GET /new"]})
        self.assertEqual(rows["routes"]["GET /kept"][0], "done")
        self.assertEqual(rows["routes"]["GET /new"], ["missing", "—", "—", "TBD"])
        self.assertNotIn("GET /stale", rendered)
        self.assertIn("| routes | 2 | 1 | 0 | 1 | 0 |", rendered)
        self.assertEqual(parity.render(rendered, {"routes": ["GET /kept", "GET /new"]})[0], rendered)
        self.assertEqual(parity.check(rendered, rows, {"GET /kept"}), ["routes GET /new: missing needs a defined work package, got 'TBD'"])

    def test_check_rejects_unproven_done_and_stale_refs(self):
        rows = {"routes": {
            "a": ["done", "`scripts/host-parity.py`", "—", "—"],
            "b": ["partial", "`scripts/nope.rs`", "—", "WP01"],
            "c": ["partial", "`scripts/host-parity.py#no such text`", "—", "WP02"],
            "d": ["later", "—", "—", "WP01"],
        }}
        self.assertEqual(parity.check(DOC, rows, {"c"}), [
            "routes a: missing from rustlibs/host/tests/routes.txt",
            "routes a: done needs a Rust ref and a proof",
            "routes b: missing from rustlibs/host/tests/routes.txt",
            "routes b: missing file scripts/nope.rs",
            "routes c: partial needs a defined work package, got 'WP02'",
            "routes c: no such text not found in scripts/host-parity.py",
            "routes d: unknown status 'later'",
        ])

    def test_replay_coverage_requires_recording_and_rust_case(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = pathlib.Path(tmp)
            sources = {
                "integration/parity_test.go": "func TestRustOneGoParity(t *testing.T) {}\nfunc TestRustTwoGoParity(t *testing.T) {}",
                "internal/gateway/parity_test.go": "func TestRustThreeGoParity(t *testing.T) {}",
                "testdata/parity/TestRustOneGoParity/case.json": "{}",
                "testdata/parity/TestRustTwoGoParity/case.json": "{}",
                "testdata/parity/TestRustFourGoParity/case.json": "{}",
                "integration/unit_parity_test.go": "func TestRustFourGoParity(t *testing.T) {}",
                "rustlibs/host/src/crew/tests/wake.rs": 'replay("TestRustFourGoParity");',
                "rustlibs/host/tests/parity_replay/http.rs": 'replay("TestRustOneGoParity"); replay("TestRustThreeGoParity"); replay("TestRustRemovedGoParity");',
            }
            for name, text in sources.items():
                path = root / name
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(text)
            self.assertEqual(parity.replay_coverage(root), (2, 4, ["TestRustThreeGoParity", "TestRustTwoGoParity"], ["TestRustRemovedGoParity"]))

    def test_cutover_rejects_the_windows_dispatch_stub_with_closed_rows(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = pathlib.Path(tmp)
            launch = root / 'rustlibs/host/src/launch/mod.rs'
            launch.parent.mkdir(parents=True)
            launch.write_text('Err("frozen launcher staging is unavailable on Windows")')
            rows = {"commands": {"ap grok": ["done", "rust", "proof", "—"]}}
            self.assertEqual(parity.cutover_errors(rows, root), [
                'Windows frozen staging and launcher dispatch are unavailable',
            ])
            launch.write_text('grok::run(launch)')
            self.assertEqual(parity.cutover_errors(rows, root), [])

    def test_frozen_inventory_keeps_the_go_reference_after_source_removal(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = pathlib.Path(tmp)
            fixtures = root / 'testdata/parity'
            fixtures.mkdir(parents=True)
            name = 'TestRustFrozenGoParity'
            (fixtures / 'inventory.json').write_text(json.dumps({'tests': [name]}))
            self.assertEqual(parity.replay_coverage(root), (0, 1, [name], []))
            recording = fixtures / name
            recording.mkdir()
            (recording / 'case.json').write_text('{}')
            replay = root / 'rustlibs/host/tests/parity_replay.rs'
            replay.parent.mkdir(parents=True)
            replay.write_text(f'replay("{name}");')
            self.assertEqual(parity.replay_coverage(root), (1, 1, [], []))



if __name__ == "__main__":
    unittest.main()
