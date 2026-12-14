# Claude adapter qualification

The ABI 1.1 candidate was built from 480ee9ae0c8f5cb592c6a9c9f1b896ef7e59c11c,
integrated as f08ac36a39c9071fcd7e197cb2344b1bbdee3d1f. Terminal argv planning,
login, auth status and logout, ACP environment, tool filtering and plugin
selection ran through the candidate. The same fixtures ran with the published
ABI 1.0 library and with forced Go. All five published SHA-256 values matched
the manifest for lib/harness/claude/v0.1.0.

| Target | Candidate SHA-256 | Qualification |
| --- | --- | --- |
| Linux AMD64 | 35a5ff7db45f7f8300cd429214dfff1abed1d6cceb38a0ed5b66e42c8a202580 | Release ABI smoke, Rust release tests, Go parity and full Claude and registry packages passed. |
| Linux ARM64 | d19bcdc6dc3b8004456bf3e3e86cc9b6aa124406b561d7b95e64fb254cf73b1b | Release ABI smoke and Go parity passed on Oracle. |
| macOS ARM64 | 538e05f6a73b9a0d3a722593ece511e0644a3c2f86fc4505afebbc1cd4c91d6e | Release ABI smoke, Rust release tests, Go parity and strict ad hoc signature verification passed. |
| macOS AMD64 | 1154a9ba2550abd16f69c95c888f9128c43b8db918f111fa50b3fc57a96e20b0 | Cross-built on the Mac mini. Runtime awaits an Intel runner or Rosetta. |
| Windows AMD64 | 4d139b4882cd66827c3e05bcd63ea94bfdb2d7bc3c24769f3f596f8dfa26f9a7 | Release ABI smoke, MSVC Rust release tests and Go parity passed. |

Linux used the release build script. The desktop builds used Rust 1.99.1 and an
offline source subset for Claude, Codex, the ABI crate and allocator with the
source release profile. Source archive SHA-256
f1a16a1616676c8db9247dd517ec5ce8526cb641a3479fac45990ac6b57f8dd7.
The Mac had 30 GiB free before and after the runs. Windows had 22.63 GiB before
and 22.42 GiB after, above the 8 GiB reserve. Oracle had 88 GiB during Claude
parity. These fixtures used isolated homes and simulated CLI login and ACP.
Developer ID signing and notarization are release gates.
