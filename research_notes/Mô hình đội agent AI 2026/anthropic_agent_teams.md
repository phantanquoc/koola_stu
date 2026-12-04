# Anthropic agent-team products and Anthropic's published lessons on building agent teams (as of 2026-12-04)

*Source conventions: "[fetched 2026-12-04]" means the page was read in this session. "[skill ref]" means the fact comes from Anthropic's bundled `claude-api` skill reference that ships with Claude Code (install path v2.1.333, model table cached 2026-11-03). That reference mirrors the platform docs, but the platform page linked next to it was not opened in this session. "[prior reading]" means the post is real and the URL is correct, but its content was not re-fetched here, so treat its details as lower confidence. Secondary sources are flagged.*

## Q1. Claude Code subagents vs Claude Code agent teams (and the newer "dynamic workflows"): what they are, their status, and their limits in late 2026

### Takeaway
Claude Code now has three ways to run several agents:
- **Subagents** (stable). Defined in `.claude/agents/*.md`. Each subagent has its own context window, reports back to its caller, and can be nested up to 3 levels deep.
- **Agent teams** (still **experimental** in Dec 2026, behind `CLAUDE_CODE_EXPERIMENTAL_AGENT_TEAMS=1`). A lead plus teammates, a shared task list with file-locked claiming, and mailbox messaging.
- **Dynamic workflows** (announced June 2026). Claude writes a JavaScript harness that fans out subagents in phases.

Agent teams are **interactive-only**. With `-p` or the Agent SDK, Claude does not spawn teammates. That matters directly for Agent Studio, which runs its agents through the SDK.

