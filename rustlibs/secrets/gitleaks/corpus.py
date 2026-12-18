#!/usr/bin/env python3
"""Capture the pinned gitleaks generator's positive and negative fixtures."""
import gzip
import json
from pathlib import Path
import shutil
import subprocess
import tempfile
import tomllib

ROOT = Path(__file__).resolve().parents[3]
UPSTREAM = "github.com/zricethezav/gitleaks/v8"


def main():
    source = Path(subprocess.check_output(
        ["go", "list", "-m", "-f", "{{.Dir}}", UPSTREAM], cwd=ROOT, text=True
    ).strip())
    with tempfile.TemporaryDirectory() as scratch:
        scratch = Path(scratch)
        modfile = scratch / "go.mod"
        shutil.copyfile(ROOT / "go.mod", modfile)
        shutil.copyfile(ROOT / "go.sum", scratch / "go.sum")
        copy = scratch / "gitleaks"
        shutil.copytree(source, copy)
        generator = copy / "cmd/generate/config"
        subprocess.run(["go", "mod", "edit", "-modfile=" + str(modfile), "-replace=" + UPSTREAM + "=" + str(copy)], cwd=ROOT, check=True)

        def rewrite(src, content):
            src.chmod(0o644)
            src.write_text(content)

        validator = generator / "utils/validate.go"
        rewrite(validator, '''package utils
import (
 "encoding/json"
 "os"
 "slices"
 "github.com/zricethezav/gitleaks/v8/config"
)
func Validate(r config.Rule, tp, fp []string) *config.Rule {
 for _, group := range []struct{ values []string; positive bool }{{tp,true},{fp,false}} {
  for _, text := range group.values {
   if err := json.NewEncoder(os.Stdout).Encode(struct{Rule string; Positive bool; Text string}{r.RuleID,group.positive,text}); err != nil { panic(err) }
  }
 }
 return &r
}
func ValidateWithPaths(r config.Rule, tp, fp map[string]string) *config.Rule {
 values := func(m map[string]string) []string {
  result := make([]string,0,len(m)); for _, value := range m { result = append(result,value) }; slices.Sort(result); return result
 }
 return Validate(r, values(tp), values(fp))
}
''')
        entry = generator / "main.go"
        rewrite(entry, entry.read_text().replace('"rules/config.tmpl"', json.dumps(str(generator / "rules/config.tmpl"))))
        # The upstream validator already uses generated synthetic credential strings.
        secrets = next((copy / "cmd/generate/secrets").glob("*.go"))
        rewrite(secrets, secrets.read_text().replace("return g.Generate(1)", "g.SetSeed(1)\n\treturn g.Generate(1)"))
        corpus = subprocess.check_output(
            ["go", "run", "-mod=mod", "-modfile=" + str(modfile),
             UPSTREAM + "/cmd/generate/config", str(scratch / "generated.toml")], cwd=ROOT, text=True
        )
        cases = [json.loads(line) for line in corpus.splitlines()]
        # The upstream Dropbox generators leave both fixture lists as TODO.
        for rule, token in [
            ("dropbox-short-lived-api-token", "sl." + "abc123xyz" * 15),
            ("dropbox-long-lived-api-token", "abc123xyz45" + "A" * 10 + "abc123xyz" * 4 + "def4567"),
        ]:
            cases.append({"Rule": rule, "Positive": True, "Text": 'dropbox_token="' + token + '"'})
            cases.append({"Rule": rule, "Positive": False, "Text": 'dropbox_token="' + token[:-1] + '"'})
        ids = {rule["id"] for rule in tomllib.loads(Path(__file__).with_name("gitleaks.toml").read_text())["rules"]}
        tested = {case["Rule"] for case in cases}
        if ids != tested:
            raise ValueError(f"missing: {ids - tested}, extra: {tested - ids}")
        output = Path(__file__).with_name("corpus.jsonl.gz")
        data = "".join(json.dumps(case, ensure_ascii=False) + "\n" for case in cases)
        output.write_bytes(gzip.compress(data.encode(), mtime=0))


if __name__ == "__main__":
    main()
