## 1. Schema and engine model

- [x] 1.1 Before editing Rust, confirm no `runs` rows have status='running' in `.studio/cli.db` or `%APPDATA%\internal.agentstudio.desktop\studio.db`.
- [x] 1.2 Add `migrations/20261208000013_removed_tests.sql`: `workspaces.removed_tests_json TEXT NULL`, `workspaces.removed_tests_commit TEXT NULL`. Do NOT modify migration 012. Use LF line endings.
- [x] 1.3 Extend `WorkspaceRow` (workspaces.rs column list) with the two fields. Add a `RemovedTest { test, reason }` type with serde, and a parser that treats NULL or invalid JSON as "no declarations".
- [x] 1.4 Add syntactic validation `validate_removed_tests`, following the `validate_commit_title` style:
  - the input is an array of objects with exactly `test` and `reason`;
  - `test` is non-empty;
  - `reason` is trimmed, non-empty, a single line, at most 200 characters;
  - there are no duplicate `test` values.

  Error messages are in Vietnamese and name the offending entry.

## 2. Gate and comparison

- [x] 2.1 In `compare()` (testrun.rs): when the baseline is per-test and the head format is exit-code, always block with `head_report_lost`, whatever the exit code (W1). Both sides exit-code stays unchanged.
- [x] 2.2 Fix the `unrecognized_baseline_failing` text in `block_message` (S4): it must say the base branch's run (ở nhánh gốc) could not be read per test and was already failing, and must not claim the command is unrecognised when the head was read. Adjust `unrecognized_baseline_clean` similarly.
- [x] 2.3 Correct the `TEST_ID_SCHEME` doc comment (S7): with the scheme-3 layout an old row would read as an empty baseline, which turns head failures into new failures.
- [x] 2.4 Add a pure waiver function over `(TestRunView, declarations)`. It returns waived or not and the undeclared missing ids. It is waived only when there are no new failures, no `block_reason`, and every missing id is declared.
- [x] 2.5 Gate (gate.rs):
  - take declarations as an explicit input;
  - use the stored ones only when `removed_tests_commit` == HEAD;
  - produce the undeclared-missing line plus the fixed two-choice instruction, including the "never restore an old title on a test whose meaning changed" rule;
  - produce the stale-declaration line when the stored SHA ≠ HEAD.
- [x] 2.6 Old-scheme head row display (W2): when there is no current-scheme head row for HEAD but an older-scheme row exists, the gate line says the result is from the old scheme: "đang chạy lại" only while a run for that task is scheduled or running, otherwise "cần chạy lại test (…)" (see 9.3, 10.3). Expose `stale_scheme` and `rerunning` on `TestRunView` for the UI. ← (verify: declarations never waive new failures or any block_reason; W1 head_report_lost blocks with exit 0; stale/other-SHA declarations are ignored)

## 3. request_merge, merge and startup

- [x] 3.1 tools.rs: add `removed_tests` to the request_merge input schema (array of `{test, reason}`, `additionalProperties: false`) and parse it in the handler. Update the tool description: honest test changes; declare intentionally removed or renamed tests with a reason; never restore old titles.
- [x] 3.2 `mark_ready` (workspaces.rs), in this order:
  1. validate `commit_title` and `removed_tests` first;
  2. ensure the head run;
  3. evaluate the gate with the candidate declarations bound to the current HEAD;
  4. reject declared ids that are not in the head run's missing list, listing them;
  5. on success persist `commit_title`, `removed_tests_json`/`removed_tests_commit` (NULL when none) and status `ready`.

  On any error nothing is written.
