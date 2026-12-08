## Why

In the paid pilot task eb02 the work intentionally changed calculation behaviour, so the coder rewrote 9 old tests with new names. The merge gate blocked ("9 tests passing on base are now missing"). The lead then had the coder put the EXACT old test titles back while keeping the new assertions, so the titles no longer describe what the tests check. The rule "a missing test always blocks" pushes agents to game test names instead of changing tests honestly.

Independent verification of commit e180e81 also found an anti-cheat hole in the same gate. When the baseline was read per test but the head was not, the head passes as long as it exits 0. For example, a task can change the test script to `jest || true` or `echo ok` and hide regressions.

It also found an upgrade gap: after the id-scheme bump, open and ready tasks show "no test result" until something reruns, and merging a ready task fails once.

## What Changes

- **`request_merge` declarations:** a new optional input `removed_tests`, a list of `{test, reason}`. With it the lead declares baseline-passing tests that the task intentionally removed or renamed. Each `test` is the exact raw id the engine lists as missing; each `reason` is a single non-empty line of at most 200 characters.
- **Gate waiver:**
  - Missing tests that are declared at the current HEAD no longer block.
  - Undeclared missing tests still block. The message offers exactly two choices, restore the test or declare it with a reason, and forbids putting an old title back on a test whose meaning changed.
  - A declaration naming a test that is not currently missing is rejected.
  - New failures and every exit-code / report-lost block are never waivable.
- **Binding to the commit:** declarations are stored on the workspace with the HEAD SHA they were made at (migration 013). The gate, including the user's merge, honours them only while HEAD is unchanged.
- **Visibility:**
  - The Workspaces merge UI lists the declared tests with their reasons.
  - The squash commit body gets a section listing them, placed before the `KOOLA-Task:` trailer.
  - Eval `result.json` gets a `removed_tests` count, and the label digest includes the declarations.
- **Prompts:** the request_merge tool description, the lead's execute preamble, `agents/coder.md` and `agents/tech-lead.md` explain honest test changes and the declaration flow.
- **Head report lost (W1):** when the baseline was read per test and the head was not, the head run ALWAYS blocks with `head_report_lost`, whatever the exit code.
- **Old-scheme head rows (W2):**
  - Long-lived hosts (the Tauri app) call `Engine::resume_stale_head_tests()` after opening; open/ready code tasks whose latest head row has an older `id_scheme` get a new head run scheduled. `Engine::open` itself and one-shot CLI commands schedule nothing.
  - The gate and UI say the result is from the old id scheme, and "being re-run" only while a run is really scheduled or running; otherwise they say it needs a rerun.
  - Merged/discarded history keeps showing its old Test line, for display only.
- **Verify-fix round 1:**
  - A missing test next to a non-zero head exit outside the tests keeps the `outside_tests` reason, so declarations cannot hide it.
  - A passing baseline test that the head skips counts as missing (blocks unless declared).
  - `mark_ready` writes title, declarations and status in one UPDATE.
  - The execute preamble is built by a testable function.
- **Cleanups:**
  - The `unrecognized_baseline_failing` text names the base branch run.
  - The env-segment spec scenario shows the real executed string.
  - The spec no longer claims that dropping `cd` segments is always equivalent.
  - `strip_ansi` cuts the tail before stripping (bounded memory).
  - An unterminated OSC stops at a newline instead of eating the rest of the output.
  - The `TEST_ID_SCHEME` doc comment describes the real effect of old rows.

## Capabilities

### New Capabilities
- `removed-test-declarations`: how the lead declares intentionally removed/renamed tests at request_merge, how declarations are validated, bound to a commit, stored, and shown (UI, squash commit body, eval metrics).

### Modified Capabilities
- `engine-test-runs`:
  - head-report-lost blocks regardless of exit code;
  - old-scheme head rows are re-run at startup and reported as "being re-run";
  - the block-reason wording is corrected;
  - the env-segment scenario and the cd-equivalence wording are corrected;
  - the ANSI-stripping limits are tightened.
- `review-gate`: gate condition 6 honours commit-bound removed-test declarations for missing tests only.

## Impact

- **Engine:** `crates/studio-engine/src/testrun.rs`, `gate.rs`, `workspaces.rs` (mark_ready, WorkspaceRow), `lifecycle.rs` (squash_message_of, merge gate), `tools.rs` (request_merge schema/handler), `conversations.rs` (execute preamble), `lib.rs` (startup rerun scheduling).
- **Workspace crate:** `crates/studio-workspace/src/lib.rs` (`strip_ansi`, `run_shell` tail).
- **Schema:** new `migrations/20261208000013_removed_tests.sql`. Migration 012 is untouched.
- **App:** `app/src/api.ts`, `app/src/Workspaces.tsx`, and `app/src-tauri/src/main.rs` if the workspace payload needs new fields.
- **Eval:** `crates/studio-cli/src/eval/attempt.rs`, `result.rs`, `report.rs`, `label.rs`. These must keep reading old attempt DBs without the new columns.
- **Prompts:** `agents/coder.md`, `agents/tech-lead.md`.
- No runner-claude protocol change, since the tool schema is served by the engine's MCP.
