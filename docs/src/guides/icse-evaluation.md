# ICSE evaluation and demonstration

Agentpack's candidate contribution is an external locked environment with an explainable effective configuration and evidence-graded CI contracts. Locking, external configuration flags, skill installation and environment managers are established techniques; this evaluation must test the added diagnosis value rather than claim those techniques as new.

## Reproduce the offline contribution checks

From the repository root with a qualified Agentpack installation:

```sh
python3 evaluation/icse/run.py --binary "$(command -v agentpack)"
```

On Linux with `strace`, add `--trace` to instrument process and network system calls. The runner rejects child execution, non-thread process creation and socket operations during every preflight case. File content, mode and symlink snapshots remain a separate check. This measurement covers the exercised fixtures on Linux; it does not imply measurements on other platforms.

Add `--output evaluation/icse/reports` to save sanitized clean, violated, unknown,
stale-receipt and support-export examples. The last two deliberately use a
synthetic receipt with no observed properties. The runnable external examples in
`evaluation/icse/environments` demonstrate a frozen empty environment and a local
review skill whose contract fails when its mode omits it.

The Python runner creates disposable external definitions and two relocated checkout directories. It invokes the actual built CLI, not a native agent. Its independent oracles assert:

- equal portable source identities across relocated workspaces;
- an explicit no-workspace-configuration-write contract succeeds for Claude planning;
- observed skill presence without a receipt stays unknown and returns exit 4;
- a strict Cursor workspace overlay requirement fails and returns exit 3;
- lock/definition, checkout, native-home and agentpack state contents, permissions, directories and symlink targets stay unchanged during preflight;
- authored inherited user settings and a project-native skill are rejected under controlled policy; removing those fixture inputs restores a clean result without changing the lock;
- a mismatched named skill and an incomplete receipt are rejected while the lock hash stays unchanged.

Static fixture binary-presence checks point at the built Agentpack executable for Claude and Cursor; those paths are never invoked as native agents. Real native discovery uses the separate opt-in tests below. The suite prints its actual outcomes. This is deterministic regression evidence on synthetic fixtures, not a developer study, native discovery experiment or competition benchmark. The temporary workspaces disappear after the run. The initial definition is intentionally empty to keep the offline control independent of network and package registries.

Probe tests use synthetic executable fixtures for invalid outputs, nonzero native exits, empty versions, bounded capture and cancellation. They prove adapter error handling, not native catalog discovery. Native versions outside recorded parser coverage return unknown. Default probes request no model inference, but agentpack does not monitor native network activity or every runtime write; receipts say those effects are unmeasured. Unix cancellation terminates the owned process group. Windows cancellation currently terminates the direct child; descendant-producing Windows probes are not validated.

## Standalone package verification (2026-12-28)

The `0.16.0-dev.1` candidates from `060c0d40` passed `icse-offline-contribution-fixtures-v4` on Apple Silicon and Linux ARM64. The Linux run used `--trace` for all 12 preflight checks. Both runs preserved the lock hash and portable source identity across relocation. Clean, unknown and unsupported-overlay cases exited 0, 4 and 3 with identical filesystem snapshots before and after each run. The incomplete receipt claiming complete coverage returned 5.

The signed macOS CLI also ran the Figure 1 sequence with Playwright at `f359d43`, listed MCP servers in Claude and Codex, verified staging, ejected the Claude files, removed the eject and removed the package. Fresh npm resolution selected `@playwright/mcp@0.0.88`. For the paper’s recorded runs see [the ICSE 2027 archive](../../../evaluation/icse2027/README.md).

