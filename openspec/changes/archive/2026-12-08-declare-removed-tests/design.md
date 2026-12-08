## Context

The engine runs the project's tests itself (`crates/studio-engine/src/testrun.rs`). It compares the head run with a cached baseline and blocks merges on new failures, on missing tests (passed in the baseline, absent at head), and on exit-code-only reasons (`block_reason`).

The gate (`gate.rs`) is shared by:
- `request_merge`: `workspaces.rs` `mark_ready`, which reuses `gate.missing` lines plus `blocking_detail`;
- the user's merge: `lifecycle.rs`, merge path.

Squash merge messages are built by `lifecycle.rs` `squash_message_of`; the trailer `KOOLA-Task: <id>` must stay last.

Evidence from the paid pilot:
- **eb02:** an intentional behaviour change rewrote 9 tests. The lead "fixed" the missing block by restoring old titles over new assertions.
- **Commit e180e81 verify:**
  - W1: a head that loses its report but exits 0 passes.
  - W2: after the id-scheme bump, open/ready tasks show no result and the first user merge fails.

## Goals / Non-Goals

**Goals:**
- Let intentional test removals/renames pass the gate only through an explicit, commit-bound, user-visible declaration.
- Never let declarations waive new failures or exit-code / report-lost blocks.
- Close the W1 bypass (head per-test report lost while the baseline had one ⇒ always block).
- Make old-scheme head rows self-heal (rerun at startup) with honest wording meanwhile.
- Small correctness cleanups: block-reason wording, spec scenario, bounded `strip_ansi`, unterminated OSC, doc comment.

**Non-Goals:**
- The reviewer auto-seeing the missing list. The head run often isn't finished when the reviewer starts; the reviewer still sees test edits in the diff.
- New volatile token kinds (0x-hex, nanoid, ULID).
- Escaping `& ^ %` in temp paths (`quote()`).
- Any runner-claude protocol change. The tool schema is served by the engine MCP.

## Decisions

1. **Where declarations live: the workspace row, bound to a SHA.** Migration 013 adds `workspaces.removed_tests_json TEXT NULL` and `workspaces.removed_tests_commit TEXT NULL`.
   - *Why not on `test_runs`:* a declaration is the lead's statement about the task at a commit, not a property of one run. Head runs are re-created (cancel/rerun), and the user's merge must see the declaration too.
   - *Why bind to SHA:* the same pattern as review verdicts (`commit_sha`). Any new commit invalidates it automatically, with no cleanup code paths.
   - *Replacement semantics:* every successful request_merge overwrites both columns, writing NULL when nothing was declared. A failed request_merge never writes.

2. **Validation order in `mark_ready`:**
   1. Validate `commit_title` and `removed_tests` syntactically (shape, one-line non-empty reason ≤ 200, no duplicates).
   2. Load the task.
   3. Ensure the head run.
   4. Run the gate with the candidate declarations bound to the current HEAD.
   5. Reject declared ids that are not in the head run's missing list.
   6. Only then persist the title, the declarations and the status.

   This keeps the "task stays as it was on error" guarantee. The gate takes the declarations as an explicit argument: the candidate set inside `mark_ready`, or the stored set (when SHA = HEAD) for the user's merge and the UI. That way the gate has one code path.

3. **Waiver computation is a pure function** of `(TestRunView, declarations)`. Result:
   - waived when `blocking` is true, `new_failures` is empty, `block_reason` is NULL and every id in `missing` is declared;
   - otherwise blocking, with `undeclared = missing − declared`.

   Exact string equality on raw baseline names, which are what the engine lists. Unit-testable without IO.

4. **Gate wording.**
   - **Undeclared missing tests:** a dedicated line ("N test đang qua ở nhánh gốc nay biến mất mà chưa khai báo") plus a fixed instruction block offering exactly two choices: restore the test, or declare it in `removed_tests` with a reason. It also says never to put an old title back on a test whose meaning changed.
   - **Undeclared skipped tests** (still in the head report, status skipped; see 7b): the phrase says "bị bỏ qua (skip/xit/todo) ở HEAD" and a separate help block covers three cases: remove the skip (added to dodge a failure or by mistake), declare it (intentional), or, when a runtime condition skipped it (`skipIf` with the DB unreachable), do not declare or edit the test and ask the user to fix the environment. Mixed lists get both help blocks, and the request_merge detail lists the two groups separately.
   - **Stale declarations** (stored SHA ≠ HEAD): the line says the missing tests are not declared for the current code.
   - **New failures:** existing text.
   - **Exit-code reasons:** `block_text` unchanged.

5. **W1 rule in `compare()`:** if the baseline format is per-test (not `exit-code`) and the head format is `exit-code` (no report, unreadable report, or plan fell back), the result is always blocking with `head_report_lost`, whatever the exit code.
   - Both sides `exit-code`: unchanged (head must exit 0).
   - Baseline `exit-code` with head per-test: unchanged (the `unrecognized_baseline_*` reasons).
   - *Alternative rejected:* treating every baseline-passing test as missing. It produces a huge misleading list and invites declaring them all.

