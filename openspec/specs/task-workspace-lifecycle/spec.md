# task-workspace-lifecycle Specification

## Purpose
TBD - created by archiving change simplify-task-lifecycle. Update Purpose after archive.
## Requirements
### Requirement: Every task works in its own branch and worktree
Approving a plan SHALL always create (or reuse) a task workspace backed by a `studio/<name>` branch and a git worktree. The system MUST NOT offer, accept or create a mode that edits the user's repository checkout directly. Plans stored before this change that carry a `mode` field MUST still deserialize; the field is ignored.

#### Scenario: Approve always creates a worktree task
- **WHEN** a plan with workspace name `fix-login` is approved and no task with that name exists
- **THEN** a workspace row with `mode = 'worktree'`, branch `studio/fix-login` and a worktree path outside the user's checkout is created

#### Scenario: Legacy plan with mode=direct is approved
- **WHEN** a stored plan body contains `"mode": "direct"` and the user approves it
- **THEN** the plan parses without error and the task is created as a worktree task

#### Scenario: propose_plan schema has no mode
- **WHEN** the lead lists the `propose_plan` tool schema
- **THEN** the schema has no `mode` property

### Requirement: Legacy direct tasks are history only
Migration 009 SHALL set every workspace with `mode = 'direct'` and status `open` or `ready` to `discarded`, append a Vietnamese note to its summary explaining that direct mode was removed, and MUST NOT touch any file on disk. Every lifecycle operation (run start, merge, discard, cleanup, sync, resume, reconcile) MUST refuse or skip a `mode = 'direct'` row and MUST NEVER remove, reset or check out the path stored in such a row.

#### Scenario: Open direct task after upgrade
- **WHEN** the database holds a direct task in status `ready` and the app starts with migration 009
- **THEN** the task status is `discarded`, its summary contains the removal note, and the user's repository files and branches are unchanged

#### Scenario: Cleanup never touches a direct row path
- **WHEN** cleanup or reconcile iterates over workspaces including a `mode = 'direct'` row
- **THEN** no git worktree/branch command is issued for that row's path

#### Scenario: UI shows legacy direct task without actions
- **WHEN** the Workspaces screen renders a `mode = 'direct'` task
- **THEN** it is shown as history with no Merge, Commit, Revert, Discard, Sync or Resume button

### Requirement: Locks are per project
Operations that previously took the global `direct_lock` SHALL take a lock keyed by the project slug (the workspace `team` column). Within one project the mutual exclusion MUST be identical to before (run start vs merge vs discard vs sync vs resume vs approve-reuse). Operations on different projects MUST NOT wait for each other.

#### Scenario: Two projects merge concurrently
- **WHEN** project A holds its lock (e.g. a merge running a slow hook) and project B starts a merge
- **THEN** project B's merge acquires B's lock immediately and completes without waiting for A

#### Scenario: Same project still serialized
- **WHEN** project A holds its lock and a run start for a task of project A begins
- **THEN** the run start waits until the lock is released and re-reads the task status before starting

### Requirement: Only modifying agents reopen a ready task
When a run starts in a task with status `ready`, the status SHALL change to `open` only if the starting agent can modify (write files or run commands). Read-only agents MUST leave a `ready` task `ready`.

#### Scenario: Reviewer reads a ready task
- **WHEN** a read-only reviewer run starts in task `t` with status `ready`
- **THEN** `t` stays `ready`

#### Scenario: Coder edits a ready task
- **WHEN** a coder run starts in task `t` with status `ready`
- **THEN** `t` becomes `open`

### Requirement: Plan approval is atomic and its errors are visible
Approving SHALL first move the plan `proposed → approving` with a single conditional update; if no row changes the approval MUST be refused (plan already approving, approved or superseded). Any failure after that point (workspace creation, preparation, baseline test, starting the lead turn) MUST set the plan back to `proposed`, store the error text in `plans.approve_error`, and emit a Plan event. Success MUST set `approved`, clear `approve_error`, and record `workspace_id` and `execution_run`. Auto-approve (autonomy 2) MUST use exactly the same path so its errors are stored, not only logged.

