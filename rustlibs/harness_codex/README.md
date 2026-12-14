# Codex adapter qualification

The ABI 1.1 candidate was built from 4539377483d30ac896593cf56f68babdb1adbfcf,
integrated as b69bde609006b5959e25bf2efb7b553ffa631b50. Terminal argv and isolated
login, device login, ACP configuration and retry notices ran with the candidate,
published ABI 1.0 library and forced Go. All five published SHA-256 values
matched the manifest for lib/harness/codex/v0.1.0.

| Target | Candidate SHA-256 | Qualification |
| --- | --- | --- |
| Linux AMD64 | 56c930116f519c011d0026b46b07be6963e66fd4e18d2b8879fd099841c38d6e | Release ABI smoke, Rust release tests, Go parity and full Codex and registry packages passed. |
| Linux ARM64 | b66ee103a9b9efa03c6365c124855f50a2b687ef8f7aaf4a81862b805ef1c80c | Release ABI smoke and Go parity passed on Oracle. |
| macOS ARM64 | 7299ba0ad91bfbebe8a5c5ae8d04685717b2121fd6fbd79676c71f7a2f551046 | Release ABI smoke, Rust release tests, Go parity and strict ad hoc signature verification passed. |
| macOS AMD64 | 68c10a19ffaac8be9bf8163675688d0752c52dfcd7a4589ba6ef30fb91adacf3 | Cross-built on the Mac mini. Runtime awaits an Intel runner or Rosetta. |
| Windows AMD64 | 9edd5ad10ef6c6ad3778aab84f491049bdde89e1a05355237f0c3a714b9ef2e5 | MSVC Rust release tests and Go parity passed. |

Desktop build inputs and disk headroom are recorded in the [Claude qualification](../harness_claude/README.md).
These fixtures used isolated homes and simulated CLI login and ACP. Developer
ID signing and notarization are release gates.

## Paired Linux ARM64 setup

Oracle had 87 GiB free on December 14, 2026. The baseline was
f08ac36a39c9071fcd7e197cb2344b1bbdee3d1f and the candidate was
4539377483d30ac896593cf56f68babdb1adbfcf. Both used official PM 0.1.2 with SHA-256
e2484df09f3f2fe9fac3976b0705b615e65d94410d6b332c17a9fe2aee9dbfff.
The baseline had the official ABI 1.0 Codex library available and the candidate
had the ABI 1.1 build. The setup benchmarks stop before CLI invocation.
Each pair used the 32 MiB fixture, GOMAXPROCS=2, -test.cpu 2 and -test.benchtime
20x. The order alternated after two one-second idle readings per pair of
94/97%, 98/98%, 97/95%, 98/96%, and 97/97%.

| Benchmark | Baseline samples (ns/op) | Candidate samples (ns/op) | Baseline / candidate median (ms) | Budget (ms) |
| --- | --- | --- | ---: | ---: |
| MaterializationHome | 629828, 717923, 648816, 640272, 637010 | 629372, 656228, 663584, 649548, 654460 | 0.640 / 0.654 | 1 |
| CodexSetup/cold | 17323856, 17844324, 17017556, 18358473, 17936464 | 17610540, 17062079, 18566799, 18620573, 17430391 | 17.844 / 17.611 | 20 |
| CodexSetup/warm | 354944, 388097, 420273, 349652, 388035 | 330402, 337232, 339186, 584068, 589556 | 0.388 / 0.339 | 1 |

All candidate samples met the setup budgets. The fixture binaries had SHA-256
7792b92c8d0f17e2d5f470236a67c5ee653cd0b448e12a144878534345d46b7c for the baseline
and 8971f983728cc99bb39993395ce0dc024753264ef7be33a42f95274cd34aa368 for the candidate.
