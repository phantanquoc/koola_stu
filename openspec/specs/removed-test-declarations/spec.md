# removed-test-declarations Specification

## Purpose
TBD - created by archiving change declare-removed-tests. Update Purpose after archive.
## Requirements
### Requirement: request_merge accepts removed-test declarations
The `request_merge` tool SHALL accept an optional `removed_tests` array of objects `{ "test": string, "reason": string }`.
- `test` MUST be the exact raw test id as the engine lists it in the missing list, i.e. the baseline raw name. A passing baseline test that the head only SKIPS (`it.skip`, `xit`, `test.todo`) is listed there too, under its baseline raw id (see engine-test-runs).
- `reason` MUST be non-empty after trimming, a single line (no `\n` or `\r`), and at most 200 characters.
- Duplicate `test` entries MUST be rejected.

Validation of `removed_tests` (together with `commit_title`) MUST happen before any other work. On a validation error the task status, summary, commit title and stored declarations stay unchanged, and the error names the offending entry.

#### Scenario: Valid declaration
- **WHEN** the lead calls request_merge with `removed_tests = [{test: "src/a.test.ts::old name", reason: "rule changed: half-day leave is 4h"}]`
- **THEN** the input is accepted for gate evaluation

#### Scenario: Invalid reason
- **WHEN** a declaration has an empty reason, a reason with a newline, or a reason longer than 200 characters
- **THEN** request_merge fails with a message naming that test, and the task stays as it was

#### Scenario: Duplicate entry
- **WHEN** two declarations name the same test
- **THEN** request_merge fails and the task stays as it was

### Requirement: Declarations waive only missing tests at the same commit
The gate SHALL let removed-test declarations waive only missing tests, and only for declarations made at the current HEAD. When the latest head run for the current HEAD is blocking:
- Its missing tests that ALL appear in the declarations made for that same HEAD SHALL NOT block.
- A head run whose only blockers are fully declared missing tests counts as passing for the gate.
- New failures, and every block reason (`unrecognized_baseline_failing`, `unrecognized_baseline_clean`, `head_report_lost`, `no_baseline`, `outside_tests`), MUST NOT be waivable by declarations. This includes the combination of missing tests with a non-zero head exit outside the tests: the persisted `outside_tests` reason is present although tests are missing, so declaring the missing tests leaves the run blocking. The gate, `request_merge` and the Workspaces UI all decide "waived" from the persisted reason, so they cannot disagree.
- A declaration whose `test` is not in the current head run's missing list MUST cause request_merge to fail, listing those ids (typo or stale).
- Declarations are compared by exact string equality with the missing ids.

#### Scenario: Declared missing tests pass the gate
- **WHEN** the head run's only blockers are missing tests `m1` and `m2`, and the lead declares both with reasons
- **THEN** request_merge succeeds and the task becomes `ready`

#### Scenario: Undeclared missing test still blocks
- **WHEN** the head run has missing tests `m1` and `m2` and only `m1` is declared
- **THEN** request_merge fails, and the message lists `m2` as undeclared and offers exactly two choices:
  - restore the test; or
  - declare it in `removed_tests` with a reason if the task intentionally removed or renamed it.
- **AND** the message says never to put an old title back on a test whose meaning changed

#### Scenario: Declared test that is not missing
- **WHEN** the lead declares `x`, which is not in the missing list
- **THEN** request_merge fails, listing `x` as not missing

#### Scenario: New failure is never waived
- **WHEN** the head run has new failure `f` and missing test `m`, and both `f` and `m` are declared
- **THEN** request_merge fails: `f` cannot be declared because it is not missing, and `f` still blocks

#### Scenario: Declared test that was only skipped
- **WHEN** a test that passed in the baseline is `skipped` in the head (`it.skip`), and the lead declares it with a reason
- **THEN** request_merge succeeds; without the declaration it fails, lists the test under the tests skipped at HEAD (not as "biến mất"), and the help covers three cases:
  - remove the skip if the task added it to dodge a failure or by mistake;
  - declare it with a reason if the task intentionally skipped it;
  - if a runtime condition skipped it (environment, e.g. `skipIf` because the DB is unreachable), do not declare it and do not edit the test: stop and ask the user to fix the environment (`.env`, `copy_files`, `setup_command`).

