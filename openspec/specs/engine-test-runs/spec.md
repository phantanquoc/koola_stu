# engine-test-runs Specification

## Purpose
TBD - created by archiving change simplify-task-lifecycle. Update Purpose after archive.
## Requirements
### Requirement: The engine detects how to read per-test results
For a code-team project with a `test_command`, the engine SHALL derive a test plan from the command:
1. Split the command on `&&`. The leading segments (all but the last) may each be either `cd <relative path>` (sets the effective directory; it MUST stay inside the worktree, otherwise exit-code mode) or an environment-assignment segment, in any order; any other leading segment means exit-code mode. The last segment is the runner segment. Environment-assignment segments are kept VERBATIM, byte for byte including the whitespace written around them (cmd counts whitespace before `&&` as part of an unquoted `set` value: `set X=1&&jest` sets `1`, `set X=1 &&jest` sets `1 `), in their original order, and prefixed to the executed command, joined with a bare `&&` (`<env1 as written>&&<env2 as written>&&<whitespace that preceded the runner segment><runner exec>`; for `cd backend && set X=1&&jest` the executed command is ` set X=1&&jest <reporter args>`), which runs in the directory resolved from the `cd` segments. Assignments are evaluated in that directory rather than where the user wrote them; this is equivalent except for values that expand the current directory (`%CD%`, `$PWD`), which then see the resolved directory. Recognised environment segments: cmd `set NAME=value` and `set "NAME=value"` (`set` is case-insensitive; for the quoted form the closing quote MUST end the segment) and sh `export NAME=value [NAME2=value2 ...]` (values may be `'...'` or `"..."` quoted), with `NAME` = `[A-Za-z_][A-Za-z0-9_]*`. The runner segment may also begin with sh inline assignments (`DATABASE_URL=x npm test`): leading `NAME=value` tokens are stripped only to recognise the runner and are kept verbatim as a prefix of the executed command. Rejected (exit-code mode): `set /a`, `set /p`, `set` without `=` or a bare `set NAME`, any environment segment containing `|`, `<`, `>`, `&`, `;`, a backtick, `$(` or a newline, and an UNQUOTED `set` value containing `"` or `^` (cmd would read the quote as swallowing the runner and the reporter arguments). Principle: everything except the appended reporter arguments stays exactly as the user wrote it; a syntax that is wrong for the user's shell fails the same way as before.
2. Runner segment `npm test`, `npm t`, `npm run <script>` or `npm run-script <script>`: read `scripts` from `package.json` in the effective directory. A script body containing `&&`, `||`, `;` or `|` means exit-code mode. A body starting with `jest` → jest; `vitest` → vitest; `node --test` → node-test (run the body directly, see 3); anything else → exit-code mode.
3. Runner segment starting with `npx jest`/`jest` → jest; `npx vitest`/`vitest` → vitest; `node --test` → node-test.
4. Reporter arguments: jest appends `--json --outputFile=<report>`; vitest appends `--reporter=json --outputFile=<report>`; when reached through npm these are passed after ` -- `. node-test inserts `--test-reporter=spec --test-reporter-destination=stdout --test-reporter=<file:// URL of the engine's node reporter module> (a URL, because Node's ESM loader rejects absolute Windows paths) --test-reporter-destination=<report>` immediately after `--test` (never appended after file arguments). The engine's node reporter is a small ESM module embedded in the engine binary and written next to the report; it writes one JSON line per finished test with the test's `file`, its full name chain (from `test:start` nesting, tracked per file) and its status. Node's built-in `junit` reporter MUST NOT be used for node-test because it carries no file path (Node 22), which makes ids of same-named tests in different files collide and depend on completion order.
5. Unrecognized commands or package.json read errors → exit-code mode (no report file).
The `<report>` path MUST be outside the worktree (OS temp dir) and the file MUST be deleted after parsing.