- [x] 3.3 User merge (lifecycle.rs): the gate uses the stored declarations when the SHA equals HEAD.
- [x] 3.4 `squash_message_of`: add a `Test bị xoá/đổi tên:` section (`- <test> — <reason>`) before the trailer when declarations are stored for the merged HEAD. `KOOLA-Task: <id>` stays the last line.
- [x] 3.5 Startup rerun (W2): `Engine::resume_stale_head_tests()` (opt-in, called only by the Tauri app after `Engine::open`; `open` itself schedules nothing, see 9.2) schedules background head runs through the existing `spawn_head_trigger` / `start_head_run` path. Target open/ready code tasks with an existing worktree whose current HEAD has an older-scheme head row and no current-scheme row. Startup must not wait. ← (verify: rerun goes through lock_and_quiesce/job dedupe; nothing touches merged/discarded tasks)
- [x] 3.6 conversations.rs execute preamble: next to the `commit_title` instruction, add the `removed_tests` instruction and the old-title rule.

## 4. Shell output

- [x] 4.1 `strip_ansi` / `run_shell` (studio-workspace/src/lib.rs), S6:
  - cut to the last (tail + 4096) characters on a char boundary before stripping; then strip; then cut to the tail;
  - no `Vec<char>` of the whole output;
  - unterminated OSC/DCS/SOS/PM/APC ends at the first newline, keeping the newline and the text after it.

## 5. UI

- [x] 5.1 `app/src/api.ts`: add the declarations (`removed_tests: {test, reason}[] | null`, `removed_tests_commit`) to the workspace type, plus the `stale_scheme` flag on `TestRun`. Update `app/src-tauri/src/main.rs` if the payload is built there.
- [x] 5.2 `app/src/Workspaces.tsx`:
  - show a "Test bị xoá/đổi tên (N)" block listing each id and its reason, when declarations are stored for the current HEAD;
  - the Test line shows "kết quả theo cách đặt mã cũ, đang chạy lại" when `stale_scheme` and `rerunning`, otherwise "… cần chạy lại test (…)";
  - merged/discarded tasks keep their last Test line.

## 6. Eval

- [x] 6.1 `attempt.rs` / `result.rs`: add a `removed_tests` count to the attempt metrics and `result.json`: declarations stored at the final HEAD, 0 when the columns are absent or NULL (detect with `pragma_table_info`).
- [x] 6.2 `report.rs`: add a per-arm column for the removed_tests average, following the existing metric pattern.
- [x] 6.3 `label.rs`: add a digest section listing the declarations when present; old DBs are unchanged. ← (verify: old pilot attempt DBs still load; copy to temp before any read that might write)

## 7. Prompts and docs

- [x] 7.1 `agents/coder.md`: when a task intentionally changes behaviour, update, rename or delete tests honestly; report the removed or renamed tests and why to the lead; never keep an old title on a test whose meaning changed.
- [x] 7.2 `agents/tech-lead.md`: declare such tests in `removed_tests` with a reason; never ask the coder to restore old titles over changed assertions.

## 8. Tests

- [x] 8.1 Validation tests:
  - an empty reason is rejected;
  - a multi-line reason is rejected;
  - a reason over 200 characters is rejected;
  - a duplicate test is rejected;
  - after each rejection the task stays `open` with no columns written.
- [x] 8.2 Gate tests through `request_merge`:
  - declared missing tests make the task `ready`;
  - an undeclared missing test blocks, and the message lists it with the two choices and the old-title rule;
  - a declared test that is not missing is rejected;
  - a new failure is never waived;
  - `head_report_lost` and the other `block_reason`s are never waived.
- [x] 8.3 Commit binding tests:
  - after a new commit (HEAD changes) the stored declaration is ignored and the gate blocks again;
  - the user merge honours the declaration only at the same HEAD.
- [x] 8.4 Squash body test: the section is present and `KOOLA-Task:` stays the last line.
- [x] 8.5 W1 test: the baseline is jest-json, the head runs in exit-code mode and exits 0, and the run is `failed` with `head_report_lost`.
- [x] 8.6 W2 tests:
  - an open task whose head row is old-scheme gets a head run started by `resume_stale_head_tests()` (a default `Engine::open` starts none);
  - the gate line wording;
  - a current-scheme row afterwards satisfies the gate.
