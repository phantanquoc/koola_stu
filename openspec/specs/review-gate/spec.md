# review-gate Specification

## Purpose
TBD - created by archiving change simplify-task-lifecycle. Update Purpose after archive.
## Requirements
### Requirement: Runs record the commit they started from
Every run started inside a task workspace SHALL store the worktree's HEAD commit SHA in `runs.head_at_start` at insert time. Runs without a workspace store NULL.

#### Scenario: Reviewer run in a task
- **WHEN** a reviewer run is started with workspace `t` whose worktree HEAD is `abc123`
- **THEN** the run row has `head_at_start = 'abc123'`

### Requirement: Review verdicts bind to a commit SHA
`report_review` SHALL store the verdict with `commit_sha` set to a commit SHA (and the legacy NOT NULL `tree` column set to the same SHA). The SHA bound depends on the reporter:
- A child run (reviewer) MUST have been started in the same task (`runs.workspace_id` equals the task id); otherwise the report is refused with a message telling the lead to assign the review with the `workspace` parameter. Its verdict binds to `head_at_start`. The report MUST be refused when the worktree's current HEAD differs from `head_at_start` (message: the code changed since the review started, review again) or when an agent that can write files is running in the task.
- The lead (only allowed when the team has no read-only review role) binds to the worktree HEAD at report time.
The role rules that exist today (who may report a review) are unchanged.

#### Scenario: Code changed during review
- **WHEN** a reviewer starts at HEAD `A`, a coder commits `B` in the same task, and the reviewer then calls report_review
- **THEN** the report is refused and no verdict row is written

#### Scenario: Reviewer assigned without workspace
- **WHEN** a reviewer run without a workspace calls report_review for task `t`
- **THEN** the report is refused with a message to assign the reviewer with workspace `t`

#### Scenario: Writer running at report time
- **WHEN** a coder run is still running in task `t` and the reviewer of `t` reports
- **THEN** the report is refused

#### Scenario: Lead self-review
- **WHEN** a team without a reviewer role has its lead call report_review on task `t` at HEAD `C`
- **THEN** the verdict is stored with `commit_sha = 'C'`

### Requirement: Merge gate is decided by commits and engine test runs
The gate for a task in status `open`/`ready` with an existing worktree SHALL be OK only when all of the following hold, and each failed condition MUST appear as a Vietnamese line in `missing`:
1. No run is running in the task (except the caller's own run).
2. No unresolved conflict (`conflict_files` NULL and no merge in progress).
3. Everything is committed: no tracked file is modified or staged, and no untracked, non-ignored file exists, ignoring the project's `copy_files` and files the checkpoint commit skips (`is_junk_path`, files above the size limit).
4. The committed diff against the base commit is non-empty.
5. The latest review verdict has `commit_sha` equal to the worktree HEAD and is approved.
6. When the team is a code team and the project has a `test_command`, the latest head test run of the task with the current `id_scheme` must:
   - have `commit_sha` equal to HEAD;
   - be finished;
   - and either not be blocking, or be blocking ONLY because of missing (or skipped-passing) tests that are all covered by removed-test declarations stored for the same HEAD (`workspaces.removed_tests_commit` = HEAD; see removed-test-declarations). A run that also has a `block_reason` (including `outside_tests` next to missing tests) is never waived.

   Declarations stored at another SHA are ignored. A head row with an older `id_scheme` is never used, and its line says the result is from the old scheme: "đang chạy lại" only while a head run for the task is scheduled or running, otherwise it says the tests need to be rerun (see engine-test-runs).

Verdict rows with NULL `commit_sha` (written before this change) MUST never count as current.

#### Scenario: Uncommitted change blocks the gate
- **WHEN** a tracked file in the worktree is modified but not committed
- **THEN** the gate is not OK and `missing` contains the "còn thay đổi chưa commit" line

#### Scenario: copy_files do not block
- **WHEN** the worktree contains an untracked `.env` listed in the project's copy_files and nothing else uncommitted
- **THEN** condition 3 passes

#### Scenario: Review on an older commit
- **WHEN** the latest approved review has `commit_sha = A` and HEAD is `B`
- **THEN** the gate is not OK and says no review approves the current code

#### Scenario: Legacy verdict
- **WHEN** the only review verdict has `commit_sha` NULL
- **THEN** the gate treats the review as missing

#### Scenario: Declared missing tests at the same HEAD
- **WHEN** the head run at HEAD `A` is blocking only with missing tests `m1`, `m2`, and the workspace stores declarations for exactly `m1`, `m2` with `removed_tests_commit = A`
- **THEN** condition 6 passes

#### Scenario: Declarations from an older HEAD
- **WHEN** the declarations were stored at `A` and HEAD is now `B` with the same missing tests
- **THEN** condition 6 fails and the line says the missing tests are not declared for the current code

### Requirement: Fingerprints are removed
The content fingerprint mechanism (`fingerprint`, `fingerprint_excluding`, `direct_fingerprint`, `TempIndex`, temp-index sweeping) SHALL be deleted; no code path may write a temporary git index to judge verdict currency.

#### Scenario: No temp index files
- **WHEN** gates and verdicts are computed for a task
- **THEN** no `studio-fp-*` temporary index file is created under the repository's git dir

