# engine-test-runs Specification

## Purpose
TBD - created by archiving change simplify-task-lifecycle. Update Purpose after archive.
## Requirements
### Requirement: The engine detects how to read per-test results
For a code-team project with a `test_command`, the engine SHALL derive a test plan from the command:
1. Split the command on `&&`. The leading segments (all but the last) may each be either `cd <relative path>` (sets the effective directory; it MUST stay inside the worktree, otherwise exit-code mode) or an environment-assignment segment, in any order; any other leading segment means exit-code mode. The last segment is the runner segment. Environment-assignment segments are kept VERBATIM, byte for byte including the whitespace written around them (cmd counts whitespace before `&&` as part of an unquoted `set` value: `set X=1&&jest` sets `1`, `set X=1 &&jest` sets `1 `), in their original order, and prefixed to the executed command, joined with a bare `&&` (`<env1 as written>&&<env2 as written>&&<whitespace that preceded the runner segment><runner exec>`; for `cd backend && set X=1&&jest` the executed command is ` set X=1&&jest <reporter args>`), which runs in the directory resolved from the `cd` segments (assignments do not depend on the directory, so dropping the `cd` segments is equivalent). Recognised environment segments: cmd `set NAME=value` and `set "NAME=value"` (`set` is case-insensitive; for the quoted form the closing quote MUST end the segment) and sh `export NAME=value [NAME2=value2 ...]` (values may be `'...'` or `"..."` quoted), with `NAME` = `[A-Za-z_][A-Za-z0-9_]*`. The runner segment may also begin with sh inline assignments (`DATABASE_URL=x npm test`): leading `NAME=value` tokens are stripped only to recognise the runner and are kept verbatim as a prefix of the executed command. Rejected (exit-code mode): `set /a`, `set /p`, `set` without `=` or a bare `set NAME`, any environment segment containing `|`, `<`, `>`, `&`, `;`, a backtick, `$(` or a newline, and an UNQUOTED `set` value containing `"` or `^` (cmd would read the quote as swallowing the runner and the reporter arguments). Principle: everything except the appended reporter arguments stays exactly as the user wrote it; a syntax that is wrong for the user's shell fails the same way as before.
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
- **THEN** the plan is jest-json in directory `backend` and the executed command is `set "X=a b" && npm test -- --json --outputFile=<report>`
- **AND** `set X=1 && npx vitest run`, `export A=1 B="x y" && npm test` and `DATABASE_URL=x npm test` are likewise recognised, with the assignments kept verbatim before the runner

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
The engine SHALL parse jest-json (also produced by vitest), the engine's node-test JSON-lines report, and JUnit XML (kept for reports that carry a `file` attribute) into a map `test id → status` with statuses `passed`, `failed`, `skipped`. Test id = file path relative to the worktree root with `/` separators + `::` + the full test name (jest/vitest `fullName`, or ancestor titles joined by ` > ` then title; node-test name chain joined by ` > `; JUnit nested suite names then testcase name joined by ` > `). A node-test file that fails to load (a failed top-level entry with no children) MUST produce id `<file>::<file failed to run>`. A jest/vitest file-level failure without assertions MUST produce id `<file>::<file failed to run>` with status `failed`. The stored id is the RAW id (file path + `::` + the test name exactly as reported; exact duplicates, same file and same name, get suffixes `#2`, `#3` in report order). Every test additionally stores its NORMALISED name (`norm`: the file path unchanged, the test NAME part, never the path, normalised by all three parsers) and its position in the report (`seq`), as `tests_json` entries `{status, norm, seq}`. Normalisation replaces tokens that change on every run, applied in this precedence per position: ISO-8601 datetimes `YYYY-MM-DD[T ]HH:MM[:SS[.fff]][Z|±HH[:]MM]` → `<time>`; UUIDs (`8-4-4-4-12` hex) → `<id>`; hex runs of at least 16 characters containing at least one digit (e.g. MongoDB ObjectIds) → `<id>`; digit runs of at least 10 → `<n>`. Because the hex rule comes before the digit rule, a digit-only run of at least 16 characters becomes `<id>`, while a digit run of 10 to 15 characters (epochs, 10-digit phone numbers) becomes `<n>`. Every token MUST be bounded by non-alphanumeric characters (not preceded or followed by `[0-9A-Za-z]`). Unreadable or missing reports switch that run to exit-code mode. Cached results are versioned by `test_runs.id_scheme` (the engine's `TEST_ID_SCHEME`, currently 3, written on every new row; scheme 1 rows have a plain raw-id → status map, scheme 2 was an unreleased intermediate with the same layout, so the `tests_json` format change requires 3): a baseline or finished head run is reused, and a head row is returned by `latest_test_run` (so the gate and merge see it), only when its `id_scheme` equals the current one; older rows count as "no current result" and are recomputed.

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
- **WHEN** the only finished head run for the current HEAD has an older `id_scheme`
- **THEN** the gate reports no result for the current code, `latest_test_run` returns nothing, and `start_head_run` runs the tests again