| SHA-256 | Version | macOS ARM64 | Linux ARM64 |
| --- | --- | --- | --- |
| agentpack | 0.16.0-dev.1 | `d9b6779f69543064d71c17f2bf26d03e6f9263f1e6f7d24c158c5185816c033a` | `14bd2965f21d9598c294564478947b3c2a539c072428d611c7708cc46edb187e` |
| db | 0.1.7 | `149190f28ebf48fc8767e4eecefa3d16c6d5f355a3de86cc77472cdac3ed767a` | `78955a0b55b82992184eb4b091488a9dd24d20c07e0309543a56099b8d2a5031` |
| harness_agy | 0.1.3 | `2497b9891e2702b51bc068318201d373b861a6fe9bd997c4cb7a9d6abe69ada3` | `5f61af7f54dd7c1991f3c37adc954239a3b0d139c21fcbe5fdae5a42589796d2` |
| harness_claude | 0.1.3 | `aef125264694f5d7965a381c9dc81d3c41cca7efa6eada783cb5ba09c6848184` | `4aac6d0f0fb10559a65937065152329669f32a2ea800e3fe315f84862f9ec3e7` |
| harness_codex | 0.1.3 | `b435cbcfc36f1b3375050e87974772da03943652727019583bd8e36159f23f02` | `3607571eea47754bf2a2d90b85a41cbab8621a9c4b06694b9e462154bd7aaa50` |
| harness_cursor | 0.1.3 | `be7fa55d2422ff9f01d167c2d7724174c5903ab022f42f787ce3f21ea94d63f1` | `01cb33b62566c6104ea6ecfff51e85ed661dfeafb7f4cd7293ab1787b207f564` |
| harness_grok | 0.1.3 | `072d14de4ff821e1e9268c4027c29bf09f71314945760e388f6fff9d0856d3a4` | `74c8b6dad982909b952aebfc6183de0590976b230adac407abbe65ef865eb48b` |
| harness_omp | 0.1.2 | `80ec5b1afae8e61fc4589d06fa7fe9f6662bd6c9b719cc2c9c4575d509e92f99` | `4dbef88b09bb279e4515c328290aa0ea21621ee8411e6ba24498d4ab41e325e4` |
| harness_opencode | 0.1.3 | `5c60831cb27076eab99fe4bd4e5664f804718fbc4b677b8633109752cd2d2970` | `66c4ee6f0d7e10ac9e92e647c3e62b59639e3dc188fa9c03eea9905cd2d2d21f` |
| pm | 0.1.11 | `cf1c277a1c997d71d45144ee835c875dddda50b5d3f273482b3ba064c1ec9141` | `82c580c0ea845327f6a92c7b196025be31936e20121b844d113a5f7092bed3ce` |

## Native evidence gate

The Claude parser covers the recorded 2.1.295 inventory shape, with native runs on 2.1.296 and 2.1.312. Its accepted patch-version range is broader than those tested binaries. Plugin presence and names discovered in plugin details can be observed; source bytes/digests, ambient user skills and model use remain unknown. A malformed or truncated inventory cannot become an empty successful inventory. Skill inventory coverage remains partial, so it cannot prove complete skill absence.

The Codex 0.159.2/0.159.3 adapter uses `debug prompt-input` with a disposable HOME/CODEX_HOME, cloud skills disabled, file credential store, and a regular-file copy of staged skills. It does not copy raw user config, credentials, history or hooks. It observes positive names in native developer skill instructions; this is a **controlled projection**, not proof of the full interactive launch configuration. Symlinked skill inputs are refused. Neither adapter can prove model use or complete ambient-skill absence.

Controlled real-native positive/removed-sentinel tests passed on macOS ARM64
with Claude 2.1.296 and Codex 0.159.2, and on Linux ARM64 with Claude Code 2.1.312
and Codex 0.159.3. Both adapters observed the restored sentinel. The held-out
empty mode removed its positive observation and left the observed rule unknown.
The frozen lock and checkout remained unchanged. The retained run metadata is in
`evaluation/icse/native-evidence-linux-arm64.json`. Use `ap probe` for new
observations and the recorded parity replays for regression checks.

These tests create benign disposable inputs and isolate native homes. They request no model inference or production MCP/hook execution. They check that the known-positive sentinel appears, that its observation disappears after the authored fixture is removed, and that the fixture workspace stays unchanged. Missing observations remain unknown; this is not a general negative-discovery guarantee. A second integration test freezes an independently authored, content-hashed local skill package, restores it through the actual materialization pipeline for both targets, and confirms the native positive sentinel in both generated configurations. It exercises the full CLI probe, private receipt save and latest-receipt validation. An independently defined empty mode removes the locked skill: neither adapter emits a positive removed-sentinel observation, and a required observed contract stays unknown under partial coverage. It checks equal source identity, unchanged lock bytes and no checkout files. This passed on the same native versions. Native network/global effects are unmeasured. Native writes observed in the spike include Claude config/backups and Codex installation/migration/temp/system-skill files inside diagnostic homes. Sanitized run metadata is in `evaluation/icse/native-evidence-macos-arm64.json`; bounded stdout/stderr and process status are retained as 0600 JSON evidence under 0700 managed receipt directories, with paths on the local receipt. Support export omits these diagnostic references and raw files.