- [x] 8.7 `strip_ansi` tests:
  - an unterminated OSC followed by a newline keeps the summary;
  - large input is processed only near the tail (memory-bounded behaviour checked through the result size or a big-input test);
  - the existing cases still pass.
- [x] 8.8 Eval tests:
  - the `removed_tests` metric on new-schema and old-schema DBs;
  - the label digest section on new and old schema;
  - the report column.
- [x] 8.9 Run `cargo +stable-x86_64-pc-windows-msvc test --workspace`, `npx tsc --noEmit` in app/, and `npm test` in runner-claude if it was touched. All must pass. ← (verify: all listed tests exist and pass; no files outside scope changed; projects/*, samples/todo-api/* and evals/tasks/* untouched)

## 9. Verify-fix round 1

- [x] 9.1 Critical: `compare()` records `outside_tests` independently of missing tests; `block_message` shows both; waiver and UI refuse it (reason choice in design 7a). Unit and end-to-end tests (`declaring_a_missing_test_never_waives_a_non_zero_exit_outside_the_tests`, `an_exit_failure_outside_the_tests_is_recorded_even_when_tests_are_missing`).
- [x] 9.2 Startup rerun is opt-in: `Engine::open` schedules nothing; `Engine::resume_stale_head_tests()` is called by the Tauri app only. Test: default open schedules nothing, opted-in path schedules.
- [x] 9.3 Truthful wording: `TestRunView.rerunning`; the gate and UI say "đang chạy lại" only while a run is scheduled or running, otherwise "cần chạy lại test (gọi request_merge hoặc làm tiếp việc)".
- [x] 9.4 `mark_ready` writes title, declarations, status and summary in one UPDATE.
- [x] 9.5 `strip_ansi` scans lazily (no `Vec<char>` per ESC).
- [x] 9.6 Preamble test over the real `execute_preamble`.
- [x] 9.7 Skipped passing tests count as missing (same list); tests: passing to skipped blocks, declared waived, skipped to skipped fine.
- [x] 9.8 Spec deltas updated; `openspec validate declare-removed-tests --strict`, `cargo test --workspace`, `npx tsc --noEmit` in app/ pass.

## 10. Verify-fix round 2

- [x] 10.1 Critical: the workspace compiles again. `gate.rs` imports `missing_phrase`; `studio eval label` passes the skipped count to `block_message` (from `tests_json` through the new public `studio_engine::skipped_in_missing`, NULL when the column is absent).
- [x] 10.2 Skip wording settled against the artifacts: spec, design and this file describe `skipped_base`, `skipped_at_head`, the "bị bỏ qua … ở HEAD" phrase and the three-case `SKIPPED_HELP` (remove the skip / declare / ask the user to fix the environment). The request_merge detail lists missing and skipped tests separately. Tests: gate wording for absent-only, skipped-only, mixed and declared-only lists; label digest line for skipped and mixed; the end-to-end skip test asserts the exact phrase and help.
- [x] 10.3 "đang chạy lại" is counted per workspace (`TestState.pending`); the startup scan no longer counts, and a scan trigger that is turned away emits a workspace event. Tests: `pending_triggers_are_counted_per_workspace`, and the startup-rerun test holds the project lock to observe the scheduled state and covers a turned-away task.
- [x] 10.4 Prompts: `agents/coder.md` covers skip/xit/todo in the honesty rule and in the final-answer list; coder and tech-lead say an environment skip is reported, not declared.
- [x] 10.5 Startup scan reads all open/ready tasks (no 100-row cap).
- [x] 10.6 `mark_ready`'s UPDATE only applies to `open`/`ready` tasks and fails when no row changed.
- [x] 10.7 Stale items 2.6, 3.5, 5.2 and 8.6 rewritten to match rounds 1 and 2.
- [x] 10.8 `cargo test --workspace`, `npx tsc --noEmit` in app/ and `openspec validate declare-removed-tests --strict` pass.