### Requirement: Results are compared against a cached baseline
Baselines SHALL be stored in `test_runs` with `kind = 'baseline'` and reused for the same `(project, commit_sha, command)`. A head run (`kind = 'head'`) is compared with the baseline of the task's base commit:
Tests are paired in two phases: first by exact raw id; then the leftovers of both sides are paired by normalised name within the same file, in report order (the n-th leftover of a normalised name in the baseline with the n-th in the head). Then:
- new failure: head status `failed` and its pair's baseline status not `failed` (passed, skipped, or no pair) → blocking;
- missing test: baseline status `passed` and no pair in the head → blocking;
Lists shown to the lead and stored in `new_failures_json`/`missing_json` use RAW names (head names for new failures, baseline names for missing tests). Remaining limitation: truly random tokens (a different ObjectId or UUID on every run) can only be matched positionally among the leftovers, so inserting or removing a test among several leftovers with the same normalised name can shift the pairing; tokens that are stable between runs always match in the first phase and are never affected.
- head exit code non-zero with no new failures and no missing tests → blocking unless the baseline exit code was also non-zero;
- exit-code mode on either side (or no usable baseline): head MUST exit 0, otherwise blocking.
A head run is `passed` when nothing blocks and `failed` otherwise; `new_failures_json` and `missing_json` hold the blocking ids. Tests that failed in the baseline and still fail MUST NOT block.

When a head run is blocked ONLY because of the exit code (no new failures, no missing tests), the comparison MUST carry a reason, persisted in `test_runs.block_reason` and turned into one sentence (`TestRunView.block_text`) that the gate, `request_merge` and the Workspaces UI all reuse (they MUST NOT print "0 test mới hỏng, 0 test … biến mất" for these cases):
- `unrecognized_baseline_failing`: the BASELINE could not be read per test (test command not recognised as jest/vitest/node --test, or its report was unreadable), head exited N and the baseline also exited non-zero. The text says so plainly and tells the lead that the user must fix the project's `test_command` so the engine recognises jest/vitest/node --test, or fix the tests already failing on the base branch.
- `unrecognized_baseline_clean`: the baseline could not be read per test, it was green (exit 0), head exited N: the code broke the test command.
- `head_report_lost`: the baseline WAS read per test but the head was not (its report is missing or unreadable) and head exited N: the task's own change broke the test script, config or runner; the text tells the lead to restore it and that the user does not need to touch `test_command`.
- `no_baseline`: no usable baseline (its run errored) and head exited N.
- `outside_tests`: per-test comparison available, no new failures or missing tests, head exited N while the baseline exited 0: the failure is outside individual tests (typecheck, coverage threshold, a file that failed to load).
With new failures or missing tests the existing message ("N test mới hỏng, M test đang qua ở nhánh gốc nay biến mất") is kept. Rows written before `block_reason` existed have none and, with no listed tests, say that only the exit code is known.

#### Scenario: Pre-existing failures do not block
- **WHEN** the baseline has 10 failing tests and the head has the same 10 failing and all others passing
- **THEN** the head run status is `passed`

#### Scenario: New failure blocks
- **WHEN** test `x` passed in the baseline and fails in the head
- **THEN** the head run is `failed` and `new_failures_json` contains `x`

