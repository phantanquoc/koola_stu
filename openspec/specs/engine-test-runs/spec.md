# engine-test-runs Specification

## Purpose
TBD - created by archiving change simplify-task-lifecycle. Update Purpose after archive.
## Requirements
### Requirement: The engine detects how to read per-test results
For a code-team project with a `test_command`, the engine SHALL derive a test plan from the command:
1. Split the command on `&&`. Leading segments of the form `cd <relative path>` set the effective directory (it MUST stay inside the worktree; otherwise exit-code mode). Exactly one remaining segment is the runner segment; more than one remaining segment means exit-code mode.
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
The engine SHALL parse jest-json (also produced by vitest), the engine's node-test JSON-lines report, and JUnit XML (kept for reports that carry a `file` attribute) into a map `test id → status` with statuses `passed`, `failed`, `skipped`. Test id = file path relative to the worktree root with `/` separators + `::` + the full test name (jest/vitest `fullName`, or ancestor titles joined by ` > ` then title; node-test name chain joined by ` > `; JUnit nested suite names then testcase name joined by ` > `). A node-test file that fails to load (a failed top-level entry with no children) MUST produce id `<file>::<file failed to run>`. A jest/vitest file-level failure without assertions MUST produce id `<file>::<file failed to run>` with status `failed`. Duplicate ids get suffixes `#2`, `#3` in report order. Unreadable or missing reports switch that run to exit-code mode.

#### Scenario: jest report
- **WHEN** a jest report lists file `<worktree>/src/a.test.js` with assertion fullName `sum adds` failed
- **THEN** the map contains `src/a.test.js::sum adds → failed`

#### Scenario: JUnit nested suites
- **WHEN** a JUnit report has testsuite `math` > testcase `adds` with a `<failure>` child
- **THEN** the map contains an id ending in `math > adds` with status `failed`

#### Scenario: Broken report file
- **WHEN** the report file is missing or not valid JSON/XML
- **THEN** the run is recorded with `report_format = 'exit-code'`

### Requirement: Results are compared against a cached baseline
Baselines SHALL be stored in `test_runs` with `kind = 'baseline'` and reused for the same `(project, commit_sha, command)`. A head run (`kind = 'head'`) is compared with the baseline of the task's base commit:
- new failure: head status `failed` and baseline status not `failed` (passed, skipped or absent) → blocking;
- missing test: baseline status `passed` and id absent from head → blocking;
- head exit code non-zero with no new failures and no missing tests → blocking unless the baseline exit code was also non-zero;
- exit-code mode on either side (or no usable baseline): head MUST exit 0, otherwise blocking.
A head run is `passed` when nothing blocks and `failed` otherwise; `new_failures_json` and `missing_json` hold the blocking ids. Tests that failed in the baseline and still fail MUST NOT block.

#### Scenario: Pre-existing failures do not block
- **WHEN** the baseline has 10 failing tests and the head has the same 10 failing and all others passing
- **THEN** the head run status is `passed`

#### Scenario: New failure blocks
- **WHEN** test `x` passed in the baseline and fails in the head
- **THEN** the head run is `failed` and `new_failures_json` contains `x`

#### Scenario: Deleted passing test blocks
- **WHEN** test `y` passed in the baseline and is absent from the head report
- **THEN** the head run is `failed` and `missing_json` contains `y`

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
- **THEN** a "Test" line shows the status and the count of new failures and missing tests