#### Scenario: Double approve
- **WHEN** two approve calls for the same proposed plan run concurrently
- **THEN** exactly one proceeds; the other fails with a message that the plan is already being approved, and only one workspace is created

#### Scenario: Setup failure is recorded
- **WHEN** the project's setup command fails during approval
- **THEN** the plan status is `proposed`, `approve_error` contains the setup error, and the Chat screen shows that error next to the plan

#### Scenario: Auto-approve failure is recorded
- **WHEN** an autonomy-2 project's auto-approve fails
- **THEN** `approve_error` holds the reason and a Plan event is emitted

#### Scenario: App closed during approval
- **WHEN** the engine opens and finds a plan with status `approving`
- **THEN** the plan becomes `proposed` with `approve_error = 'app đã đóng khi đang duyệt'`

### Requirement: Half-prepared workspaces are re-prepared
A workspace SHALL record `prepared_at` only after its copy_files and setup command succeeded. Approving a plan that reuses an `open`/`ready` workspace whose `prepared_at` is NULL MUST run preparation again before starting the lead turn. Migration 011 MUST set `prepared_at` for all pre-existing rows so old tasks are not re-prepared.

#### Scenario: Retry after failed setup
- **WHEN** approval failed in setup (worktree exists, `prepared_at` NULL) and the user approves again
- **THEN** copy_files and the setup command run again in the existing worktree, and on success `prepared_at` is set

### Requirement: Used task names are refused at proposal time
`propose_plan` SHALL refuse a workspace name that belongs to a task of the same project with status `merged` or `discarded`, with a Vietnamese message asking for another name. Names of `open`/`ready` tasks remain allowed (continue work).

#### Scenario: Reusing a merged name
- **WHEN** the lead proposes a plan with workspace `fix-login` and a merged task `fix-login` exists in the project
- **THEN** propose_plan fails and no plan row is stored

### Requirement: Merge is one squash commit with hooks and a task trailer
Merging a task SHALL run `git merge --squash <branch>` on the base branch checkout followed by a normal `git commit` that runs the repository's hooks (no `--no-verify`). The commit subject MUST be the task's `commit_title` if set, otherwise the plan title (or task name when no plan exists). The body MUST contain the task summary, the acceptance criteria of the approved plan when present, and a final trailer line `KOOLA-Task: <workspace id>`. If the squash or the commit fails (conflict, hook rejection), the system MUST run `git reset --merge`, leave the task status unchanged, and return the git/hook output in the error. The task's `merge_commit` MUST store the squash commit SHA.

#### Scenario: Successful squash merge
- **WHEN** a ready task with 5 checkpoint commits is merged
- **THEN** the base branch gains exactly one new commit whose parent is the previous base HEAD, whose message ends with `KOOLA-Task: <id>`, and the task becomes `merged`

#### Scenario: Hook rejects the commit
- **WHEN** a pre-commit hook exits non-zero during merge
- **THEN** the base checkout is restored (no staged squash changes), the task stays `ready`, and the error contains the hook output

#### Scenario: Crash after commit before DB update
- **WHEN** the base branch already contains a commit with trailer `KOOLA-Task: <id>` and the task is still `ready`
- **THEN** merge marks the task `merged` with that commit SHA without committing again

#### Scenario: Legacy no-ff merged task
- **WHEN** a task's branch is already an ancestor of the base branch (merged by the old `--no-ff` flow)
- **THEN** merge treats it as already merged

### Requirement: request_merge accepts a commit title
`request_merge` SHALL accept an optional `commit_title` (single line, trimmed, at most 100 characters; longer or multi-line values are refused with a message). It MUST be stored in `workspaces.commit_title`. The execute-turn preamble MUST show the lead up to 8 recent commit subjects of the base branch so the title can follow the repository's style.

#### Scenario: Title too long
- **WHEN** the lead calls request_merge with a 120-character commit_title
- **THEN** the call fails with a message stating the 100-character limit and the task stays `open`