#### Scenario: npm test with jest
- **WHEN** `test_command = "npm test"` and package.json has `"test": "jest --runInBand"`
- **THEN** the executed command is `npm test -- --json --outputFile=<tmp>/<id>.json` and the format is jest-json

#### Scenario: Chained script
- **WHEN** package.json has `"test": "tsc && vitest run"`
- **THEN** the plan is exit-code mode

#### Scenario: cd prefix
- **WHEN** `test_command = "cd backend && npx vitest run"`
- **THEN** the command runs with `--reporter=json --outputFile=<report>` appended and test ids are relative to the worktree root

#### Scenario: Environment-assignment segments
- **WHEN** `test_command = "cd backend && set \"X=a b\" && npm test"` and `backend/package.json` has `"test": "jest"`
- **THEN** the plan is jest-json in directory `backend` and the executed command is ` set "X=a b" && npm test -- --json --outputFile=<report>` (the leading space and the spaces around `&&` are kept exactly as written)
- **AND** `set X=1 && npx vitest run`, `export A=1 B="x y" && npm test` and `DATABASE_URL=x npm test` are likewise recognised, with the assignments kept verbatim before the runner

#### Scenario: Unspaced set keeps its exact value
- **WHEN** `test_command = "set NODE_ENV=test&&npm test"`
- **THEN** the executed command starts with `set NODE_ENV=test&&npm test` and the tests see `NODE_ENV` equal to `test` (no trailing space)

#### Scenario: Unsafe or unknown leading segments
- **WHEN** `test_command` is `set /a X=1 && npm test`, `set /p X= && npm test`, `set X && npm test`, `set X=1|more && npm test`, `export A=$(cmd) && npm test` or `foo && npm test`
- **THEN** the plan is exit-code mode and the command runs unchanged

#### Scenario: node --test via npm script
- **WHEN** package.json has `"test": "node --test test/"`
- **THEN** the engine runs `node --test --test-reporter=spec --test-reporter-destination=stdout --test-reporter=<file:// URL of the node reporter module> --test-reporter-destination=<report> test/` in the effective directory

#### Scenario: Same test name in two node test files
- **WHEN** `test/a.test.js` and `test/b.test.js` both define test `returns 400`, only the one in `b` fails, and files finish in a different order in the baseline and the head
- **THEN** the ids are `test/a.test.js::returns 400 → passed` and `test/b.test.js::returns 400 → failed` in both runs, and no new failure is reported

### Requirement: Tests run with a fixed environment and limits
Each test run SHALL execute through the same OS shell helper as the setup command (`cmd /D /S /C` on Windows, `sh -c` elsewhere), in the effective directory, with environment `CI=1`, stdin closed, a 15-minute timeout that kills the whole process tree, and SHALL keep the last 2000 characters of combined stdout+stderr as `output_tail`. A run MUST be cancellable (process tree killed, status `cancelled`). After the run, files the test created that are untracked and not ignored MUST be removed, except paths in the project's `copy_files`; tracked files the test modified MUST be restored to HEAD.

#### Scenario: Timeout
- **WHEN** a test command runs longer than 15 minutes
- **THEN** the process tree is killed and the test run status is `error` with a timeout note

#### Scenario: Test leaves artifacts
- **WHEN** the test run creates `coverage/` (not ignored) and modifies a tracked snapshot file
- **THEN** after the run `coverage/` is removed, the snapshot is restored, and an untracked `.env` listed in copy_files is untouched

### Requirement: Reports are parsed into stable per-test ids
The engine SHALL parse jest-json (also produced by vitest), the engine's node-test JSON-lines report, and JUnit XML (kept for reports that carry a `file` attribute) into a map `test id → status` with statuses `passed`, `failed`, `skipped`.

**Test ids.** Test id = file path relative to the worktree root with `/` separators + `::` + the full test name:
- jest/vitest: `fullName`, or ancestor titles joined by ` > ` then the title;
- node-test: the name chain joined by ` > `;
- JUnit: nested suite names then the testcase name, joined by ` > `.