Before calling the artifact submission-ready, extend the restored-pack controlled sentinel results to held-out ambient/precedence faults and independently grounded source/override expectations, exact executable/version identities, effects and parser fixtures. Use disposable owned diagnostic roots. Do not run production hooks, MCP servers or model requests to obtain deterministic configuration evidence. OpenCode `debug config` and `debug skill` are candidates, not implemented validated support: its bootstrap/config loading may install dependencies, write config, run plugins or access remote settings. Full resolved config can contain secrets.

## Evaluation protocol

Pin the agentpack revision, native executable versions, platform and every baseline revision. Separate cold/warm runs, static reports, recorded native receipts and live observations. Write expected outcomes independently of the report, and retain clean controls and held-out fault instances.

| Experiment | Ground truth and outcome | Comparison |
| --- | --- | --- |
| External restore in two relocated checkouts | Same locked source identity; expected rendered files; no checkout config writes | Current agentpack; best-practice native external flags with a small wrapper |
| Local artifact or server collision | Authored duplicate sources and independently checked winner; diagnosis/recovery steps | Package-only checks; native diagnostics wrapper |
| Scoped rule or unsupported hook | Declared target support; visible loss/omission; no enforcement claim | Current agentpack renderer checks; Ruler on supported shared tasks |
| Required native observation unavailable | Unknown must fail required observed contract, not masquerade as absence | Native diagnostic wrapper |
| Stale receipt | Change policy, mode, generation, executable or readable ambient inputs independently; receipt rejected | Plain package hashes |
| Skill restoration | Equivalent benign skill inputs and target; restore success and drift detection | Vercel skills on overlapping tasks |
| Concurrent environments | Two projects/modes; active launch plus failed restore; previous generation remains usable | Current agentpack where equivalent |

Record detection precision/recall by fault class, clean false alarms, unknown/coverage rate, restore success, repository writes, runtime overhead and recovery steps. Unsupported baseline tasks are N/A, not failures. Do not infer productivity improvements from command counts alone. A formative, counterbalanced walkthrough with unfamiliar developers is a separate optional study; report sample, recruitment and failures honestly.

Relevant comparison sources: [Vercel skills](https://github.com/vercel-labs/skills), [Ruler](https://github.com/intellectronica/ruler), [Skilldex preprint](https://arxiv.org/abs/2604.16911), [Nix](https://nix.dev/manual/nix/2.28/command-ref/new-cli/nix3-flake.html). Credit established mechanisms. No comparative result is supplied by this guide.

## A 4:30 demo storyboard

| Time | Action | Evidence on screen |
| --- | --- | --- |
| 0:00–0:35 | Explain a team switching CLI agents while keeping project configuration untouched | Project tree and external definition/lock locations |
| 0:35–1:15 | Select one external environment and inspect generated configuration | Source ID, target, artifact origins, inheritance and planned writes; distinguish generated from observed |
| 1:15–2:00 | Restore in another checkout and run the offline fixture suite | Equal source IDs and full file-tree unchanged checks, not just Git diff |
| 2:00–2:50 | Show a controlled ambient/precedence mismatch | Native observation receipt only if live validated; otherwise explicitly recorded or unknown; package-only baseline misses authored fault |
| 2:50–3:35 | Apply one narrow recovery and check again | Concrete remedy, new generation/receipt; strict contract failure followed by supported pass |
| 3:35–4:10 | Demonstrate unsupported overlay and missing native evidence | Exit 3 versus exit 4 and actionable findings; no silent checkout writes |
| 4:10–4:30 | Show public artifact, tested-version matrix and limits | Config reproducibility is not deterministic LLM behavior; two-adapter native gate status |

Only film commands that exist in the released artifact. The deterministic runner is runnable now; native fault/recovery scenes remain contingent on real validation. Do not replace an unavailable live observation with an unlabeled mock.

The [ICSE 2027 Tool Demonstration call](https://conf.researchr.org/track/icse-2027/icse-2027-demonstrations) requires a usable public tool and a 3–5 minute video. Acceptance is not guaranteed by a completed checklist. A narrow truthful static contribution is preferable to unsupported native-observation claims.

## ICSE 2027 artifact

The [evaluation artifact](https://github.com/olegpustovit/agentpack/tree/icse2027-artifact/evaluation/icse2027), [Agentpack 0.7.6 release](https://github.com/olegpustovit/agentpack/releases/tag/v0.7.6), and [demonstration video](https://youtu.be/pB4OXBaNdCU) accompany the paper. The artifact records which results use earlier versions.
