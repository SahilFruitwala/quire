# Working on Quire with AI agents

Read [CONTRIBUTING.md](CONTRIBUTING.md) and [docs/CLEAN_ROOM.md](docs/CLEAN_ROOM.md) first. They apply to every agent, and to subagents in full.

## Orchestrator and subagents

Every task is run by an orchestrator that delegates the implementation to subagents.

- **Model:** run subagents on Sonnet at high effort. Name the model and the effort explicitly when you start one; do not rely on a default.
- **The orchestrator decides; the subagent executes.** The orchestrator reproduces the problem, finds the cause, sets the scope and checks the result before anything is committed. Do not delegate the diagnosis and accept the conclusion unread.
- **A brief stands on its own.** A subagent starts with no context, so the brief carries everything it needs:
  - the goal in one sentence, and what done looks like;
  - the evidence: measurements, repro steps, and the files, functions and line ranges involved;
  - the decisions already made, and the D-numbers to read (`docs/DECISIONS.md`);
  - the exact commands to run, and the numbers to report back;
  - what is out of scope.
- **Keep subagents in scope.** A brief names the files a subagent may change. A subagent does not refactor, rename, reformat or "improve" code outside the task; does not add dependencies; does not change public API, `deny.toml`, CI or release files; and does not commit, push or open pull requests. It stops and reports when the task needs anything beyond the brief, rather than widening it.
- **Report, don't decide.** A subagent reports what it changed (files and why), the tests it added, the commands it ran with their results, and anything it found but did not touch. The orchestrator reviews the diff, reruns the checks, and commits.
- **Clean room:** every brief repeats that MuPDF, Ghostscript, Poppler, PDFium and any GPL, AGPL, LGPL or MPL source must not be read, and that filemite's MuPDF engine-layer code must not be ported (black-box comparison is fine).

## Checks before a commit

The usual set from CONTRIBUTING.md: `cargo fmt --all --check`, `cargo clippy --workspace -- -D warnings`, `cargo test --workspace`, and `./scripts/build-wasm.sh` for the 2.625 MiB WASM limit. Report every check that could not run, and why.