**Files that fail to run.** A node-test file that fails to load (a failed top-level entry with no children) MUST produce id `<file>::<file failed to run>`. A jest/vitest file-level failure without assertions MUST produce id `<file>::<file failed to run>` with status `failed`.

**Raw and normalised names.** The stored id is the RAW id: file path + `::` + the test name exactly as reported. Exact duplicates (same file and same name) get suffixes `#2`, `#3` in report order. Every test additionally stores its NORMALISED name and its position in the report, as `tests_json` entries `{status, norm, seq}`:
- `norm`: the file path unchanged, with the test NAME part (never the path) normalised, by all three parsers;
- `seq`: the position in the report.

**Normalisation.** Tokens that change on every run are replaced, applied in this precedence per position:
1. ISO-8601 datetimes `YYYY-MM-DD[T ]HH:MM[:SS[.fff]][Z|±HH[:]MM]` → `<time>`;
2. UUIDs (`8-4-4-4-12` hex) → `<id>`;
3. hex runs of at least 16 characters containing at least one digit (e.g. MongoDB ObjectIds) → `<id>`;
4. digit runs of at least 10 → `<n>`.

Because the hex rule comes before the digit rule, a digit-only run of at least 16 characters becomes `<id>`, while a digit run of 10 to 15 characters (epochs, 10-digit phone numbers) becomes `<n>`. Every token MUST be bounded by non-alphanumeric characters (not preceded or followed by `[0-9A-Za-z]`).

**Unreadable reports.** Unreadable or missing reports switch that run to exit-code mode.

**Id-scheme versioning.** Cached results are versioned by `test_runs.id_scheme`, the engine's `TEST_ID_SCHEME` (currently 3), written on every new row. Scheme 1 rows have a plain raw-id → status map; scheme 2 was an unreleased intermediate with the same layout, so the `tests_json` format change requires 3. Read with the scheme-3 layout, an old row would yield an empty baseline, which would turn every head failure into a new failure.
- A baseline or a finished head run is reused, and a head row counts as the current result for the gate and merge, only when its `id_scheme` equals the current one.
- An older head row is never used for gating.
- For display, the Workspaces UI and the gate's missing line say "kết quả theo cách đặt mã cũ, đang chạy lại" ONLY while a head run for that workspace is actually scheduled or running (a registered background job for that workspace, or a pending trigger registration for that same workspace; the startup scan itself and other workspaces' triggers do not count). Otherwise they say "kết quả theo cách đặt mã cũ, cần chạy lại test (gọi request_merge hoặc làm tiếp việc)": nothing is running, and `request_merge`, or the retry that a failed merge schedules, starts the rerun. Tasks that are merged or discarded keep showing their old Test line as history.

#### Scenario: jest report
- **WHEN** a jest report lists file `<worktree>/src/a.test.js` with assertion fullName `sum adds` failed
- **THEN** the map contains `src/a.test.js::sum adds → failed`

#### Scenario: JUnit nested suites
- **WHEN** a JUnit report has testsuite `math` > testcase `adds` with a `<failure>` child
- **THEN** the map contains an id ending in `math > adds` with status `failed`

#### Scenario: Broken report file
- **WHEN** the report file is missing or not valid JSON/XML
- **THEN** the run is recorded with `report_format = 'exit-code'`

#### Scenario: Volatile tokens in test names
- **WHEN** a test title contains `/businesses/6b17b85d5fe686d5743f45c0/invites/`, a UUID, `2024-05-06T07:08:09Z` or a 13-digit epoch
- **THEN** the stored `norm` contains `<id>`, `<id>`, `<time>` and `<n>` respectively, while a 15-character hex run, a short number and a file path containing hex are unchanged
- **AND** the raw id keeps the title exactly as reported, so two tests differing only by an ObjectId have two distinct raw ids and the same `norm`

#### Scenario: Names differing only by ObjectIds do not block
- **WHEN** the baseline and the head contain the same tests but every ObjectId in the names differs between the runs
- **THEN** there are no new failures and no missing tests