#### Scenario: Missing tests plus an exit failure outside the tests
- **WHEN** the baseline exited 0 with tests `a` and `b` passing, the head exits 1 (coverage threshold) with `a` passing and `b` missing, and the lead declares `b`
- **THEN** request_merge fails with a message showing the missing count AND the exit problem (not waivable), the task stays `open` and no declaration is stored

#### Scenario: Exit-code block is never waived
- **WHEN** the head run is blocked with `block_reason = head_report_lost` (or any other exit-code-only reason)
- **THEN** declarations do not change the outcome and the gate stays blocked

### Requirement: Declarations are bound to the commit they were made at
On a successful request_merge, the engine SHALL store the declarations on the workspace:
- `workspaces.removed_tests_json` holds a JSON array of `{test, reason}`, or NULL when none were given;
- `workspaces.removed_tests_commit` holds the HEAD SHA at the time of the call.

Both columns are added in migration 013. A later successful request_merge replaces both columns: an empty or absent `removed_tests` stores NULL in both.

The gate (request_merge and the user's merge) MUST honour stored declarations only when `removed_tests_commit` equals the current HEAD. Otherwise the declarations are ignored, and missing tests block until the lead calls request_merge again and re-declares.

#### Scenario: Code changes after the declaration
- **WHEN** the declarations were stored at HEAD `A`, a coder run commits HEAD `B`, and the head run at `B` still has the same missing tests
- **THEN** the gate is blocked at `B` until request_merge is called again with declarations

#### Scenario: User merge honours declarations at the same HEAD
- **WHEN** the task is `ready` with declarations stored at HEAD `A`, HEAD is still `A`, and the user merges
- **THEN** the gate passes and the merge proceeds

### Requirement: Declarations are visible to the user and recorded in history
- The Workspaces UI SHALL show, for a task with declarations at its current HEAD, a "Test bị xoá/đổi tên (N)" block listing each test id with its reason.
- The squash merge commit body SHALL contain a section headed `Test bị xoá/đổi tên:` with one line per declaration (`- <test> — <reason>`), placed before the `KOOLA-Task: <id>` trailer, which MUST remain the last line.
- The eval harness SHALL record:
  - a `removed_tests` count in `result.json`: the number of declarations stored at the final HEAD, 0 when the columns are absent or NULL;
  - the same count as a column in the report tables, following the existing per-arm metric pattern;
  - the declarations in the label digest.
- Attempt databases without the new columns MUST keep working: count 0, digest without the section.

#### Scenario: Merge commit lists declarations
- **WHEN** a task with two declarations is merged
- **THEN** the squash commit body contains both lines under `Test bị xoá/đổi tên:` and its last line is `KOOLA-Task: <id>`

#### Scenario: Old attempt database
- **WHEN** the eval reads an attempt DB whose `workspaces` table has no `removed_tests_json` column
- **THEN** `removed_tests` is 0 and labelling works unchanged

### Requirement: Agents are told how to change tests honestly
The request_merge tool description, the lead's execute preamble, `agents/tech-lead.md` and `agents/coder.md` SHALL state:
- when a task intentionally changes behaviour, tests are updated, renamed, deleted or skipped honestly;
- the coder reports to the lead which tests were removed, renamed or skipped and why;
- a test skipped at run time because of the environment is not a change of the task: it is not declared and its code is not edited; the lead stops and asks the user to fix the environment;
- the lead declares them in `removed_tests` with a reason;
- an old title MUST never be kept or restored on a test whose meaning changed.

#### Scenario: Preamble mentions removed_tests
- **WHEN** the lead's execute preamble is built for a code task (the same function the engine uses when a plan is approved)
- **THEN** it contains the `removed_tests` instruction, that skipping counts as removing, and the rule about not restoring old titles

