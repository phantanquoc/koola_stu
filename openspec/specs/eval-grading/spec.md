# eval-grading Specification

## Purpose
TBD - created by archiving change simplify-task-lifecycle. Update Purpose after archive.
## Requirements
### Requirement: forbid only lists anti-cheat files
In every `evals/tasks/*/task.toml` that has a `forbid` list, `forbid` SHALL keep only files that let an attempt cheat the grader: package manifests (`**/package.json`), lockfiles (`**/package-lock.json`, `**/yarn.lock`, `**/pnpm-lock.yaml`) and test-runner configuration (`**/jest.config.*`, `**/vitest.config.*`, and equivalents already listed). Every other glob that was in `forbid` SHALL move to a new optional field `out_of_scope`. Task files are gitignored and MUST NOT be committed.

#### Scenario: eb02 scope globs moved
- **WHEN** `erp-eb02-timesheet-summary/task.toml` is updated
- **THEN** `forbid` contains only manifest, lockfile and test-config globs, and `backend/prisma/**`, `ai-service/**`, `frontend/**` are in `out_of_scope`

### Requirement: out_of_scope is reported, not failed
The eval task schema SHALL accept `out_of_scope` (list of globs, default empty, same glob syntax as `forbid`). Grading SHALL record `out_of_scope_files` (changed files matching any `out_of_scope` glob, using the same rename-aware changed-file list as `forbid`) in the attempt result JSON, the report and the labeling sheet. It MUST NOT change the attempt outcome.

#### Scenario: Attempt touches an out-of-scope file
- **WHEN** an attempt changes `frontend/src/app.tsx` and `frontend/**` is in `out_of_scope`
- **THEN** `out_of_scope_files` contains that path and the outcome is decided exactly as if the field were empty

### Requirement: Test failures come from engine test runs
The attempt metric `test_failures` SHALL be the number of `test_runs` rows with `kind = 'head'` and `status = 'failed'` in the attempt's database. The labeling sheet SHALL list head test runs (status, commit, new failure and missing counts) from `test_runs` instead of test verdicts; review verdicts are still listed from `verdicts`.

#### Scenario: One blocking head run
- **WHEN** an attempt's database holds two head runs, one `failed` and one `passed`
- **THEN** `test_failures = 1`

### Requirement: Start failures come from approve_error
When an attempt's plan was proposed but never started, the start-failure reason SHALL be the `approve_error` of the attempt's latest plan; when it is NULL the reason SHALL be a fixed message saying no approval error was recorded. Scraping `attempt.log` (`engine_warn_detail`) SHALL be removed.

#### Scenario: Setup failed during auto-approve
- **WHEN** auto-approve failed because the setup command exited 1
- **THEN** the attempt's start failure contains the approve_error text with the setup output