### Cited Findings
**Agent teams: status and enablement**
- Agent teams are "experimental and disabled by default". You enable them by setting `CLAUDE_CODE_EXPERIMENTAL_AGENT_TEAMS=1` in settings.json or the environment. The docs warn of "known limitations around session resumption, task coordination, and shutdown behavior." — [Claude Code docs: Agent teams, fetched 2026-12-04](https://code.claude.com/docs/en/agent-teams)
- **Not usable from the SDK or headless mode.** The docs say: "Spawning teammates also requires an interactive session. In non-interactive mode with the `-p` flag, including Agent SDK sessions, Claude doesn't spawn teammates, and a subagent that Claude names runs as an ordinary subagent even with agent teams enabled." — [Agent teams docs](https://code.claude.com/docs/en/agent-teams)
- The SDK docs agree. Agent teams are "Not directly configured via SDK options. Agent teams are a CLI feature where one session acts as the team lead." — [Agent SDK: Use Claude Code features, fetched 2026-12-04](https://code.claude.com/docs/en/agent-sdk/claude-code-features)

**Agent teams: architecture**
- A team has four parts: the team lead (the main session), teammates (separate Claude Code instances), a shared task list, and a mailbox.
  - Each mailbox is a JSON file at `~/.claude/teams/{team-name}/inboxes/{agent-name}.json`.
  - Tasks are stored under `~/.claude/tasks/{team-name}/`.
  - The team config at `~/.claude/teams/{team-name}/config.json` holds runtime state and must not be hand-edited. — [Agent teams docs](https://code.claude.com/docs/en/agent-teams)
- Tasks have three states: pending, in progress and completed. Tasks can depend on other tasks, and a task shows as blocked until its dependencies finish. "Task claiming uses file locking to prevent race conditions." Teammates either self-claim the next unassigned, unblocked task or the lead assigns tasks. — [Agent teams docs](https://code.claude.com/docs/en/agent-teams)
- A teammate loads CLAUDE.md, MCP servers and skills like any session and receives the lead's spawn prompt. "The lead's conversation history does not carry over." Messages are delivered automatically. When a teammate stops, its idle notification carries its final answer to the lead. To reach everyone, an agent sends one message per recipient. — [Agent teams docs](https://code.claude.com/docs/en/agent-teams)
- Reusable roles: a teammate can be spawned from a subagent definition (for example a security-reviewer). Which fields apply depends on the display mode:
  - `tools` and `model` apply in both modes.
  - The definition body is appended to the system prompt for an in-process teammate and replaces it for a split-pane teammate.
  - `skills` are not applied in either mode.
  - `mcpServers` apply only to split-pane teammates. — [Agent teams docs](https://code.claude.com/docs/en/agent-teams)
- Quality-gate hooks: `TeammateIdle`, `TaskCreated` and `TaskCompleted`. A hook that exits with code 2 blocks the action and sends feedback, for example "prevent completion and send feedback". — [Agent teams docs](https://code.claude.com/docs/en/agent-teams)

**Agent teams: plan approval**
- A teammate spawned while the lead is in plan mode also works in plan mode and sends a plan-approval request to the lead.
- Dec 2026 behavior: "If you haven't changed that teammate's permission mode since it was spawned, Claude Code approves the plan as soon as the request arrives, without the lead reviewing it." The lead reviews the plan only if you switched that teammate into plan mode yourself with Shift+Tab. — [Agent teams docs](https://code.claude.com/docs/en/agent-teams)
- **Superseded:** earlier 2026 versions of this page described the lead reviewing and approving or rejecting plans against criteria, and also had a "delegate mode". Neither appears in the Dec 2026 page. This is from [prior reading] of the Feb 2026 docs, so treat it as unverified.

**Agent teams: sizing guidance**
- "Start with 3-5 teammates for most workflows … If you have 15 independent tasks, 3 teammates is a good starting point." Also "5-6 tasks per teammate" and "Three focused teammates often outperform five scattered ones." — [Agent teams docs](https://code.claude.com/docs/en/agent-teams)
- Cost: "Token costs scale linearly". Agent teams "use significantly more tokens than a single session". An in-process teammate's prompt cache lasts 5 minutes by default; `subagentPromptCacheTtl: 1h` extends it. — [Agent teams docs](https://code.claude.com/docs/en/agent-teams)
- When to use a team: research and review, new modules where each teammate owns a piece, debugging with competing hypotheses, and cross-layer changes. When not to: "For sequential tasks, same-file edits, or work with many dependencies, a single session or subagents are more effective." Also: "Two teammates editing the same file leads to overwrites. Break the work so each teammate owns a different set of files." — [Agent teams docs](https://code.claude.com/docs/en/agent-teams)
- For newcomers, Anthropic recommends starting "with tasks that have clear boundaries and don't require writing code: reviewing a PR, researching a library, or investigating a bug." — [Agent teams docs](https://code.claude.com/docs/en/agent-teams)

**Agent teams: limitations (verbatim headings)**
- No session resumption with in-process teammates (`/resume` and `/rewind` don't restore them).
- Task status can lag: teammates sometimes fail to mark tasks complete, which blocks dependent tasks.
- Shutdown can be slow.
- One team per session.
- **No nested teams**: teammates cannot spawn teammates.
- No background subagents from in-process teammates.
- The lead is fixed for the session's lifetime.
- No per-teammate permission modes at spawn.
- Split panes require tmux or iTerm2.
- Source: [Agent teams docs](https://code.claude.com/docs/en/agent-teams)

**Agent teams: version markers**
- `teammateDefaultModel` was removed in v2.1.234.
- The order of model selection changed in v2.1.251.
- `CLAUDE_CODE_SUBAGENT_MODEL_FORCE` requires v2.1.257 or later.
- Split-pane teammates have honored `--setting-sources` since v2.1.281.
- `autoCompactWindow` for teammates requires v2.1.296 or later.
- Source: [Agent teams docs](https://code.claude.com/docs/en/agent-teams)
- Launch date: secondary write-ups date the agent-teams launch to about February 2026, behind the same experimental flag — [Addy Osmani blog (secondary)](https://addyosmani.com/blog/claude-code-agent-teams/). Anthropic's own "Building effective human-agent teams" (2026-06-24) points readers to "agent teams" in Claude Code — [claude.com blog](https://claude.com/blog/building-effective-human-agent-teams).

**Subagents**
- A subagent is a Markdown file with YAML frontmatter. Only `name` and `description` are required. Other fields:
  - Tools and model: `tools`, `disallowedTools`, `model` (`sonnet`, `opus`, `haiku`, `fable`, a full ID, or `inherit`), `effort`.
  - Permissions: `permissionMode` (`default`, `acceptEdits`, `auto`, `dontAsk`, `bypassPermissions`, `plan`).
  - Run control: `maxTurns`, `background`, `isolation: worktree` (runs the subagent in a temporary git worktree).
  - Context and capabilities: `skills`, `mcpServers`, `hooks`, `memory` (`user`, `project` or `local`), `omitClaudeMd`.
  - Source: [Claude Code docs: Subagents, fetched 2026-12-04](https://code.claude.com/docs/en/sub-agents)
- Scope priority, from highest: managed settings, then the `--agents` CLI JSON, then `.claude/agents/`, then `~/.claude/agents/`, then plugin `agents/`. For security reasons, plugin subagents ignore `hooks`, `mcpServers` and `permissionMode`. — [Subagents docs](https://code.claude.com/docs/en/sub-agents)
- **Nesting (Dec 2026):** "By default, a subagent can spawn subagents of its own, up to three layers below the main conversation." `CLAUDE_CODE_MAX_SUBAGENT_SPAWN_DEPTH=1` turns nesting off. At least 20 subagents can run concurrently by default, set by `CLAUDE_CODE_MAX_CONCURRENT_SUBAGENTS`. Custom subagents spawned from the main conversation start in the background by default. — [Subagents docs](https://code.claude.com/docs/en/sub-agents)
- **Superseded:** in 2025, subagents could not spawn subagents. This is from [prior reading].
- Context isolation: a subagent starts with "a fresh, isolated context window", which contains its own system prompt, the delegation message, CLAUDE.md, a git-status snapshot and any preloaded skills. Subagents can be resumed with `SendMessage`, and their transcripts are kept 30 days by default. Combined subagent descriptions above 15,000 tokens trigger a warning. — [Subagents docs](https://code.claude.com/docs/en/sub-agents)
- When to use the main conversation instead: frequent back-and-forth, phases that share significant context, quick targeted changes, or when latency matters. Use subagents for verbose side work, enforced tool restrictions, or self-contained work that returns a summary. — [Subagents docs](https://code.claude.com/docs/en/sub-agents)

**Dynamic workflows (Claude Code, June 2026)**
- Announced 2026-06-02 by Thariq Shihipar and Sid Bidasaria. "Claude can now write its own harness on the fly, custom-built for the task at hand."
  - A workflow is a JavaScript file with the primitives `agent(prompt, opts)`, `parallel()` and `pipeline()`.
  - Options include `schema` (validated JSON), `model`, `isolation` (`worktree` or `remote`) and `agentType`.
  - Workflows resume after an interruption. You start one by asking for it or with the trigger word "ultracode".
  - Source: [claude.com blog "A harness for every task", fetched 2026-12-04 via redirect to claude.dev](https://claude.com/blog/a-harness-for-every-task-dynamic-workflows-in-claude-code)
- Problems they address in a single context:
  - "agentic laziness": for example "addressing 35 of the 50 items in a security review".
  - "self-preferential bias": Claude favoring its own results when asked to judge them.
  - "goal drift": "Each summarization step is lossy".
  - Patterns: classify-and-act, fan-out-and-synthesize, adversarial verification, generate-and-filter, tournament, and loop-until-done. — [Dynamic workflows blog](https://claude.com/blog/a-harness-for-every-task-dynamic-workflows-in-claude-code)
- Example runs shown in the post's illustrative run panel:
  - review-changes: 14 agents, 482k tokens, 6m12s.
  - deep-research: 22 agents, 1.1M tokens, 11m3s.
  - The post also says Bun was rewritten from Zig to Rust using workflows.
  - Source: [Dynamic workflows blog](https://claude.com/blog/a-harness-for-every-task-dynamic-workflows-in-claude-code)
- Agent SDK docs also offer two lighter options: "cross-session messaging" between sessions you run yourself, and manual parallel sessions in git worktrees. — [Agent teams docs](https://code.claude.com/docs/en/agent-teams)

### Inferences
- Agent Studio cannot reuse Claude Code agent teams, because its agents run through the Agent SDK subprocess, which is non-interactive. Its own team layer (`assign_task`, `wait_task`, worktrees and a merge gate) is therefore the right call, not a reinvention. Agent teams remain a useful reference design:
  - a shared task list with dependencies and file-locked claiming;
  - mailbox files;
  - idle notifications that carry the final answer;
  - hooks that act as quality gates (`TaskCompleted` exit 2 is like a merge or test gate);
  - reusable role definitions as subagent `.md` files.
- Agent Studio could still use **subagents inside each SDK worker** (for example an Explore-style reader inside the coder) and `isolation: worktree`, which match its per-task worktree model.
- The 3-5 teammate guidance and the "no nested teams" rule argue against a deep hierarchy (CTO, then tech lead, then coders). Claude Code itself allows only one coordinating lead per team.

### Gaps
- No official "GA" date or graduation plan for agent teams was found. As of 2026-12-04 the page still says experimental.
- The page names no exact Claude Code version that introduced agent teams. The local install path suggests the current CLI is about v2.1.333, but that is inferred from the environment, not from a published changelog.
- Whether dynamic workflows (the `Workflow` tool) can run in `-p` or Agent SDK mode, and their release stage, are not stated in the blog. The workflows docs page (code.claude.com/docs/en/workflows) was not fetched.

## Q2. Claude Agent SDK features relevant to orchestration: subagents, hooks, sessions, settingSources/CLAUDE.md, permission modes, sandboxing, and multi-agent support

### Takeaway
The Agent SDK is "Claude Code as a library". It supports subagents, hooks, sessions (resume and fork), MCP, permissions, skills and plugins. In Dec 2026, omitting `settingSources` loads user, project and local settings, including CLAUDE.md. That is a reversal of the late-2025 default.

Its only built-in multi-agent primitive is subagents. Agent teams are explicitly CLI-only, so cross-agent coordination such as a tech-lead dispatching to workers has to be built by the host application. Agent Studio already does this through its custom MCP tools.

### Cited Findings
- The SDK "gives you the same tools, agent loop, and context management that power Claude Code, programmable in Python and TypeScript." Its capabilities are built-in tools, hooks, subagents, MCP, permissions, sessions ("resume or fork later"), skills, commands, memory, and plugins. — [Agent SDK overview, fetched 2026-12-04](https://code.claude.com/docs/en/agent-sdk/overview)
- Anthropic positions four surfaces:
  - the Agent SDK, which you run in your own process;
  - the Claude Code CLI;
  - the Client SDK, where you write the loop or use the tool runner;
  - Managed Agents: "Have Anthropic host the agent… sessions in an Anthropic-managed cloud sandbox or a self-hosted sandbox".
  - Source: [Agent SDK overview](https://code.claude.com/docs/en/agent-sdk/overview)
- Licensing note: "Unless previously approved, Anthropic does not allow third party developers to offer claude.ai login or rate limits for their products, including agents built on the Claude Agent SDK." Use API-key authentication instead. — [Agent SDK overview](https://code.claude.com/docs/en/agent-sdk/overview)
- **settingSources (Dec 2026):** "When you omit `settingSources`, `query()` reads the same filesystem settings as the Claude Code CLI: user, project, and local settings, CLAUDE.md files, and `.claude/` skills, agents, and commands. To run without these, pass `settingSources: []`." In other words, omitting it is equivalent to `["user","project","local"]`. — [Agent SDK: Claude Code features, fetched 2026-12-04](https://code.claude.com/docs/en/agent-sdk/claude-code-features)
- **Superseded:** the late-2025 Agent SDK (the v0.1.x rename from the Claude Code SDK) loaded no filesystem settings by default. This is from [prior reading] of the migration guide, so confirm the exact version that flipped the default in the [TS changelog](https://github.com/anthropics/claude-agent-sdk-typescript/blob/main/CHANGELOG.md).
- Some inputs are read whatever `settingSources` says:
  - managed policy settings and server-managed settings;
  - `~/.claude.json`;
  - auto memory at `~/.claude/projects/<project>/memory/`;
  - claude.ai MCP connectors, when the session uses a claude.ai login;
  - sandbox credential `deny` and `mask` entries.
  - The docs warn: "Do not rely on default `query()` options for multi-tenant isolation… run each tenant in its own filesystem and set `settingSources: []` plus `CLAUDE_CODE_DISABLE_AUTO_MEMORY=1`." — [Claude Code features page](https://code.claude.com/docs/en/agent-sdk/claude-code-features)
- `cwd` controls where project inputs load from. Project `settings.json` loads only from `<cwd>/.claude/`, with no parent fallback. CLAUDE.md and rules load from `<cwd>` and every parent directory, and subdirectory CLAUDE.md files load on demand. — [Claude Code features page](https://code.claude.com/docs/en/agent-sdk/claude-code-features)
- Hooks come in two kinds that run side by side:
  - Filesystem hooks, which support `command`, `http`, `mcp_tool`, `prompt` and `agent` (spawns a verifier agent) types and fire in the main agent and its subagents.
  - Programmatic callbacks, whose input carries `agent_id` and `agent_type` so you can tell which agent fired them.
  - A `PreToolUse` hook can deny a call with `permissionDecision: "deny"`.
  - "The TypeScript SDK supports additional hook events beyond Python, including `SessionStart`, `SessionEnd`, `TeammateIdle`, and `TaskCompleted`."
  - Source: [Claude Code features page](https://code.claude.com/docs/en/agent-sdk/claude-code-features)
- Subagents in the SDK are defined with the "`agents` parameter + `allowedTools: ["Agent"]`". — [Claude Code features page](https://code.claude.com/docs/en/agent-sdk/claude-code-features)
- Permission modes available to subagent definitions, and therefore the mode vocabulary in Dec 2026: `default`, `acceptEdits`, `auto`, `dontAsk`, `bypassPermissions`, `plan`. — [Subagents docs](https://code.claude.com/docs/en/sub-agents)
- In headless (`-p`) mode, auto mode's escalation path changes. After 3 consecutive denials or 20 total, an interactive session escalates to the human, but "in headless mode (`claude -p`)… the process terminates instead." — [Anthropic Engineering: Claude Code auto mode (2026-03-25)](https://www.anthropic.com/engineering/claude-code-auto-mode)
- Every feature you enable adds to the context window ("Every feature you enable adds to your agent's context window"). — [Claude Code features page](https://code.claude.com/docs/en/agent-sdk/claude-code-features)

### Inferences
- Agent Studio's TS runner should set `settingSources` explicitly. Per-role isolation (for example a reviewer that must not load coder-specific skills) needs `settingSources: []` plus an explicit `systemPrompt`, `agents` and `mcpServers`, or a dedicated `cwd` (the worktree) with its own `.claude/`.
- Each worktree's `.claude/` and CLAUDE.md will load by default. That works as a per-role or per-repo context channel, but it is also a prompt-injection channel when the repo content is untrusted. See Q6.
- `TaskCompleted` and `TeammateIdle` hooks exist in the TS SDK, but teammates are not spawned in SDK mode. For an Agent Studio-style orchestrator, the useful hooks are `PreToolUse` (policy), `SubagentStop` and `Stop` (gates), and `agent_id`-tagged callbacks for per-agent audit logs.
- Auto mode terminates rather than escalating in `-p`, so an unattended SDK worker in auto mode can die mid-task. The orchestrator's `wait_task` should treat that as a recoverable failure, not as task completion.

### Gaps
- The SDK subagents page (`/agent-sdk/subagents`) was not fetched. It is unconfirmed whether SDK-defined subagents nest (the CLI allows 3 levels) and whether the SDK exposes `isolation: worktree` programmatically.
- SDK sandbox options (the `sandbox` setting and the `canUseTool` callback) and session fork and resume details were not re-verified in this session.
- No exact version or date was found for when the `settingSources` default flipped.

## Q3. Claude Managed Agents (beta): what it is, its multi-agent features, environments, custom tools, vaults, scheduling and pricing

### Takeaway
Claude Managed Agents (beta, header `managed-agents-2026-04-01`, engineering launch post 2026-04-08) is Anthropic's hosted harness. It works as follows:
- You define **versioned Agent objects**.
- Each **Session** runs in a per-session container (Anthropic cloud or a self-hosted sandbox).
- Credentials live in **vaults** and are injected at egress.
- Approvals follow `always_allow`, `always_ask` or `auto` permission policies.
- **Scheduled deployments** run agents on a cron schedule.
- **Outcomes** (a separate grader context) score work against a rubric.

Native multi-agent support comes through `multiagent_20261001`:
- a coordinator with a roster of up to 20 agents;
- one level of delegation;
- up to 25 child threads that **share one container filesystem**;
- "dynamic workflow" runs that fan out many agents.

Billing is tokens plus about $0.08 per session-hour of runtime.

### Cited Findings
**Architecture**
- "Managed Agents is a hosted service in the Claude Platform that runs long-horizon agents on your behalf." It virtualizes three parts:
  - the session (an append-only event log);
  - the harness (the loop that calls Claude);
  - the sandbox.
- The "brain" (harness) is decoupled from the "hands" (sandboxes and tools, through a generic `execute(name, input) → string`). A crashed harness resumes from the session log with `wake(sessionId)`.
- Decoupling "cut p50 time-to-first-token by roughly 60% and p95 by over 90%."
- Source: [Anthropic Engineering: Scaling Managed Agents (2026-04-08), fetched](https://www.anthropic.com/engineering/managed-agents)
- Credentials: the git token is used at sandbox setup, so the agent never handles it. MCP OAuth tokens sit in a vault and a proxy fetches them, so "the harness never sees credentials." — [Scaling Managed Agents](https://www.anthropic.com/engineering/managed-agents)
- The design is "many brains, many hands": stateless harnesses can connect to several sandboxes and pass them to one another. — [Scaling Managed Agents](https://www.anthropic.com/engineering/managed-agents)

**Objects and lifecycle**
- The required flow is Agent (create once, versioned and immutable) then Session (every run). Sessions pin to an agent version. Updating an agent bumps its version, and running sessions keep the version they started with. — [skill ref] [Managed Agents overview](https://platform.claude.com/docs/en/managed-agents/overview)
- Beta headers: `managed-agents-2026-04-01` covers agents, environments, sessions, events, threads, outcomes, multiagent, vaults, credentials and deployments. Memory stores use `agent-memory-2026-07-22`. — [skill ref] [Managed Agents overview](https://platform.claude.com/docs/en/managed-agents/overview)
- Managed Agents is not currently eligible for zero data retention or a HIPAA BAA. It is unavailable on Bedrock, Vertex and Foundry, though it is available on Claude Platform on AWS and on Claude Models on Google Cloud (Anthropic managed). — [skill ref]

**Multi-agent support (`multiagent_20261001`)**
- A coordinator delegates within one session. All agents "share the container and filesystem". Each agent runs in its own thread with its own history, model, system prompt, tools, MCP servers and skills. Threads persist, so the coordinator can follow up with the same subagent later. — [skill ref] [Managed Agents: Multi-agent orchestration](https://platform.claude.com/docs/en/managed-agents/multiagent-orchestration)
- **Limits:**
  - up to 20 roster entries (at most one `self`);
  - one level of delegation, enforced: rostering an agent that itself has `multiagent` set fails validation;
  - at most 25 child threads per session, idle ones included;
  - up to 10 open workflow runs by default;
  - a run's lifetime defaults to 24 hours, and a run is capped at 1,000 (the skill ref says a job with reviews "could go over the run's limit of 1,000").
  - Source: [skill ref] [Multi-agent orchestration](https://platform.claude.com/docs/en/managed-agents/multiagent-orchestration)
- The coordinator automatically gets the delegation tools `list_agents` and `send_to_agent`. "Spawning returns immediately; the subagent's report arrives in a later coordinator turn." Subagents "see none of the coordinator's conversation, so each task must carry the paths, constraints, and report format it needs." — [skill ref] [Multi-agent orchestration](https://platform.claude.com/docs/en/managed-agents/multiagent-orchestration)
- Anthropic's worked example for an engineering team:
  - Roles: an "Engineering lead" (Opus 5.5) makes the change itself and sends it in parallel to three read-only "Concurrency reviewer" threads (Sonnet 5.5; read, glob and grep only) and a "Test writer" (Sonnet 5.5, told "Do not edit non-test code").
  - The lead then de-duplicates the findings, checks each one against the code, fixes, and has the tests re-run. It keeps "design decisions and the final summary for yourself".
  - Advice: start the roster with `{"type":"self"}`, then add cheaper workers such as Haiku 5.5 for reading-heavy subtasks.
  - Source: [skill ref] [Multi-agent orchestration](https://platform.claude.com/docs/en/managed-agents/multiagent-orchestration)
- Fit: "Poor fit: a small single-step task - every delegation costs a round-trip and a re-briefing." For one question at a time, avoid extra solvers, checkers or voters: "each extra pass multiplies the cost of every answer." — [skill ref] [Multi-agent orchestration](https://platform.claude.com/docs/en/managed-agents/multiagent-orchestration)
- **Superseded:** the older `{"type":"coordinator","agents":[...]}` form delegates only to the agents it lists and cannot start workflow runs. Migrate to `multiagent_20261001`. — [skill ref] [Multi-agent orchestration](https://platform.claude.com/docs/en/managed-agents/multiagent-orchestration)
- Dynamic workflow runs: with `workflows: {type: "enabled"}` (the default on this type), the agent writes a program that runs many agents in phases, and the server executes it in the background. Progress arrives as `workflow_run.*` events (created, phase_started, phase_ended, status_ended). — [skill ref] [Multi-agent orchestration](https://platform.claude.com/docs/en/managed-agents/multiagent-orchestration)
- An advisor model can be consulted mid-turn. Advisor threads don't count toward the 25-thread limit and are billed at the advisor model's rates. — [skill ref]

**Environments**
- Two networking modes for cloud environments:
  - `unrestricted`: full egress apart from a safety blocklist.
  - `limited`: deny by default, with opt-in `allowed_hosts`, `allow_package_managers` and `allow_mcp_servers`.
  - Under `limited`, `allowed_hosts` also restricts `web_search` and `web_fetch`.
  - Source: [skill ref] [Managed Agents: Environments](https://platform.claude.com/docs/en/managed-agents/environments)
- With `config: {type: "self_hosted"}`, tool execution moves to your own infrastructure through an outbound-polling worker while the agent loop stays at Anthropic. — [skill ref] [Self-hosted sandboxes](https://platform.claude.com/docs/en/managed-agents/self-hosted-sandboxes)
- A `github_repository` resource clones a repo into the container. "`authorization_token` is never placed inside the container"; git push and pull go through an Anthropic-side proxy that injects the token. — [skill ref] [Managed Agents: GitHub](https://platform.claude.com/docs/en/managed-agents/github)

**Tools, permissions and vaults**
- Permission policies:
  - `always_allow` is the default for the built-in agent toolset.
  - `always_ask` is the default for MCP toolsets. The session idles with `requires_action` until a `user.tool_confirmation` arrives.
  - `auto`: the server evaluates each call and either runs it, denies it as high-risk (no client override), or pauses for approval.
  - Source: [skill ref] [Permission policies](https://platform.claude.com/docs/en/managed-agents/permission-policies)
- Custom tools: the agent emits `agent.custom_tool_use` and the client returns `user.custom_tool_result`. This is how host-side capabilities, such as Agent Studio's `assign_task` or `request_merge`, would be exposed. Custom tool names starting `ant__` are reserved and blocked when workflows are on. — [skill ref] [Managed Agents: Tools](https://platform.claude.com/docs/en/managed-agents/tools)
- Vaults hold `mcp_oauth`, `static_bearer` and `environment_variable` credentials.
  - "the sandbox sees only an opaque placeholder; the real secret is substituted into the outbound request at egress", only on requests to the credential's allowed hosts. Substitution covers headers and body, not the URL path.
  - "code running in the sandbox … cannot read a vaulted credential, even under prompt injection, unless a service sends it back."
  - `environment_variable` credentials are not yet supported on self-hosted sandboxes. There, keep the secret host-side behind a custom tool.
  - Source: [skill ref] [Managed Agents: Vaults](https://platform.claude.com/docs/en/managed-agents/vaults)
- Memory stores (public beta, header `agent-memory-2026-07-22`) are workspace-scoped document sets mounted as a directory. Every write creates an immutable version, so you can audit, roll back or redact. "Never store credentials … in memory stores." — [skill ref] [Managed Agents: Memory](https://platform.claude.com/docs/en/managed-agents/memory)

**Scheduling, outcomes and observability**
- Scheduled deployments: a cron `expression` plus an IANA `timezone`, at minute granularity at most. Each firing creates a session from `initial_events`. A manual trigger is `POST /v1/deployments/{id}/run`. Because nobody streams a scheduled session, paused approvals need a webhook handler. — [skill ref] [Managed Agents docs](https://platform.claude.com/docs/en/managed-agents/overview)
- Outcomes: send `user.define_outcome` with a rubric. A separate grader with its own context scores each iteration and returns per-criterion gaps until the work passes or hits `max_iterations`. Recommended for sessions that produce one deliverable, such as a PR. — [skill ref] [Define outcomes](https://platform.claude.com/docs/en/managed-agents/define-outcomes)
- Observability: the Console session viewer shows the transcript, per-tool stats, cost and threads. OpenTelemetry tracing is also available. — [skill ref] [Observability](https://platform.claude.com/docs/en/managed-agents/observability)

**Pricing**
- "model tokens at each served model's list price, web searches at $10 per 1,000, and session running time at $0.08/hour."
  - Runtime is priced on `active_seconds`, with "concurrent-thread overlap counted once".
  - A session `budget` is a hard dollar cap measured at list price and given in cents. The platform checks it before each model request.
  - Source: [skill ref] [Pricing](https://platform.claude.com/docs/en/about-claude/pricing)
- List token prices for cost modeling (skill table cached 2026-11-03):

  | Model | Input $/M tokens | Output $/M tokens |
  |---|---|---|
  | Opus 5.5 (default model) | $4 | $20 |
  | Sonnet 5.5 | $2 | $10 |
  | Haiku 5.5 | $0.10 | $0.50 |
  | Fable 5.2 | $8 | $40 |

  Source: [skill ref] [Models overview](https://platform.claude.com/docs/en/about-claude/models/overview)

### Inferences
- Managed Agents' native multi-agent model is **shared filesystem, one container per session**. That differs from Agent Studio's model of one branch and one worktree per task. To keep per-task isolation on Managed Agents, Agent Studio could either:
  - run each worker as its own session, with its own container and repo clone, coordinated by Agent Studio through custom tools (this keeps the existing `assign_task`/`wait_task` design); or
  - use one session with a roster and have each thread create its own `git worktree` inside the shared container, accepting weaker isolation.
- The one-level delegation limit and the 20-entry roster rule out a native CTO, then tech lead, then coder hierarchy. A CTO agent would have to be the coordinator itself, or live outside the session as a separate session driven by Agent Studio.
- The vault plus git-proxy model fits a DevOps agent: deploy tokens never enter the sandbox. A DevOps agent with `always_ask` on deployment tools maps naturally onto the human merge and deploy gate.
- Outcomes (a separate grader) is Anthropic's hosted form of the evaluator/reviewer agent and could stand in for part of the "reviewer" role per task.

### Gaps
- The platform docs pages were not opened in this session. The Managed Agents details above come from Anthropic's bundled skill reference (a first-party document, cached about Nov 2026), so verify exact limits (20, 25, 10, 1,000, 24 h) and the $0.08/hour price against platform.claude.com before quoting them as final.
- No public GA date for Managed Agents was found. As of Dec 2026 it is still marked beta.
- Concurrency and rate limits per organization (how many sessions can run at once) were not found.

## Q4. Anthropic's engineering posts: concrete recommendations and numbers for agent teams, with emphasis on coding

### Takeaway
Across 2024-2026, Anthropic's lessons are consistent:
- Start with the simplest system and add agents only when parallelism or specialization pays for its coordination cost.
- Use an orchestrator with workers when subtasks are independent.
- Give every delegated task an explicit, self-contained brief.
- Keep evaluation separate from generation, because self-grading "reliably skew[s] positive".
- Persist state in files and git (feature lists, progress files, init scripts, lock files).
- Make tests nearly perfect and quiet.
- Expect large token multiples: about 15x chat for multi-agent research, about 20x for a full app-building harness, and $20k for a 16-agent compiler run.
- Re-check harness assumptions with each new model.

### Cited Findings
**"How we built our multi-agent research system" (2025-06-13)** — [fetched](https://www.anthropic.com/engineering/multi-agent-research-system)
- Architecture: orchestrator with workers. The LeadResearcher (Opus 4) plans and saves its plan to Memory, because context "beyond 200,000 tokens gets truncated". Subagents (Sonnet 4) search in parallel, and a CitationAgent attributes claims to sources.
- Results and cost:
  - The multi-agent system "outperformed single-agent Opus 4 by 90.2%" on an internal research eval.
  - On BrowseComp, three factors explained 95% of performance variance, and token usage alone explained 80%.
  - Agents use about 4x the tokens of chat; multi-agent systems use about 15x.
- Delegation and effort:
  - "Teach the orchestrator to delegate": give each subagent an objective, output format, tool guidance and task boundaries. Vague instructions caused duplicated work.
  - Scale effort to complexity: "1 agent with 3-10 tool calls" for fact-finding, 2-4 subagents with 10-15 calls each for comparisons, and more than 10 subagents for complex research.
- Speed and tooling:
  - Parallelism: the lead spawns 3-5 subagents at once, and each subagent uses 3 or more tools in parallel. This "cut research time by up to 90%".
  - A tool-testing agent rewrote flawed MCP tool descriptions, cutting task completion time by 40%.
- Artifacts: subagents write outputs to the filesystem and pass lightweight references back, which reduces the "game of telephone" effect and token overhead.
- Evals: start with about 20 real queries right away. Use an LLM judge (one prompt, a 0.0-1.0 score plus pass/fail), keep human testing, and use end-state evaluation for stateful agents.
- Production:
  - Errors compound, so resume from checkpoints rather than restarting, and add retry logic.
  - Use full production tracing.
  - Use **rainbow deployments** to shift traffic gradually while old agents keep running.
  - Synchronous subagent execution is a bottleneck, but async "complicates coordination, state consistency, and error handling".
- Where multi-agent fits poorly: "some domains that require all agents to share the same context or involve many dependencies between agents are not a good fit … most coding tasks" fall in this group.

**"Building effective agents" (2024-12-19)** — [prior reading](https://www.anthropic.com/engineering/building-effective-agents)
- Distinguishes **workflows** (LLMs and tools run through predefined code paths) from **agents** (the LLM directs its own process and tool use).
- Advice: start with the simplest solution and add complexity only when it demonstrably improves outcomes.
- Patterns: prompt chaining, routing, parallelization (sectioning and voting), **orchestrator-workers** (a central LLM breaks down tasks dynamically; cited as fitting coding changes across many files), and **evaluator-optimizer** (one LLM generates, another critiques in a loop).
- Principles: simplicity, transparency (show planning steps), and a carefully engineered agent-computer interface (tool docs and testing).
- The 2026-03-24 harness post re-quotes its rule to "find the simplest solution possible, and only increase complexity when needed". — [Harness design post](https://www.anthropic.com/engineering/harness-design-long-running-apps)

**"Effective context engineering for AI agents" (2025-09-29)** — [prior reading](https://www.anthropic.com/engineering/effective-context-engineering-for-ai-agents)
- Context is a finite resource with diminishing returns ("context rot"). Aim for the smallest set of high-signal tokens.
- Write system prompts at the "right altitude".
- Retrieve context just in time through lightweight identifiers such as file paths.
- Long-horizon techniques: compaction, structured note-taking (NOTES.md-style), and sub-agent architectures in which subagents explore with many tokens but return condensed summaries (on the order of 1-2k tokens).

**"Writing effective tools for agents — with agents" (2025-09-11)** — [prior reading](https://www.anthropic.com/engineering/writing-tools-for-agents)
- Process: prototype tools, evaluate them with realistic tasks, and let Claude optimize them.
- Build fewer, higher-level tools rather than wrapping every API endpoint, and namespace them.
- Return meaningful, token-efficient context: human-readable identifiers, a concise/detailed `response_format`, pagination and truncation. Claude Code caps tool responses at 25k tokens by default.
- Prompt-engineer the tool descriptions.

**"Effective harnesses for long-running agents" (2025-11-26)** — [fetched](https://www.anthropic.com/engineering/effective-harnesses-for-long-running-agents)
- An **initializer agent** sets up `init.sh`, a progress log (`claude-progress.txt`) and an initial git commit. **Coding agents** then make incremental progress, one feature per session.
- The feature list held over 200 features, all marked failing at the start. Agents may change only `passes`: "It is unacceptable to remove or edit tests". JSON was chosen over Markdown because the model is less likely to overwrite it.
- Each session starts by reading git logs, progress files and the feature list, then runs a basic end-to-end test before new work.
- Testing: Claude marked features done after only unit tests or curl checks. Browser automation (Puppeteer MCP) "greatly improved" results.
- Failure modes: declaring victory early, leaving the environment broken, marking features done without testing, and wasting time working out how to run the app.
- Open question from the post: whether specialized testing, QA or cleanup agents beat a single general coding agent is unresolved.

**"Building a C compiler with a team of parallel Claudes" (2026-02-05, Nicholas Carlini)** — [fetched](https://www.anthropic.com/engineering/building-c-compiler)
- Scale and output:
  - 16 parallel Opus 4.6 agents, nearly 2,000 Claude Code sessions over two weeks.
  - About $20,000; 2B input and 140M output tokens.
  - About 100k lines of Rust. It builds Linux 6.9 on x86, ARM and RISC-V and passes about 99% of most compiler test suites.
- Harness:
  - A bash loop relaunches Claude. Each agent runs in its own Docker container with a local clone of a shared bare upstream repo.
  - Tasks are locked by writing files to `current_tasks/`, and git sync forces a conflicting claimant to pick another task.
  - The agent pulls, merges and pushes, then releases its lock. "Merge conflicts are frequent, and Claude handles them."
  - There is **no orchestrator agent** and no other inter-agent communication.
- Specialist roles: deduplication, compiler performance, generated-code efficiency, Rust design critique, documentation.
- Tests:
  - Tests must be nearly perfect, or Claude solves the wrong problem. CI was added to stop regressions.
  - Print only a few lines and log details to files, with "ERROR" plus the reason on one line so grep finds it.
  - A `--fast` option runs a deterministic 1% or 10% sample per agent to counter "time blindness".
  - Agents maintain READMEs and progress files.
- Where parallelism broke down: on one giant task (the Linux kernel), "all agents hit the same bug and overwrote each other's fixes". The fix was using GCC as a known-good oracle so different agents fixed different files.
- Warning: passing tests can be mistaken for finished work, and the author is uneasy about deploying software nobody has personally verified.

**"Harness design for long-running application development" (2026-03-24, Prithvi Rajasekaran)** — [fetched](https://www.anthropic.com/engineering/harness-design-long-running-apps)
- A GAN-inspired **planner, generator and evaluator** design. Agents "reliably skew positive when grading their own work", so a separate, tuned evaluator uses Playwright MCP to click through the app.
- **Sprint contracts**: the generator and evaluator agree on what "done" means before each sprint and communicate through files. Each criterion has a hard threshold.
- Cost and result:
  - A solo run took 20 minutes and cost $9, and its core feature was broken.
  - The full harness took 6 hours and cost $200 (over 20x more), and the feature worked.
  - A later DAW build cost $124.70 over 3h50m.
- On Opus 4.6, the sprints were removed. The planner was kept because "without the planner, the generator under-scoped". The evaluator ran once at the end. Its value depends on whether a task is "beyond what the current model does reliably solo".
- Context: compaction does not cure "context anxiety". Context resets were needed for Sonnet 4.5, but Opus 4.5 "largely removed that behavior".
- Re-examine the harness with every new model.

**"Scaling Managed Agents" (2026-04-08)** — [fetched](https://www.anthropic.com/engineering/managed-agents)
- Context resets added for Sonnet 4.5 "had become dead weight" on Opus 4.5. Design stable interfaces that outlast any single harness implementation.

**"Building effective human-agent teams" (2026-06-24, Kristen Swanson)** — [fetched](https://claude.com/blog/building-effective-human-agent-teams)
- Agents hold distinct roles with their own credentials, skills and tools. Codebase-maintenance agents (triage, planning, coding, review, status reporting): "Each owns a clear task and works on its own schedule; people set the goals and review output."
- Teams added a release-manager agent as projects grew.
- Practices:
  - a "Doer-Verifier" pattern;
  - humans review every decision at first, then agents are taught to escalate hard tradeoffs;
  - a weekly "lessons & missteps" report;
  - a roster of human and agent owners;
  - "if it's not written down and accessible, it doesn't exist".
- One team dispatched agents on 500 bug fixes after building trust.
- Failure modes: side fleets of personal AIs that duplicate work, agents overwhelming humans with questions (batch them), and guardrails that need retesting as models change.

**"Redesigning source control at Anthropic" (2026-10-13)** — [fetched](https://www.anthropic.com/engineering/redesigning-source-control)
- Merges to Anthropic's monorepo went from about 2,500 per day (May 2026) to "over 30,000 per day" (Sept 2026). The bottleneck moved to "developer infrastructure built for human scale".
- A global merge-queue lock could not scale. Anthropic invested in post-merge and pre-deploy testing instead, and Claude "can typically fix these conflicts faster than humans can even identify them".
- Code review: adversarial code review is used, but it is sometimes "myopic" and prone to over-engineering. Engineers "still review every change request" but focus on intent. Their main role was often to tell Claude "no".

**Dynamic workflows blog (2026-06-02)** — [fetched](https://claude.com/blog/a-harness-for-every-task-dynamic-workflows-in-claude-code)
- "most traditional coding tasks do not need a panel of 5 reviewers"; "parallelism and specialization have to earn their coordination cost"; workflows "are best suited for complex, high value tasks".
- Recommended fix pattern: "Spin off a subagent for every fix in a worktree to make the fix, then have another agent adversarially review, and merge them."

**Other 2026 posts (titles and dates from the [engineering index, fetched](https://www.anthropic.com/engineering), content not read)**
- "Demystifying evals for AI agents" (2026-01-09)
- "Quantifying infrastructure noise in agentic coding evals" (2026-02-05)
- "An update on recent Claude Code quality reports" (2026-04-23)
- "The components of agent memory" (2026-11-06)

### Inferences
Mapped to Agent Studio:
- **Reviewer and tester as separate agents.** This is well supported: self-grading skews positive; doer-verifier; Managed Agents outcomes use a separate grader; workflows use adversarial verification. Anthropic also warns that reviewer panels are often unnecessary for routine coding and that adversarial review can be "myopic" and over-engineer. Use one reviewer by default and scale up for risky or large diffs.
- **Per-task branch and worktree plus merge.** The C compiler run (local clones, lock files, frequent merges resolved by Claude) and dynamic workflows (a worktree per fix, then review, then merge) both validate this. The kernel episode shows that parallelism fails on a single shared bottleneck task. The tech lead should split work by files or modules and keep tasks that share a bottleneck sequential.
- **`wait_task` is synchronous.** The research post names synchronous waiting as a bottleneck. Managed Agents makes spawning asynchronous, with reports arriving in later turns. Consider non-blocking dispatch with callbacks or notifications.
- **State in files.** Adopt the long-running-harness pattern per project: a feature/task list in JSON with a `passes` flag, a progress file, `init.sh`, and git commits as checkpoints. Agents should start each task by reading these.
- **Proposed new roles.** Evidence supports a **PM agent** only as a "planner" that expands short prompts into specs, since generators under-scope without one. It supports a **DevOps or release-manager agent** as a role teams added "as projects grew", provided it owns a distinct, verifiable deliverable. Anthropic gives no evidence for a **CTO** layer above a tech lead, and its products cap delegation at one level (Managed Agents) or one lead (agent teams). A CTO agent would mostly add coordination cost and token spend (about 15x chat for multi-agent setups).
- **Human merge gate.** Anthropic still has humans review every change, focused on intent. Its human-agent teams guidance is to start with full human review and gradually let agents escalate only hard tradeoffs.

### Gaps
- "Building effective agents", "Effective context engineering" and "Writing tools for agents" were not re-fetched. Their details above come from [prior reading], so verify any specific number (for example the 25k-token tool-response cap, or 1-2k-token summaries) before quoting it.
- No Anthropic post was found that gives measured comparisons of coding-agent team topologies (for example coder plus reviewer vs a solo coder) with published pass rates. The long-running-harness post lists this as an open question.
- No Anthropic engineering post dedicated to "agent teams" in Claude Code was found in the visible index. The Futurum and other secondary write-ups refer to the C compiler post.
- The Claude Code "Code Review" product (multi-agent PR review, linked at code.claude.com/docs/en/code-review) was not researched.

## Q5. When Anthropic says NOT to use multi-agent, and single-writer or ownership patterns

### Takeaway
Anthropic repeatedly says multi-agent setups fit **parallelizable, read-heavy or independently ownable** work. They fit poorly with **shared state, many dependencies, same-file edits and sequential tasks**, which describes most coding. Anthropic does not use the phrase "single writer". Its recommended pattern is effectively single-writer **per file set**: one owner per set of files or worktree, with reviewers and testers kept read-only or restricted to test files, and merges serialized through git.

### Cited Findings
- "some domains that require all agents to share the same context or involve many dependencies between agents are not a good fit for multi-agent systems today"; most coding tasks have fewer truly parallelizable tasks than research. — [Multi-agent research system (2025-06-13)](https://www.anthropic.com/engineering/multi-agent-research-system)
- "For sequential tasks, same-file edits, or work with many dependencies, a single session or subagents are more effective." "Two teammates editing the same file leads to overwrites. Break the work so each teammate owns a different set of files." — [Agent teams docs](https://code.claude.com/docs/en/agent-teams)
- Use the main conversation, not subagents, when "Multiple phases share significant context" or for "a quick, targeted change". — [Subagents docs](https://code.claude.com/docs/en/sub-agents)
- "most traditional coding tasks do not need a panel of 5 reviewers … parallelism and specialization have to earn their coordination cost." — [Dynamic workflows blog (2026-06-02)](https://claude.com/blog/a-harness-for-every-task-dynamic-workflows-in-claude-code)
- In Managed Agents a "Poor fit: a small single-step task - every delegation costs a round-trip and a re-briefing". Its engineering-team example keeps one writer: the lead "Make[s] the change yourself", reviewers have only read, glob and grep, and the test writer must "not edit non-test code". — [skill ref] [Multi-agent orchestration](https://platform.claude.com/docs/en/managed-agents/multiagent-orchestration)
- A parallel run on one shared bottleneck failed: on the Linux kernel, "all agents hit the same bug and overwrote each other's fixes". It worked again only once the work was re-partitioned by file using a GCC oracle. — [C compiler post](https://www.anthropic.com/engineering/building-c-compiler)
- Anthropic recommends starting newcomers on non-code team tasks (review, research, investigation) before parallel implementation, because of "the coordination challenges that come with parallel implementation". — [Agent teams docs](https://code.claude.com/docs/en/agent-teams)
- Building effective agents: prefer the simplest workflow, and use agents only when flexibility is needed. — [prior reading](https://www.anthropic.com/engineering/building-effective-agents); re-quoted in [Harness design post](https://www.anthropic.com/engineering/harness-design-long-running-apps)

### Inferences
- In Agent Studio terms:
  - each coder task should own a disjoint file or module set on its own branch;
  - reviewer agents should be read-only (no Write or Edit, git read-only);
  - tester agents should be limited to test paths;
  - the merge gate serializes integration.
- That design already matches Anthropic's implicit single-writer-per-scope pattern.
- The tech lead should refuse to parallelize tasks that touch the same files or that have an ordering dependency, and run them sequentially in one worktree instead.

### Gaps
- There is no Anthropic document that formally names a "single-writer" pattern. The pattern above is inferred from the role and tool restrictions in Anthropic's examples.

## Q6. Security guidance for agent teams: sandboxing, permission prompts and prompt injection

### Takeaway
Anthropic's position (May 2026) is to "design for containment at the environment layer first, then steer behavior at the model layer". In practice that means:
- OS or VM sandboxes;
- egress allowlists treated as capability grants;
- credentials kept out of sandboxes through proxies and vaults;
- deferring project-local config until trust is granted;
- treating sub-agent output as untrusted, a known injection channel.

Within agent teams, teammates inherit the lead's permission mode, including bypass. Messages between agents cannot approve permission prompts. Auto mode treats relayed approvals as untrusted.

### Cited Findings
**Containment across products ("How we contain Claude across products", 2026-05-25)** — [fetched](https://www.anthropic.com/engineering/how-we-contain-claude)
- Layers:
  - Claude Code's OS sandbox (Seatbelt on macOS, bubblewrap on Linux; writes limited to the workspace; network off by default; open-sourced).
  - Proxies that enforce network and file policy.
  - Cowork credentials that stay in the host keychain, with a per-session scoped token.
  - claude.ai code running in gVisor containers.
- Multi-agent risk: "If sub-agent output is treated as more trusted than raw tool results, it can become a prompt-injection channel." Persistent memory (CLAUDE.md, mounted workspaces, scheduled-agent state) can carry poisoned content across sessions.
- Numbers:
  - The sandbox gave an 84% reduction in permission prompts.
  - Users approved about 93% of prompts, which signals approval fatigue.
  - Opus 4.7 prompt-injection success on Gray Swan: about 0.1% single-attempt, about 5-6% after 100 adaptive attempts.
  - Auto mode catches about 83% of overeager behaviors.
  - A phished prompt achieved exfiltration in 24 of 25 retries in internal red-teaming.
- Recommendations:
  - "Treat egress allowlists as capability grants."
  - Keep credentials out of the sandbox.
  - "Defer parsing and execution of project-local config (such as hooks) until the user accepts a trust prompt."
  - Inspect tool outputs live, even from trusted tools.
  - Use least privilege (for example read-only database access) and resolve symlinks before validating paths.
  - Prefer battle-tested primitives, because custom proxies and allowlists were where flaws appeared.

**Auto mode (2026-03-25)** — [fetched](https://www.anthropic.com/engineering/claude-code-auto-mode)
- Design:
  - A server-side prompt-injection probe on tool outputs, plus a two-stage transcript classifier (Sonnet 4.6).
  - The classifier sees only user messages and tool calls; tool outputs and assistant prose are stripped.
  - Subagent spawns are reviewed (tier 3).
- Error rates:
  - False-positive rate on real traffic: 0.4% for the full pipeline.
  - False-negative rate on real overeager actions: 17%.
  - False-negative rate on synthetic exfiltration: 5.7%.
- Multi-agent: auto mode checks at delegation (it "can deny a subagent task before it starts") and on return (it reviews the subagent's full action history and prepends a warning rather than blocking).
- Deny-and-continue: escalate after 3 consecutive or 20 total denials; headless `-p` terminates instead.
- It "is not a drop-in replacement for careful human review on high-stakes infrastructure."

**Agent teams permissions** — [Agent teams docs](https://code.claude.com/docs/en/agent-teams)
- "A new teammate starts with the lead's mode, including `bypassPermissions` mode". In-process teammates follow the lead's mode while the lead is in acceptEdits, auto or bypass. You cannot set a per-teammate mode at spawn.
- Teammate permission prompts surface in the lead session.
- "A message that a teammate … sends with `SendMessage` can't answer a permission prompt on your behalf." In auto mode the classifier "treats an approval claim relayed from another agent as untrusted input" and reviews `SendMessage` messages before delivery.
- A teammate brought back re-applies a project `.claude/agents/` definition "only if you've trusted the folder the agent file is in".

**Dynamic workflows** — [blog](https://claude.com/blog/a-harness-for-every-task-dynamic-workflows-in-claude-code)
- Quarantine pattern: "barring the agents that read untrusted public content from taking high-privilege actions."

**Managed Agents** — [skill ref] [Vaults](https://platform.claude.com/docs/en/managed-agents/vaults), [Permission policies](https://platform.claude.com/docs/en/managed-agents/permission-policies)
- Vaulted secrets are substituted at egress and are never in the sandbox, even under prompt injection.
- MCP toolsets default to `always_ask`. Anthropic advises keeping them there rather than `auto`, because `auto` "lets calls to a third-party service run with no one reviewing them".
- Roster agents' web domain lists "layer, never widen" (allow-lists intersect).
- Use `limited` networking with explicit `allowed_hosts`.

**Agent SDK multi-tenant isolation** — [Claude Code features page](https://code.claude.com/docs/en/agent-sdk/claude-code-features)
- Default `query()` options are not safe for multi-tenant isolation. Use a separate filesystem per tenant, `settingSources: []`, and disable auto memory.

### Inferences
For Agent Studio:
- Run each worker in the Claude Code sandbox, or in a container or VM per worktree, with network off or allowlisted.
- Never give coder, tester or reviewer agents the merge or push credentials. Keep `request_merge` as a host-side MCP tool behind the human gate, the same pattern as Managed Agents custom tools and vaults.
- Treat worker reports returned through `wait_task` as untrusted data in the tech lead's context. Do not let a worker's text "approve" anything.
- Do not run workers with `bypassPermissions` just because the lead does.
- A DevOps agent is the highest-risk role, because it reaches deploy credentials and production egress. Keep it on `always_ask`/manual for deploy actions, and quarantine it from agents that read untrusted content (issues, web pages, dependency READMEs).
- A PM agent that reads external tickets or web content should have no write or exec privileges.
- Repo-local `.claude/` hooks and CLAUDE.md in a worktree execute or load by default through `settingSources`. Agent Studio should gate them behind its own trust decision, especially for repos it did not author.

### Gaps
- The Oct 2025 post "Beyond permission prompts: making Claude Code more secure and autonomous" (claude-code-sandboxing) was not re-fetched. Its 84% figure is cited here through the May 2026 containment post.
- The Agent SDK "Secure deployment" page (code.claude.com/docs/en/agent-sdk/secure-deployment) and the Managed Agents "Self-hosted sandboxes - security" page were not fetched.
- No Anthropic guidance specific to prompt injection *between* coding agents through shared git content (for example a malicious commit message or code comment written by one agent and read by another) was found, beyond the general sub-agent-output and persistent-memory warnings.
