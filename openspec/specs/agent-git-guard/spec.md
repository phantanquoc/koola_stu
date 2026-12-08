# agent-git-guard Specification

## Purpose
TBD - created by archiving change simplify-task-lifecycle. Update Purpose after archive.
## Requirements
### Requirement: The guard has one policy for every task
The runner guard SHALL have no read-only git mode: `GuardOptions.gitReadOnly`, the `readonly` policy and `gitWriteReason` SHALL be removed, and `RunRequest` MUST NOT carry `git_read_only`. The runner protocol version SHALL be 4 in both `runner-claude/src/protocol.ts` and `crates/studio-runtime/src/claude_sdk.rs`.

#### Scenario: Protocol mismatch is detected
- **WHEN** the Rust side (protocol 4) talks to an old runner build announcing protocol 3
- **THEN** the existing version check refuses the runner with the rebuild message

### Requirement: Git cannot target outside the worktree
For Bash tool calls, the guard SHALL refuse a git invocation when:
- a `-C <dir>`, `--git-dir[=]<dir>` or `--work-tree[=]<dir>` global option resolves (relative to the run's cwd) outside the cwd, or its value is not a literal path (contains `$`, `%`, `` ` ``, `~`);
- the command sets `GIT_DIR`, `GIT_WORK_TREE`, `GIT_COMMON_DIR` or `GIT_INDEX_FILE` in any form (`VAR=...` prefix, `export`, `set`, `env VAR=...`, `$env:VAR`);
- an earlier segment of the same command is `cd`, `pushd`, `Set-Location`, `sl`, `chdir` or `cd /d` to a target outside the cwd or a non-literal target, and a later segment invokes git.
`git -C <dir>` with `<dir>` inside the cwd remains allowed.

#### Scenario: -C to the user's repo
- **WHEN** an agent in worktree `W` runs `git -C D:/repo commit -am x` and `D:/repo` is outside `W`
- **THEN** the call is refused

#### Scenario: -C inside the worktree
- **WHEN** an agent runs `git -C src status` inside its worktree
- **THEN** the call is allowed

#### Scenario: cd out then git
- **WHEN** an agent runs `cd .. && git log`
- **THEN** the call is refused

#### Scenario: GIT_DIR prefix
- **WHEN** an agent runs `GIT_DIR=../.git git status`
- **THEN** the call is refused

### Requirement: Repo-wide git state is read-only for agents
Because config, tags, notes, replace refs and the stash are shared by every worktree and the user's checkout, the guard SHALL refuse their write forms and allow their read forms:
- `config`: allowed only for `get`, `list`, `get-regexp` style reads (`--get`, `--get-all`, `--get-regexp`, `-l`/`--list`, or a single key with no value and no write option); everything else refused.
- `tag`: allowed with no arguments or with list options (`-l`, `--list`, `--contains`, `--points-at`, `--merged`, `--no-merged`, `-n`, `--sort`, `--format`) and no tag name to create; creating, deleting, signing or forcing refused.
- `notes`: allowed `list`, `show`, or no subcommand; others refused.
- `replace`: allowed with no arguments or `-l`/`--list`; others refused.
- `stash`: allowed `list` and `show`; everything else (including bare `git stash`) refused.

#### Scenario: Stash is refused
- **WHEN** an agent runs `git stash`
- **THEN** the call is refused

#### Scenario: Stash list is allowed
- **WHEN** an agent runs `git stash list`
- **THEN** the call is allowed

#### Scenario: Config write refused, read allowed
- **WHEN** an agent runs `git config user.name bot`
- **THEN** the call is refused
- **WHEN** an agent runs `git config --get user.name`
- **THEN** the call is allowed

#### Scenario: Tag create refused, list allowed
- **WHEN** an agent runs `git tag v1.0`
- **THEN** the call is refused
- **WHEN** an agent runs `git tag -l`
- **THEN** the call is allowed