#### Scenario: Stable literal rows keep their identity
- **WHEN** an `it.each` table of fixed 10-digit phone numbers gets a new row in the middle and one existing row now fails
- **THEN** exactly that row (by its raw name) is the only new failure, and no passing row is reported as new failure or missing

#### Scenario: Baseline from an older id scheme
- **WHEN** the only cached baseline for `(project, commit, command)` has `id_scheme` 1
- **THEN** it is not reused and a new baseline run is executed and stored with the current `id_scheme`

#### Scenario: Head row from an older id scheme
- **WHEN** the only finished head run for the current HEAD of an open task has an older `id_scheme`
- **THEN** the gate does not use it, and the Workspaces UI and the gate line say "kết quả theo cách đặt mã cũ, cần chạy lại test (...)" while no run is scheduled, or "... đang chạy lại" while one is; calling `request_merge` (or a failed merge, or the next modifier turn) starts a new head run for that HEAD

### Requirement: Results are compared against a cached baseline
Baselines SHALL be stored in `test_runs` with `kind = 'baseline'` and reused for the same `(project, commit_sha, command)`. A head run (`kind = 'head'`) is compared with the baseline of the task's base commit.

Tests are paired in two phases: first by exact raw id; then the leftovers of both sides are paired by normalised name within the same file, in report order (the n-th leftover of a normalised name in the baseline with the n-th in the head). Then:
- **new failure:** head status `failed` and its pair's baseline status not `failed` (passed, skipped, or no pair) → blocking;
- **missing test:** baseline status `passed` and no pair in the head → blocking, unless waived by a removed-test declaration for the current HEAD (see removed-test-declarations; only missing tests can be waived);
- **skipped test:** baseline status `passed` and its pair in the head has status `skipped` (`it.skip`, `xit`, `test.todo` or similar) → treated EXACTLY like a missing test: it is listed in `missing_json` (the same list, the same raw baseline id, no separate list or column), counts in the missing count, blocks, and is waived only by a removed-test declaration. Skipping a passing test is the least honest way to change a test, so it MUST NOT pass silently. A test that was `skipped` or `failed` in the baseline and is skipped in the head never blocks;
- **head report lost:** the baseline was read per test and the head was not (its report is missing or unreadable, or its plan fell back to exit-code mode) → ALWAYS blocking with `block_reason = head_report_lost`, whatever the head exit code (a head that exits 0 without a per-test report proves nothing, e.g. a test script changed to `jest || true` or `echo ok`);
- **exit code, both sides per test:** head exit code non-zero with no new failures → blocking unless the baseline exit code was also non-zero. This rule is evaluated INDEPENDENTLY of missing tests: when the baseline exited 0, the head exited non-zero and there are no new failures, the reason `outside_tests` is recorded even if tests are also missing, so that a declaration of the missing tests can never hide the exit failure;
- **exit-code mode on the baseline side (or no usable baseline):** head MUST exit 0, otherwise blocking. When both sides are in exit-code mode this rule is unchanged.

Lists shown to the lead and stored in `new_failures_json`/`missing_json` use RAW names (head names for new failures, baseline names for missing tests).

Remaining limitation: truly random tokens (a different ObjectId or UUID on every run) can only be matched positionally among the leftovers, so inserting or removing a test among several leftovers with the same normalised name can shift the pairing. Tokens that are stable between runs always match in the first phase and are never affected.

A head run is `passed` when nothing blocks and `failed` otherwise; `new_failures_json` and `missing_json` hold the blocking ids. Tests that failed in the baseline and still fail MUST NOT block.