#### Scenario: Deleted passing test blocks
- **WHEN** test `y` passed in the baseline and is absent from the head report
- **THEN** the head run is `failed` and `missing_json` contains `y`

#### Scenario: Blocked only by exit code, command not recognised
- **WHEN** the test command is not recognised, the head exits 3 and the baseline also exited 1
- **THEN** the head run is `failed` with `block_reason = unrecognized_baseline_failing`, and the gate and `request_merge` state that per-test comparison was unavailable, that head exited 3, and that the user must fix `test_command` or the tests failing on the base branch

#### Scenario: Blocked only by exit code, baseline green
- **WHEN** per-test comparison is unavailable, the baseline exited 0 and the head exits 3
- **THEN** `block_reason = unrecognized_baseline_clean` and the text says the code broke the test command

#### Scenario: Blocked only by exit code outside individual tests
- **WHEN** per-test comparison is available with no new failures or missing tests, the baseline exited 0 and the head exits 1
- **THEN** `block_reason = outside_tests` and the text says the failure is outside individual tests (typecheck, coverage threshold, a file that failed to load)

#### Scenario: Baseline cache hit
- **WHEN** a second task is approved on the same base commit with the same command
- **THEN** no new baseline run is executed and the existing baseline row is reused

### Requirement: Test runs are wired into the task lifecycle
- After a new task is prepared during approval, the engine SHALL ensure a baseline for `(project, base_commit, command)` exists (run it in the task worktree before the lead turn starts if not cached). A baseline that ends `error` MUST NOT fail the approval; comparisons then use exit-code rules.
- After every modifier run whose checkpoint commit changed HEAD, the engine SHALL start a head test run for the new HEAD in the background (skip if a finished head run for that SHA exists).
- When a modifier run starts in a task, any running test run of that task MUST be cancelled before the run is inserted.
- After a sync that changed the base commit, if no baseline exists for the new base commit, the engine SHALL compute it in a temporary worktree (prepared with copy_files and setup command) that is removed afterwards.
- `request_merge` SHALL ensure a head run for the current HEAD: wait for a running one, or start one, for at most 600 seconds; if still running it MUST return a message asking the lead to call request_merge again later. If the head run is blocking it MUST refuse, listing at most 30 blocking ids and the last 2000 characters of output.
- `report_test_result` SHALL be removed from the tool list, tool handlers, agent prompts and the execute preamble; the tester role remains available for manual checks and explaining failures.

#### Scenario: request_merge with a new failure
- **WHEN** the head run for HEAD has new failure `src/a.test.js::sum adds`
- **THEN** request_merge fails, the message lists that id and the output tail, and the task stays `open`

#### Scenario: Coder starts while a head test runs
- **WHEN** a head test run is running in task `t` and a coder run starts in `t`
- **THEN** the test process tree is killed and its row is `cancelled` before the coder run row exists

#### Scenario: UI shows test status
- **WHEN** the Workspaces screen shows a code task with a finished head run
- **THEN** a "Test" line shows the status; a passed run shows the count of new failures and missing tests, a failed run shows the `block_text` sentence

### Requirement: Shell output tails carry no ANSI escape sequences
The single shell helper (`run_shell`) SHALL strip ANSI escape sequences from the combined output before taking the `output_tail`, so setup and test output sent to agents and shown in the UI is clean. Stripped: CSI `ESC [ <params 0x30-0x3F>* <intermediates 0x20-0x2F>* <final 0x40-0x7E>`, OSC `ESC ] … (BEL | ESC \)`, DCS/SOS/PM/APC (`ESC P`, `ESC X`, `ESC ^`, `ESC _`) payloads up to ST (`ESC \`), and `ESC <intermediates 0x20-0x2F>* <final 0x30-0x7E>` sequences (so `ESC ( B` leaves no stray `B`). A malformed sequence (an unexpected byte inside a CSI, parameters after intermediates, or no terminator within 4096 characters) MUST NOT swallow following text: only its introducer is dropped and the rest is kept; a sequence cut off by the end of the output is dropped.

#### Scenario: Colored test output
- **WHEN** a test command prints `ESC[36mxanh ESC[0m`
- **THEN** the `output_tail` contains `xanh` and no ESC character

