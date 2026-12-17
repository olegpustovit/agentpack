#!/usr/bin/env python3
"""Check the isolated macOS Release selection locally with PyYAML."""

from pathlib import Path
import re
import unittest

import yaml


ROOT = Path(__file__).resolve().parents[3]
WORKFLOW = Path(".github/workflows/release.yml")


def load(document):
    return yaml.load(document, Loader=yaml.BaseLoader)


class MacOSDispatch(unittest.TestCase):
    candidate = load((ROOT / WORKFLOW).read_text())
    job = candidate["jobs"]["codemode-macos"]

    def test_selection(self):
        sha = "1" * 40
        approved = {
            "github.event_name": "workflow_dispatch", "inputs.mode": "codemode-macos",
            "github.repository": "olegpustovit/agentpack", "github.ref": "refs/heads/dev2-codemode-macos-dispatch",
            "github.actor": "olegpustovit", "github.triggering_actor": "olegpustovit",
            "github.repository_owner": "olegpustovit", "github.sha": sha,
            "github.workflow_sha": sha, "inputs.codemode_sha": sha,
        }
        clauses = [re.fullmatch(r"([a-z_.]+) == (?:'([^']+)'|([a-z_.]+))", item)
                   for item in self.job["if"].split(" && ")]
        self.assertTrue(all(clauses))

        def selected(scope):
            return all(scope[name] == (scope[key] if key else literal)
                       for name, literal, key in (match.groups() for match in clauses))

        self.assertTrue(selected(approved))
        for field, rejected in {
            "github.event_name": ["pull_request", "push"],
            "inputs.mode": ["codemode-windows", "host-snapshot", "native-qualification"],
            "github.repository": ["fork/agentpack"],
            "github.ref": ["refs/heads/dev2", "refs/tags/dev2-codemode-macos-dispatch"],
            "github.actor": ["writer"], "github.triggering_actor": ["writer"],
            "github.repository_owner": ["other"], "github.sha": ["2" * 40],
            "github.workflow_sha": ["2" * 40], "inputs.codemode_sha": ["", sha[:8], "2" * 40],
        }.items():
            for value in rejected:
                with self.subTest(field=field, value=value):
                    self.assertFalse(selected(approved | {field: value}))

    def test_tag_uses_normal_signed_release(self):
        workflow = self.candidate
        self.assertIn("lib/codemode/v[0-9]+.[0-9]+.[0-9]+*", workflow["on"]["push"]["tags"])
        steps = workflow["jobs"]["native-build"]["steps"]
        signing, = (i for i, step in enumerate(steps) if "sign-macos-library.sh" in step.get("run", ""))
        self.assertIn("libap_*-darwin_", steps[signing]["run"])
        smoke, = (i for i, step in enumerate(steps) if "smoke-asset" in step.get("run", ""))
        self.assertLess(signing, smoke)

    def test_matrix_checkout_and_credentials(self):
        job = self.job
        self.assertEqual(job["permissions"], {"contents": "read"})
        self.assertFalse("needs" in job or "environment" in job or "secrets." in str(job["env"]))
        self.assertEqual(job["strategy"]["matrix"]["include"], [
            {"arch": "arm64", "triple": "aarch64-apple-darwin", "runner": "macos-26"},
            {"arch": "amd64", "triple": "x86_64-apple-darwin", "runner": "macos-26-intel"},
        ])
        checkout, *steps = job["steps"]
        self.assertEqual(checkout["with"], {"ref": "${{ github.sha }}", "persist-credentials": "false"})
        signing, = (step for step in steps if "secrets." in str(step))
        self.assertIn("hosted-macos.sh sign ", signing["run"])
        self.assertEqual(signing["env"], {key: "${{ secrets." + key + " }}" for key in (
            "MACOS_SIGNING_CERTIFICATE", "MACOS_SIGNING_PASSWORD", "MACOS_SIGNING_IDENTITY", "MACOS_NOTARY_TEAM_ID",
        )})
        phases = [phase for step in steps for phase in re.findall(r"hosted-macos.sh (prepare|sign|qualify) ", step.get("run", ""))]
        self.assertEqual(phases, ["prepare", "sign", "qualify"])
        for step in job["steps"]:
            if "uses" in step:
                self.assertRegex(step["uses"], r"^actions/(checkout|setup-go|setup-python|upload-artifact)@[a-f0-9]{40}$")


if __name__ == "__main__":
    unittest.main()