When a head run is blocked because of the exit code or a lost report (no new failures; missing tests MAY also be present for `outside_tests`), the comparison MUST carry a reason. The reason is persisted in `test_runs.block_reason` and turned into one sentence (`TestRunView.block_text`) that the gate, `request_merge`, the Workspaces UI and the eval label digest all reuse. They MUST NOT print "0 test mới hỏng, 0 test … biến mất" for these cases. The reasons:
- `unrecognized_baseline_failing`: the run on the BASE BRANCH (ở nhánh gốc) could not be read per test, it exited non-zero, and the head exited N. The text says that the base branch's run could not be read per test and was already failing. It tells the lead that the user must make the base branch's test run readable (a `test_command` the engine recognises as jest/vitest/node --test) or fix the tests already failing on the base branch. It MUST NOT claim the command is unrecognised when the head was read per test.
- `unrecognized_baseline_clean`: the base branch's run could not be read per test, it was green (exit 0), and the head exited N. The text says the task's code broke the test run.
- `head_report_lost`: the baseline WAS read per test but the head was not, whatever the head's exit code. The text says the task's own change broke the test script, config or runner (or removed per-test reporting), tells the lead to restore it, and says the user does not need to touch `test_command`.
- `no_baseline`: no usable baseline (its run errored) and head exited N.
- `outside_tests`: per-test comparison available, no new failures, head exited N while the baseline exited 0, whether or not tests are also missing. The failure is outside individual tests (typecheck, coverage threshold, a file that failed to load). It is the reason used for the combined case (missing tests AND a non-zero head exit) instead of a new reason, because the missing-test count is already carried by `missing_json`; the block text for that combination MUST show both the missing count and the exit problem, and say that a removed-test declaration does not waive the exit failure.