6. **W2 rerun: opt-in for long-lived hosts.** A public `Engine::resume_stale_head_tests()` spawns background head runs for open/ready code tasks with an existing worktree whose current HEAD has an older-scheme head row and no current-scheme row. The spawn uses the existing `spawn_head_trigger` / `start_head_run` path, so locking, quiescing and dedupe rules apply.
   - *Why not in `Engine::open`:* a short-lived CLI process (`studio ws list/diff/merge/discard`) exits right after opening, which kills the test child before `restore_after_run`, leaves the row `running` until the next open marks it `error`, may leave artifacts in the worktree, and re-triggers on every open. So `open` schedules nothing.
   - *Who opts in:* the Tauri app only (calls it right after `open`). `studio ws *` and `studio eval *` do not. `studio team` does not either: it ends with its run, so a rerun could be cut off the same way, and the gate/`request_merge`/a failed merge start the rerun on demand anyway. An eval attempt starts from a fresh DB with no old rows, so a rerun is useless there.
   - *Why a method, not an `EngineConfig` flag:* it needs no change to every config literal, and the caller states the intent at the call site.
   - **Gate line:** when `latest_test_run` returns nothing but an older-scheme row exists for HEAD, the line reads "kết quả theo cách đặt mã cũ, đang chạy lại" only while a head run is really scheduled/running (`TestRunView.rerunning`: a registered job for the workspace, or a pending trigger registration for that same workspace, counted per workspace; the scan itself does not count). A scan-scheduled trigger that `start_head_run` turns away emits a workspace event so the UI re-reads and shows "cần chạy lại". The scan queries all open/ready tasks directly (not `list_workspaces`, which is capped at 100). Otherwise it reads "kết quả theo cách đặt mã cũ, cần chạy lại test (gọi request_merge hoặc làm tiếp việc)"; `request_merge` and the retry after a failed merge/sync start the run.
   - **UI:** `TestRunView` gets `stale_scheme` and `rerunning` for that display.
   - Merged/discarded tasks keep their last row for display only. The gate never runs for them.

7. **Squash body section:** a `Test bị xoá/đổi tên:` heading with `- <test> — <reason>` lines, inserted after the acceptance criteria and before the trailer. It is included only when declarations are stored for the HEAD being merged.

8. **Eval metric:** `removed_tests` is the count of declarations stored at the final HEAD (`removed_tests_commit` = the workspace's final HEAD); 0 when the columns are absent or NULL. Detect the column with `pragma_table_info` as label.rs already does. The report adds a column following the existing per-arm average pattern. The label digest adds a "Test khai báo xoá/đổi tên" section when present.

9. **`strip_ansi`:**
   - Operate on `&str`/bytes. Take the last `tail + 4096` characters on a char boundary first, then strip, then take the last `tail`. No `Vec<char>` of the whole output.
   - Unterminated string-type sequences (OSC/DCS/SOS/PM/APC) end at the first `\n`: drop up to the newline, keep the newline and what follows.

## Risks / Trade-offs

- **Agents abuse declarations to delete inconvenient tests.**
  - New failures can't be declared.
  - Declarations are shown at merge and recorded in the commit.
  - The eval tracks the `removed_tests` count per arm.
  - Hidden tests still decide eval pass.
- **Startup reruns cost CPU after an upgrade.** They are one-off, bounded by the number of open/ready tasks, run in the background, and use the existing per-workspace job dedupe.
- **The W1 rule blocks when a head report is unreadable for environmental reasons** (e.g. the temp dir was wiped). The `head_report_lost` text tells the lead to rerun or restore. A false block is preferred over a silent pass.
- **Exact-string matching is strict.** Declarations must copy ids exactly as listed. The rejection message lists both the undeclared missing ids and the unknown declared ids, so the lead can copy them.

## Migration Plan

- Migration `20261208000013_removed_tests.sql` adds two nullable columns. Existing rows get NULL, which means no declarations. Migration 012 is not modified.
- Old attempt DBs: eval readers detect the columns and fall back to 0 or no section.
- Rollback: the columns are nullable and unused by older binaries.

## Verify-fix round 1 decisions

7a. **Exit failure next to missing tests (critical).** `compare()` records the exit-code failure independently of the missing tests: baseline exit 0, head exit non-zero, no new failures gives `block_reason = outside_tests` even when tests are also missing.
   - *Chosen: reuse `outside_tests`, not a new combined reason.* The missing count is already in `missing_json`, `waive_missing` and the UI's `isWaived` already refuse any `block_reason`, and no new persisted value or enum arm is needed. `block_message` shows both the missing count and the exit problem for that combination and says a declaration does not waive the exit failure.
   - A row written before this fix (missing tests, head exit non-zero, no reason) is not repaired; head rows are recomputed on any new commit and no persistent DB has declarations yet.
7b. **Skipped passing tests (pre-existing hole).** A baseline-passing test whose head pair is `skipped` is added to the SAME `missing` list (no new list, column or UI). *Why:* the waiver, declarations, the UI list, the squash body and the eval digest all work off `missing`; a separate list would need a migration and double the surfaces. The wording still tells them apart: the head entry skipped in place of a passing baseline test stores that baseline id as `skipped_base` in `tests_json` (no column, no migration), from which `TestRunView.skipped_at_head` is derived. *Why distinguish:* "restore" is wrong advice when a runtime condition (environment) skipped the test, and declaring an environment skip would hide a broken setup. The prompts say skipping counts as removing and an environment skip is reported, not declared.
7c. **Atomic `mark_ready`.** Title, declarations, status and summary are written by one UPDATE; the workspace event is emitted afterwards, as `set_status` does. The UPDATE only applies while the task is still `open`/`ready`; zero rows affected (discarded or merged during the gate check) fails request_merge.
7d. **Testable preamble.** The execute preamble is built by `conversations::execute_preamble`, which the approval path calls, so a test checks the real text.
