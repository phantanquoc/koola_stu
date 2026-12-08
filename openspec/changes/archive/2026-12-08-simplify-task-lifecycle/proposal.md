## Why

The task lifecycle (approve → work → test/review gate → merge) has become hard to finish and keeps producing new bugs because three mechanisms double or blur every operation: a second "direct" mode that edits the user's repo in place, content fingerprints (temp index) that stand in for commits, and agents that self-report test results. Real runs got stuck on pre-existing failing tests (pilot2 eb02: 10 failures, cb01: 4), approval errors were swallowed, reviews could approve code that changed while they ran, and one global lock serialized every project. Industry practice (one branch/worktree per task, approvals bound to a commit SHA, the harness runs tests and compares against a baseline, squash merge) is simpler and removes these failure classes at the root.

## What Changes

- **BREAKING** Remove direct mode entirely: every task is one `studio/<name>` branch + one git worktree. Old `mode='direct'` workspaces that are open/ready become `discarded` (history only, files untouched). Tauri commands `commit_direct`, `revert_direct`, `direct_changes` and their `api.ts` wrappers are removed; the approve dialog no longer offers a mode.
- **BREAKING** Runner protocol bumped 3 → 4 on both sides; `git_read_only` / `gitReadOnly` removed.
- Remove content fingerprints (`fingerprint`, `fingerprint_excluding`, `TempIndex`, `direct_fingerprint`): verdicts bind to the commit SHA. Runs record `head_at_start`; a child reviewer's verdict is refused if HEAD moved during its run.
- Replace the global `direct_lock` with a per-project lock so projects never wait on each other.
- Only agents that can modify flip a `ready` task back to `open`.
- The engine runs the project's test command itself: detects jest / vitest / `node --test`, adds a machine-readable reporter, parses per-test results, compares against a cached baseline of the base commit, and blocks only on NEW failures, missing tests, or a new non-zero exit. **BREAKING** tool `report_test_result` is removed; the tester becomes an optional helper role.
- Plan approval becomes atomic: new plan status `approving`, `plans.approve_error` recorded and shown on every failure (manual and auto-approve), startup reconciliation, `workspaces.prepared_at` for re-preparing half-set-up worktrees, used task names refused at proposal time.
- Merge becomes a squash commit that runs the repo's hooks, with a lead-written `commit_title` and a `KOOLA-Task: <workspace id>` trailer; already-merged detection by trailer or ancestry.
- The runner guard blocks git commands that target outside the worktree (`-C`, `--git-dir`, `--work-tree`, `GIT_DIR`, `GIT_WORK_TREE`, `cd`/`pushd` out then git) and write forms of `config`, `tag`, `notes`, `replace`, `stash`.
- Eval harness: `forbid` lists keep only anti-cheat files; new `out_of_scope` field and metric; test failures and labels read from `test_runs`; start-failure reasons come from `approve_error`.

## Capabilities

### New Capabilities
- `task-workspace-lifecycle`: how an approved plan becomes a worktree task, how tasks are locked, prepared, merged (squash) and how legacy direct tasks are treated.
- `review-gate`: how review verdicts bind to commits and what the merge gate requires.
- `engine-test-runs`: how the engine detects, runs, parses and compares tests against a baseline.
- `agent-git-guard`: which git commands the runner guard refuses for agents working in a worktree.
- `eval-grading`: how the eval harness grades attempts (forbid, out_of_scope, test failures, start failures).

### Modified Capabilities
<!-- openspec/specs/ is empty: no existing capability specs to modify. -->

## Impact

- **Rust crates**: `studio-engine` (`lib.rs`, `conversations.rs`, `gate.rs`, `lifecycle.rs`, `workspaces.rs`, `files.rs`, `tools.rs`, new `testrun.rs`, delete `direct.rs`, tests incl. delete `tests/direct.rs`), `studio-workspace` (delete `direct.rs`, trim `task.rs`, `lib.rs` merge → squash), `studio-core` (`protocol.rs`), `studio-runtime` (`claude_sdk.rs` protocol version), `studio-cli` (`main.rs`, `eval/attempt.rs`, `eval/label.rs`, `eval/result.rs`, eval task schema).
- **Migrations**: `009` (runs.head_at_start, verdicts.commit_sha, legacy direct tasks → discarded), `010` (test_runs table), `011` (plans.approve_error, workspaces.prepared_at, workspaces.commit_title). The plan status `approving` is a new value of an existing TEXT column (no CHECK constraints exist).
- **Runner** (`runner-claude/src`): `guard.ts`, `guard.test.ts`, `protocol.ts`, `run.ts`.
- **App**: `app/src-tauri/src/main.rs`, `app/src/api.ts`, `Workspaces.tsx`, `Chat.tsx`.
- **Agent prompts**: `agents/tester.md`, `agents/coder.md`, `agents/tech-lead.md`, `agents/reviewer.md` (report_test_result removed).
- **Eval data**: 8 `evals/tasks/*/task.toml` files (gitignored, never committed).
- Users' repos: merges now land as one squash commit per task and run commit hooks.