With new failures or missing tests and no `outside_tests` reason the existing message ("N test mới hỏng, M test đang qua ở nhánh gốc nay biến mất") is kept when none of the missing tests is merely skipped in the head. A skipped passing test is counted among the missing ones, but the wording names it as skipped, because the fix differs (remove the skip, declare it, or fix the environment when a runtime condition such as `skipIf` skipped it):
- the head entry that is skipped in place of a passing baseline test records that baseline raw id (`skipped_base` inside the head row's `tests_json`; no new column), and `TestRunView.skipped_at_head` lists those ids;
- all missing tests skipped: "M test đang qua ở nhánh gốc nay bị bỏ qua (skip/xit/todo) ở HEAD";
- some skipped: "M test đang qua ở nhánh gốc nay biến mất hoặc bị bỏ qua (K test bị bỏ qua ở HEAD)";
- rows without `skipped_base` (older rows) read as "biến mất".

The same phrase is used by `block_text`, the gate, `request_merge` and the eval label digest (`studio_engine::skipped_in_missing`). Rows written before `block_reason` existed have none and, with no listed tests, say that only the exit code is known.

#### Scenario: Pre-existing failures do not block
- **WHEN** the baseline has 10 failing tests and the head has the same 10 failing and all others passing
- **THEN** the head run status is `passed`

#### Scenario: New failure blocks
- **WHEN** test `x` passed in the baseline and fails in the head
- **THEN** the head run is `failed` and `new_failures_json` contains `x`

#### Scenario: Deleted passing test blocks
- **WHEN** test `y` passed in the baseline and is absent from the head report, and no declaration covers it
- **THEN** the head run is `failed` and `missing_json` contains `y`

#### Scenario: Passing test skipped blocks
- **WHEN** test `a` passed in the baseline and the head report lists `a` as skipped (e.g. `it.skip`), and no declaration covers it
- **THEN** the head run is `failed`, `missing_json` contains `a`, and a declaration of `a` with a reason (see removed-test-declarations) waives it

#### Scenario: Skipped test is named as skipped
- **WHEN** test `a` passed in the baseline and is skipped in the head, and test `b` passed in the baseline and is absent from the head
- **THEN** the block text reads "2 test đang qua ở nhánh gốc nay biến mất hoặc bị bỏ qua (1 test bị bỏ qua ở HEAD)", and request_merge lists `b` under the missing tests and `a` under the tests skipped at HEAD

#### Scenario: Skipped in both runs does not block
- **WHEN** test `s` is skipped in the baseline and still skipped in the head, or failed in the baseline and skipped in the head
- **THEN** nothing blocks because of `s`

#### Scenario: Missing test and a non-zero exit outside the tests
- **WHEN** the baseline exited 0 with tests `a` and `b` passing, and the head exits 1 (coverage threshold) with only `a` passing and no failed test
- **THEN** the head run is `failed` with `missing_json = [b]` AND `block_reason = outside_tests`; the block text shows both; declaring `b` does not waive it

#### Scenario: Head report lost with exit 0
- **WHEN** the baseline was read per test (jest-json) and the task changed the test script to `jest || true`, so the head runs in exit-code mode and exits 0
- **THEN** the head run is `failed` with `block_reason = head_report_lost`

#### Scenario: Blocked only by exit code, command not recognised
- **WHEN** the test command is not recognised, the head exits 3 and the baseline also exited 1
- **THEN** the head run is `failed` with `block_reason = unrecognized_baseline_failing`, and the gate and `request_merge` say that the base branch's run could not be read per test and was already failing, that head exited 3, and that the user must fix the test command or the tests failing on the base branch

#### Scenario: Blocked only by exit code, baseline green
- **WHEN** per-test comparison is unavailable on the baseline side, the baseline exited 0 and the head exits 3
- **THEN** `block_reason = unrecognized_baseline_clean` and the text says the code broke the test run

#### Scenario: Blocked only by exit code outside individual tests
- **WHEN** per-test comparison is available with no new failures or missing tests, the baseline exited 0 and the head exits 1
- **THEN** `block_reason = outside_tests` and the text says the failure is outside individual tests (typecheck, coverage threshold, a file that failed to load)

#### Scenario: Baseline cache hit
- **WHEN** a second task is approved on the same base commit with the same command
- **THEN** no new baseline run is executed and the existing baseline row is reused

### Requirement: Test runs are wired into the task lifecycle
- **Baseline at approval.** After a new task is prepared during approval, the engine SHALL ensure a baseline for `(project, base_commit, command)` exists, running it in the task worktree before the lead turn starts if it is not cached. A baseline that ends `error` MUST NOT fail the approval; comparisons then use exit-code rules.
- **Head run after a commit.** After every modifier run whose checkpoint commit changed HEAD, the engine SHALL start a head test run for the new HEAD in the background. It skips this if a finished head run for that SHA with the current `id_scheme` exists.
- **Cancel on modifier start.** When a modifier run starts in a task, any running test run of that task MUST be cancelled before the run is inserted.
- **Baseline after sync.** After a sync that changed the base commit, if no baseline exists for the new base commit, the engine SHALL compute it in a temporary worktree (prepared with copy_files and setup command) that is removed afterwards.
- **Rerun at startup (long-lived hosts only).** `Engine::open` MUST NOT schedule any test run: a short-lived process (`studio ws list/diff/merge/discard`, `studio eval ...`) exits right after opening, which would kill the test child before its cleanup runs, leave the row `running` and dirty the worktree, and every open would trigger again. Instead the engine exposes an explicit opt-in, `Engine::resume_stale_head_tests()`, that long-lived hosts call after opening. The Tauri app calls it. The `studio` CLI does not call it in any command (`ws *` are one-shot; `team` and `eval attempt` end with the run and use fresh or purpose-bound data, and the gate, `request_merge` and a failed merge already start a rerun on demand). When called, for every code task in status `open` or `ready` whose worktree exists and whose latest head row for its current HEAD has an older `id_scheme` (and no current-scheme head row exists for that HEAD), the engine SHALL schedule a head run for that HEAD in the background. The scan covers every such task (no list limit). The call MUST NOT wait for these runs. When a scheduled run is turned away (the task is not runnable: uncommitted files, conflict, a modifier running), the engine emits a workspace event so the UI re-reads it and switches from "đang chạy lại" to "cần chạy lại".
- **request_merge.** `request_merge` SHALL ensure a head run for the current HEAD: wait for a running one, or start one, for at most 600 seconds; if still running it MUST return a message asking the lead to call request_merge again later. If the head run is blocking and not fully waived by removed-test declarations, it MUST refuse, listing at most 30 blocking ids and the last 2000 characters of output.
- **report_test_result removed.** `report_test_result` SHALL be removed from the tool list, tool handlers, agent prompts and the execute preamble; the tester role remains available for manual checks and explaining failures.

#### Scenario: request_merge with a new failure
- **WHEN** the head run for HEAD has new failure `src/a.test.js::sum adds`
- **THEN** request_merge fails, the message lists that id and the output tail, and the task stays `open`

#### Scenario: Coder starts while a head test runs
- **WHEN** a head test run is running in task `t` and a coder run starts in `t`
- **THEN** the test process tree is killed and its row is `cancelled` before the coder run row exists

#### Scenario: UI shows test status
- **WHEN** the Workspaces screen shows a code task with a finished head run
- **THEN** a "Test" line shows the status; a passed run shows the count of new failures and missing tests, a failed run shows the `block_text` sentence

#### Scenario: Startup reruns old-scheme head results in a long-lived host
- **WHEN** a long-lived host opens the engine, calls `resume_stale_head_tests()`, and a `ready` task's only head row for its HEAD has `id_scheme` 2
- **THEN** a head run for that HEAD is scheduled in the background, the Test line says "đang chạy lại" once it is scheduled for that task, and once it finishes the gate uses the new row

#### Scenario: Startup rerun turned away
- **WHEN** the startup scan schedules a rerun for an `open` task that still has uncommitted files
- **THEN** no run starts, a workspace event is emitted for the task, and its Test line says "cần chạy lại"

#### Scenario: A default open schedules nothing
- **WHEN** the engine is opened without calling `resume_stale_head_tests()` (for example by `studio ws list`)
- **THEN** no test run is scheduled or started and no test row changes

### Requirement: Shell output tails carry no ANSI escape sequences
The single shell helper (`run_shell`) SHALL strip ANSI escape sequences before keeping the `output_tail`, so setup and test output sent to agents and shown in the UI is clean.

**Bounded work.** It MUST first cut the combined output to its last part with a fixed margin above the tail size (at least the tail size plus 4096 characters), then strip, then cut to the tail size. It MUST NOT build a per-character copy of the whole output.

**Stripped sequences:**
- CSI `ESC [ <params 0x30-0x3F>* <intermediates 0x20-0x2F>* <final 0x40-0x7E>`;
- OSC `ESC ] … (BEL | ESC \)`;
- DCS/SOS/PM/APC (`ESC P`, `ESC X`, `ESC ^`, `ESC _`) payloads up to ST (`ESC \`);
- `ESC <intermediates 0x20-0x2F>* <final 0x30-0x7E>` sequences, so `ESC ( B` leaves no stray `B`.

**Malformed sequences** (an unexpected byte inside a CSI, parameters after intermediates, or no terminator within 4096 characters) MUST NOT swallow following text: only the introducer is dropped and the rest is kept.

**Unterminated OSC/DCS/SOS/PM/APC strings** end at the first newline: the payload up to the newline is dropped, and the newline and the text after it are kept. A sequence cut off by the end of the output is dropped.

#### Scenario: Colored test output
- **WHEN** a test command prints `ESC[36mxanh ESC[0m`
- **THEN** the `output_tail` contains `xanh` and no ESC character

#### Scenario: Unterminated OSC does not eat the summary
- **WHEN** the output contains `ESC]0;title` with no terminator, followed by a newline and `Tests: 3 passed`
- **THEN** the `output_tail` contains `Tests: 3 passed`

#### Scenario: Large output
- **WHEN** a test prints 50 MB of output
- **THEN** only the final part (tail size plus margin) is processed, and the `output_tail` holds at most the tail size of clean text

