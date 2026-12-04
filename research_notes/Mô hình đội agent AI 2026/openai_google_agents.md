# OpenAI and Google agent-team / coding-agent products and patterns (as of 4 Dec 2026)

Scope note: research done 4 Dec 2026. "Primary" means openai.com, OpenAI docs (developers.openai.com now 308-redirects to learn.chatgpt.com/docs/*, observed 4 Dec 2026), jules.google, antigravity.google, blog.google, developers.googleblog.com, research.google, adk.dev, github.com/google, linuxfoundation.org, a2a-protocol.org. "Secondary" means press, Wikipedia or blogs, and is marked. Model names such as GPT-6 Luna, GPT-6.1 Sol, GPT-6.2 Sol/Astra and Gemini 3.5 Flash appear on primary pages fetched 4 Dec 2026 and are reported as found.

**Major status changes in 2026 (read first):**
- **Jules is being shut down.** Google announced on 29 Oct 2026 that Jules "will wind down on December 31, 2026". It went read-only on 11 Nov 2026, and Google points users to Antigravity.
- **Agent Builder is gone.** OpenAI shut down Agent Builder (part of AgentKit) on 30 Nov 2026. The replacements are the Agents SDK or ChatGPT Workspace Agents.
- **Antigravity 2.0 launched at Google I/O on 19 May 2026** as a standalone multi-agent desktop app, with a CLI and SDK. Its CLI replaces Gemini CLI for consumers.
- **The Codex app was merged into the ChatGPT desktop app on 9 Jul 2026.** Codex cloud tasks now start from ChatGPT via "Work in > Cloud".

---

## 1. OpenAI Codex (cloud, CLI, IDE, app): isolation, parallelism, best-of-N, AGENTS.md, internet, review, PRs, triggers, pricing

### Takeaway
By late 2026 Codex has three layers:
- **Local agent:** CLI, IDE and desktop, sandboxed at the OS level. It has built-in git-worktree isolation and subagents (default, worker and explorer built-ins, plus custom TOML agents), which are on by default.
- **Cloud agent:** one VM per task, with an install script, network allowlist and proxy-injected secrets. It can open PRs, and can be triggered from GitHub, Slack and Linear.
- **GitHub reviewer:** triggered by `@codex review` or automatic review. It posts only P0/P1 findings and follows `## Code Review Rules` sections in AGENTS.md.

Codex is bundled into ChatGPT plans:
- Cloud features start at Plus ($20/mo).
- Pro costs $100, $200 or $500.
- API-key users get no cloud features.

### Cited Findings

**Timeline and scale**
- **16 Apr 2025:** Codex CLI released as open source. **16 May 2025:** Codex cloud launched as a research preview on codex-1, an o3-derived model. "Each Codex task runs in a separate cloud environment preloaded with the user's repository"; "Most tasks take between 1 and 30 minutes" — [Wikipedia: Codex (AI agent)](https://en.wikipedia.org/wiki/Codex_(AI_agent)) (secondary, citing [openai.com/index/introducing-codex](https://openai.com/index/introducing-codex/))
- **6 Oct 2025: Codex general availability.** Added:
  - a Slack integration: "Tag @Codex in a Slack channel or thread and it will automatically gather the context it needs", then it picks an environment and replies with a link to a cloud task;
  - the Codex SDK (TypeScript first): "Embed the same agent that powers the Codex CLI into your own workflows";
  - admin tools for editing and deleting cloud environments, managed config for local CLI/IDE, and analytics.

  Slack and the SDK were available on Plus, Pro, Business, Edu and Enterprise. Cloud tasks began counting toward Codex usage on 20 Oct 2025. OpenAI also said nearly all OpenAI engineers use Codex. — [OpenAI, Codex is now generally available](https://openai.com/index/codex-now-generally-available/)
- **2 Feb 2026: Codex desktop app launched** (macOS first, Windows on 4 Mar 2026). It provides:
  - "Agents run in separate threads organized by projects";
  - built-in worktree support, so several agents can work on the same repo, each with an isolated copy of the code;
  - diff review with comments, and the option to open the diff in an editor;
  - Skills;
  - Automations: scheduled background tasks whose results land in a **review queue**.

  Sandbox defaults: agents can edit only their working folder or branch and use cached web search. Network access and other elevated commands need approval, and teams can write rules that auto-approve some commands. — [OpenAI, Introducing the Codex app](https://openai.com/index/introducing-the-codex-app/)
- **Feb 2026:** OpenAI described one shared "App Server" behind the CLI, VS Code extension, web, macOS app and third-party IDEs. **5 Feb 2026:** GPT-5.3-Codex released; a Cerebras-hosted "Spark" variant followed about a week later. **5 Mar 2026:** GPT-5.4 and a Windows sandbox built on restricted tokens and filesystem ACLs. **Mar 2026:** Codex Security, an AppSec agent derived from "Aardvark". **27 Mar 2026:** an enterprise plugin system for packaging and governing workflows and MCP configs. **9 Jul 2026:** the Codex app merged with the ChatGPT desktop app. — [Wikipedia: Codex (AI agent)](https://en.wikipedia.org/wiki/Codex_(AI_agent)) (secondary; cites InfoQ, Reuters, InfoWorld, 9to5mac)
- **Usage:** 1.6M weekly active users on 4 Mar 2026 (Fortune) and more than 2M by mid-March 2026 — [Wikipedia](https://en.wikipedia.org/wiki/Codex_(AI_agent)) (secondary)
- **Mar 2026 security flaw:** a since-patched bug let malicious GitHub branch names inject commands and steal GitHub tokens. This is relevant to any app that passes branch names into shells. — [Wikipedia citing SecurityWeek](https://en.wikipedia.org/wiki/Codex_(AI_agent)) (secondary)

**Cloud task isolation and environment (current docs, fetched 4 Dec 2026)**
- "Each cloud task runs in a VM." Each task has its own workspace and keeps running while the user's computer sleeps. Saved VM state is recoverable "for up to seven days after you last start a turn or resume the task."
- VM sizes: Plus gets 2 vCPU, 8 GiB RAM and 8 GiB disk. Pro, Business, Enterprise and Edu get 4 vCPU, 16 GiB and 32 GiB. Enterprise can get larger or custom VMs.
- Environment setup uses an "Install script" and a "Start skill". Repository refreshes keep dependency caches.
- Environment variables are passed to programs directly. Network secrets work differently: "Programs receive a placeholder; the proxy substitutes the real value for allowed destinations" (HTTPS on port 443 only).
- Internet: either "Enable all public internet access", or, when that is off, only package managers plus "Additional allowed domains". "Skills stored in your repository are available in cloud tasks."
- — [ChatGPT/Codex docs: Cloud environments](https://learn.chatgpt.com/docs/environments/cloud-environments.md)
- **Superseded model (2025 docs):** internet was available during the setup-script phase. The agent phase was offline by default and could be enabled per environment with a domain allowlist and allowed HTTP methods. Secrets were removed before the agent phase. All traffic went through an HTTP/HTTPS proxy. — [OpenAI docs: Agent internet access](https://developers.openai.com/codex/cloud/agent-internet), [Cloud environments](https://developers.openai.com/codex/cloud/environments). The current doc describes VMs and proxy-injected secrets, which differs from the 2025 container, two-phase design. **Flag: superseded.**
- Starting cloud tasks: "start a chat and choose Work in > Cloud" in ChatGPT web or desktop, Codex on mobile, or the CLI ("Start a task from your terminal, or list recent cloud chats"). Repos come from connected GitHub **or GitLab**. Review flow: "Inspect changed files and check results, request follow-up changes, and commit or open a pull request when you're ready." — [ChatGPT/Codex docs: Cloud](https://learn.chatgpt.com/docs/cloud)

**Best-of-N**
- OpenAI announced that Codex "generates multiple responses simultaneously" for one task, rolling out to Pro, Enterprise, Team, Edu and Plus in 2025 — [OpenAI Community announcement](https://community.openai.com/t/codex-generates-multiple-responses-simultaneously/1287639.md) (title and snippet only)
- A third-party blog documents `codex cloud exec --env ENV_ID --attempts 3 "…"` with 1–4 attempts — [codex.danielvaughan.com, 1 Apr 2026](https://codex.danielvaughan.com/2026/04/01/codex-cloud-exec-best-of-n-attempts/) (secondary, unofficial)
- The current cloud docs fetched 4 Dec 2026 do **not** mention best-of-N — [learn.chatgpt.com/docs/cloud](https://learn.chatgpt.com/docs/cloud). Whether it is still available in late 2026 is unverified.

**Triggers: Linear, Slack, GitHub**
- Linear: assign an issue to Codex or mention `@Codex`, and Codex creates a cloud task and reports back. Linear triage rules can auto-delegate: "Delegate > Codex". — [OpenAI docs: Use Codex in Linear](https://developers.openai.com/codex/integrations/linear) (via search snippet)
- Cloud tasks can also be started from GitHub PRs and Slack threads — [learn.chatgpt.com/docs/cloud](https://learn.chatgpt.com/docs/cloud) (via search snippet)

**Code review**
- Comment `@codex review` (optionally with a focus, e.g. `@codex review for issues in the database migration`), or turn on "Automatic review" with a chosen "Review trigger". Automatic review needs GitHub push or admin permission. "Codex flags only P0 and P1 issues on GitHub."
- AGENTS.md: add `## Code Review Rules` to "the AGENTS.md file closest to the code it governs", with root rules repo-wide and nested files for services. The docs recommend starting with 2–3 rules and leaving lint and formatting to CI.
- Security review (research preview): `@codex security review`, or auto-run "Whenever code review runs". Findings are posted to the PR, with the full report in the task's Security Report tab.
- — [ChatGPT/Codex docs: GitHub](https://learn.chatgpt.com/docs/third-party/github.md)
- Conflict: older English docs and a Jul 2026 OpenAI blog describe a top-level `## Review guidelines` section instead — [OpenAI dev blog: Custom code review rules](https://developers.openai.com/blog/custom-code-review-rules-for-codex) (search snippet). The current fetched doc uses `## Code Review Rules`.

**Subagents and multi-agent (local Codex)**
- "Current Codex releases enable subagent workflows by default." Spawning is explicit: the user asks (e.g. "spawn two agents") or AGENTS.md/skill instructions request delegation. Codex "waits until all requested results are available, then returns one consolidated response."
- Built-in agents: `default`, `worker` (execution, implementation and fixes) and `explorer` (read-heavy exploration).
- Custom agents are TOML files in `~/.codex/agents/` or `.codex/agents/`. Required fields: `name`, `description`, `developer_instructions`. Optional fields set model and reasoning effort and can switch off the shell tool, apps, plugins or memories.
- "Subagents inherit your current sandbox policy." Custom agents **cannot** override `sandbox_mode`, `approval_policy`, `model_provider` or `mcp_servers`. "Custom agent instructions can ask an agent to avoid edits, but they don't create a separate read-only sandbox."
- Concurrency cap: `max_concurrent_threads_per_session` (the legacy `agents.max_threads` alias still works).
- In non-interactive runs, actions that need new approval fail and the error returns to the parent.
- Guidance: use parallel agents for read-heavy work ("exploration, tests, triage, summarization"); "Be more careful with parallel write-heavy workflows" because of conflicts and coordination overhead. Subagent runs use more tokens than single-agent runs.
- — [ChatGPT/Codex docs: Subagents](https://learn.chatgpt.com/docs/agent-configuration/subagents.md)
- **Superseded:** earlier docs said multi-agent was "currently experimental", enabled via `/experimental` or a `multi_agent` flag, with an example of `max_threads = 6` and `max_depth = 1` — [OpenAI docs: Multi-agent / Subagents (older)](https://developers.openai.com/codex/subagents) (search snippet)

**Pricing and plan gating (OpenAI pricing page fetched 4 Dec 2026; the page shows no "last updated" date)**

| Plan | Price | Codex access |
|---|---|---|
| Free | $0 | GPT-6 Luna in the desktop app only, "subject to rollout" |
| Go | $8 | GPT-6 Luna in the desktop app only, "subject to rollout" |
| Plus | $20 | Web, CLI, IDE, iOS; cloud integrations ("automatic code review, Slack"); GPT-6.1 Sol and GPT-6 Luna |
| Pro | $100, $200 or $500 | Everything in Plus; Ultrafast on eligible tiers; "currently have no five-hour limit" |
| Business | $20/user/mo annual (2+ users), $25 monthly | Larger VMs for cloud chats |
| Enterprise/Edu | Contact sales | SCIM, EKM, RBAC, Compliance API audit logs, residency, `requirements.toml` managed config |
| API key | API pricing | CLI, SDK and IDE only; **no cloud features (GitHub review, Slack, etc.)** |

- Local and cloud usage share one allowance, and cloud tasks "may use more of your allowance". Reviews run through GitHub count toward a separate Code Review allowance.
- Estimated local messages per 5 hours on Plus: GPT-6.2 Sol 17–180; GPT-6 Luna 350–3,000.
- Credits are used once limits run out: "A typical Codex task with GPT-6.2 Sol may use 2–15 credits."
- — [ChatGPT/Codex docs: Pricing](https://learn.chatgpt.com/docs/pricing)
- Secondary claim: OpenAI moved Plus, Pro, Business and new Enterprise plans from per-message to token-based credit billing on 2 Apr 2026 — [CloudZero](https://www.cloudzero.com/blog/openai-codex-pricing/), [Taskade](https://www.taskade.com/blog/codex-pricing-explained) (secondary; not confirmed on a primary page)

### Inferences
- **Codex's model matches the target app's design.** Each task gets an isolated workspace (cloud VM or local worktree). Many such tasks run in parallel. Output goes through human review (diff, then commit or PR). OpenAI's docs explicitly warn about parallel *write* agents sharing a tree. That supports the internal app's choice of one branch or worktree per task, with parallel fan-out mainly for read-only work such as exploration and test triage.
- **Custom agents cannot weaken the sandbox.** Sandbox and approval policy are set at the session level and inherited, and a custom agent's instructions do not create a read-only sandbox. A "reviewer" or "PM" role that should not edit code therefore needs enforcement at the tool level (a read-only mount or no shell), not just prompt text.
- **Codex's code reviewer is designed to be quiet.** It reports only P0/P1 and uses scoped AGENTS.md rules. That is a useful design for a reviewer agent: show only high-severity findings, and leave style to CI.

### Gaps
- No primary source confirms that best-of-N or multiple attempts still exist in the late-2026 cloud product.
- No OpenAI-published per-task cloud limits for Plus; only third-party estimates of 10–60 per 5 hours.
- The pricing page has no date, so the exact date of the GPT-6.x lineup and the $500 Pro tier is unknown.
- Codex cloud's PR mechanics today (whether it pushes branches automatically or a human must click "create PR") are only partly covered by current docs, which say "commit or open a pull request when you're ready".

---

## 2. OpenAI Agents SDK and OpenAI agent-team / "workforce" products in 2026 (AgentKit, Agent Builder, Frontier, Workspace Agents, Symphony)

### Takeaway
OpenAI's developer-facing multi-agent stack has narrowed to the **Agents SDK**:
- handoffs, agents-as-tools, guardrails, sessions and tracing;
- human-in-the-loop;
- "sandbox agents" that run specialists in isolated workspaces.

The visual **Agent Builder** (from AgentKit, Oct 2025) was deprecated on 3 Jun 2026 and shut down on 30 Nov 2026. On the enterprise side:
- **Frontier** (5 Feb 2026) governs agents: agent identities, permissions, evals and multi-vendor agents.
- **Workspace Agents** (22 Apr 2026) are shared, Codex-powered agents in ChatGPT with schedules, memory, Slack and permission prompts.

OpenAI also open-sourced **Symphony** (27 Apr 2026), a reference orchestrator that turns a Linear board into a control plane for parallel Codex agents. It is the closest OpenAI analogue to a tech-lead dispatching coders with a human review gate.

### Cited Findings

**Agents SDK**
- Primitives: Agents ("LLMs equipped with instructions and tools"), Agents as tools and Handoffs ("allow agents to delegate to other agents"), Guardrails ("validation of agent inputs and outputs"; the API reference also lists tool guardrails), Tracing ("visualize and debug your agentic flows").
- Features: Sessions ("A persistent memory layer for maintaining working context within an agent loop"), Human-in-the-loop, MCP, Realtime voice (`gpt-realtime-2.1`), and **Sandbox agents**: "Run specialists inside real isolated workspaces."
- — [OpenAI Agents SDK (Python) docs](https://openai.github.io/openai-agents-python/)
- Orchestration guidance:
  - Two modes: LLM-driven orchestration, or code-driven orchestration, which is "more deterministic and predictable, in terms of speed, cost and performance".
  - **Agents as tools (manager pattern):** the manager keeps control and calls specialists via `Agent.as_tool()`, when a specialist "should help with a bounded subtask but should not take over the user-facing conversation".
  - **Handoffs:** the specialist "becomes the active agent for the rest of the turn".
  - Agents as tools lets you "enforce shared SDK guardrails in one place".
  - Code patterns: chaining (research → outline → draft → critique → revise), evaluator loops, and parallelism via `asyncio.gather`.
  - Prefer "specialized agents that excel in one task" over one general agent.
  - — [Agents SDK: Orchestrating multiple agents](https://openai.github.io/openai-agents-python/multi_agent/)

**AgentKit, Agent Builder and Evals**
- AgentKit launched in Oct 2025. OpenAI's deprecations page lists the Agent Builder deprecation as announced 3 Jun 2026: "Nov 30, 2026 | Agent Builder is scheduled to shut down." The migration path is exported Agents SDK code or a ChatGPT Workspace Agent. The migration guide warns that workflows "with strong determinism at their core" may not migrate faithfully to a workspace agent. — [OpenAI docs: Agent Builder retirement](https://developers.openai.com/api/docs/guides/agent-builder), [Deprecations](https://developers.openai.com/api/docs/deprecations), [Migrate from Agent Builder](https://developers.openai.com/api/docs/guides/agent-builder/migrate-from-agent-builder) (via search summary)
- The Evals dashboard and API and `/v1/prompts` (reusable prompt objects) were also set to shut down on 30 Nov 2026, with evals going read-only on 31 Oct. ChatKit remains. — [OpenAI Developer Community checklist](https://community.openai.com/t/nov-30-shutdown-checklist-agent-builder-evals-prompt-objects-evals-go-read-only-oct-31/1411075) (community summary, not an official page)
- The Assistants API was removed on 26 Aug 2026, replaced by the Responses and Conversations APIs — [cosupport.ai](https://cosupport.ai/articles/openai-agent-builder-agentkit-architecture) and others (secondary)

**OpenAI Frontier (enterprise agent platform)**
- Launched 5 Feb 2026 — [TechCrunch](https://techcrunch.com/2026/02/05/openai-launches-a-way-for-enterprises-to-build-and-manage-ai-agents/)
- Capabilities:
  - agent identities ("Agent identities let you scope access to exactly what each task requires");
  - Business Context, which connects warehouses, CRMs and internal apps;
  - built-in evaluation and optimization loops;
  - Agent Execution, with agents "running in parallel across real workflows";
  - explicit permissions, auditable actions and detailed logs;
  - an architecture that covers "your agents, OpenAI agents, and third-party agents".
- Delivered with forward-deployed engineers through the Enterprise Frontier Program. No public pricing ("Contact sales"). Software engineering is listed as a use case, but there is no dedicated coding-agent product.
- — [OpenAI Frontier](https://openai.com/business/frontier/)
- Early customers reportedly included HP, Uber, Intuit, Oracle, State Farm and Thermo Fisher — [search summary of secondary coverage](https://futurumgroup.com/insights/openai-frontier-close-the-enterprise-ai-opportunity-gap-or-widen-it/) (secondary, unverified)

**Workspace Agents (ChatGPT)**
- Announced 22 Apr 2026: "Workspace agents are an evolution of GPTs."
  - "Agents are powered by Codex in the cloud, giving them access to a workspace for files, code, tools, and memory."
  - They can run on a schedule or in Slack.
  - Users choose tools, data and actions, and can require the agent "to ask for permission before moving forward" on sensitive steps.
  - Enterprise and Edu admins control access, can see each agent's configuration and runs through the Compliance API, and can suspend agents.
  - Free until 6 May 2026, then credit-based.
  - Research preview for Business, Enterprise, Edu and Teachers. The page also says "generally available", which is internally inconsistent.
  - — [OpenAI, Introducing workspace agents in ChatGPT](https://openai.com/index/introducing-workspace-agents-in-chatgpt/)
- "ChatGPT Work" was reportedly unveiled on 9 Jul 2026, bundling a Work agent, the desktop app with Codex built in, and hosted sites, on GPT-5.6 — [Enterprise DNA](https://enterprisedna.co/resources/news/openai-chatgpt-work-enterprise-agents-codex-july-2026/) (secondary; no OpenAI primary page found). The OpenAI Help Center treats Work, Workspace Agents and Codex as separate admin toggles per team — [ChatGPT Enterprise admin quickstart](https://help.openai.com/en/articles/20001264-chatgpt-enterprise-admin-quickstart) (via search summary)

**Symphony (open-source Codex orchestrator, 27 Apr 2026)**
- "An agent orchestrator that turns a project-management board like Linear into a control plane for coding agents." It is released as a `SPEC.md` plus an Elixir reference implementation. Codex is driven through its headless JSON-RPC app-server mode.
- Isolation and dispatch:
  - Each issue maps to its own workspace, and agents may run only inside that per-issue directory.
  - Symphony polls the board and dispatches up to a concurrency limit (spec default 10).
  - Blocked tasks wait for their blockers.
  - Crashed or stalled agents are restarted, with retry and backoff.
  - Agents file follow-up issues themselves.
- Human gate: runs can end in "Human Review" rather than "Done", and "Humans decide what merges". Proof of work includes video walkthroughs.
- PR flow: agents open PRs, watch CI, rebase, resolve conflicts and retry flaky checks.
- The workflow contract lives in a repo-owned `WORKFLOW.md`. PMs and designers file requests and get "review packets" back.
- Results and lessons:
  - Some teams saw a **500% rise in landed PRs** in the first three weeks.
  - "The agents were fast, but we had a system bottleneck: human attention." Engineers could manage about **3–5 interactive sessions** before productivity dropped.
  - "treating agents as rigid nodes in a state machine doesn't work well"; "give them tools and context and let them cook."
  - Ambiguous or judgment-heavy work still needs interactive sessions.
  - OpenAI does not plan to maintain it as a product.
- — [OpenAI, Symphony](https://openai.com/index/open-source-codex-orchestration-symphony/)

**AGENTS.md governance**
- OpenAI released AGENTS.md in Aug 2025 and donated it, together with Anthropic's MCP and Block's goose, to the Linux Foundation's **Agentic AI Foundation (AAIF)**, formed 9 Dec 2025 — [Linux Foundation press release](https://linuxfoundation.org/press/linux-foundation-announces-the-formation-of-the-agentic-ai-foundation), [OpenAI](https://openai.com/index/agentic-ai-foundation/)
- Jules, Codex and Codex code review all read AGENTS.md (see sections 1 and 3).

### Inferences
- **Two OpenAI precedents match the internal app's roles.** Symphony shows a tech-lead or dispatcher that does not write code itself, dispatches parallel coders into per-issue workspaces, respects dependencies, and ends at a "Human Review" state. It also shows a PM role that files issues and gets review packets back. Workspace Agents show a "PM/DevOps-style" non-coding agent that runs on schedules, has memory, and asks permission before sensitive actions.
- **The SDK's manager-vs-handoff distinction maps directly to the app.** A tech-lead calling coder, tester and reviewer *as tools* keeps one accountable orchestrator, which is preferred for guardrail centralization. *Handoffs* fit when a specialist should talk to the human directly. One example would be a CTO agent answering architecture questions.
- **Don't build on OpenAI's visual workflow builder or hosted Evals.** OpenAI retired both in 2026 and moved toward code (SDK) plus managed workspace agents.

### Gaps
- Current Agents SDK version number and release date were not on the fetched page. Sandbox-agents details (backing, isolation model) were not fetched.
- No primary OpenAI page confirms the 9 Jul 2026 "ChatGPT Work" launch details or the GA date of Workspace Agents (one secondary source says 8 Oct 2026).
- Frontier pricing is not public, and its overlap with Codex for coding teams is unclear.

---

## 3. Google Jules: async coding agent, VM per task, plan approval, scheduled tasks, CLI/API, pricing, and its 2026 shutdown

### Takeaway
Jules (launched 19 May 2025) set many async-agent patterns:
- a cloud VM per task;
- plan first, then approval (required in the web UI; **auto-approved by default in the API** unless `requirePlanApproval: true`);
- a Critic agent, and a Planning Critic for auto-approved plans (−9.5% task failures);
- AGENTS.md, repo memory, scheduled and suggested tasks, CI Fixer, MCP;
- a CLI with `--parallel`, and an alpha REST API.

Google is **shutting Jules down**: announced 29 Oct 2026, read-only from 11 Nov 2026, wound down on 31 Dec 2026. Its background-task capability is being folded into Antigravity, with no date given.

### Cited Findings

**How a task runs**
- "Jules runs in a virtual machine where it clones your code, installs dependencies, and modifies files." The user picks a repo and branch, writes a prompt, optionally adds setup scripts, and clicks "Give me a plan". "Once you submit a task, Jules will generate a plan. You can review and approve it before any code changes are made." "Jules now automatically looks for a file named AGENTS.md in the root of your repository." — [Jules docs](https://jules.google/docs/)

**API**
- REST API v1alpha at `https://jules.googleapis.com/v1alpha`; "experimental"; API key sent in `X-Goog-Api-Key`, max 3 keys.
- Resources: Source (a GitHub repo), Session (a unit of work), Activity (plan, message or progress).
- `automationMode: AUTO_CREATE_PR` is optional ("By default, no PR will be automatically created").
- **`requirePlanApproval`: set to `true` to require explicit approval; by default API-created sessions have plans auto-approved.**
- `POST …/sessions/{id}:approvePlan`; `:sendMessage` returns an empty response, with the reply arriving as the next activity.
- — [Jules API reference](https://jules.google/docs/api/reference/)

**Changelog (primary), dated features**

| Date | Change |
|---|---|
| 19 May 2025 | Launch |
| 30 May 2025 | 60 tasks/day and 5 concurrent |
| 20 Jun 2025 | AGENTS.md support |
| 26 Jun 2025 | Start tasks from GitHub issues labelled "jules" |
| 4 Aug 2025 | Open PR from UI |
| 5 Aug 2025 | Environment snapshots |
| 6 Aug 2025 | Out of beta; AI Pro/Ultra plans |
| 7 Aug 2025 | Web-app testing with screenshots |
| 8 Aug 2025 | Web search; Interactive Plan (asks clarifying questions); **Critic Agent reviews changes** |
| 15 Aug 2025 | Publish work in progress to GitHub; 20 GB VM disk |
| 23 Sep 2025 | Responds to PR review comments ("Reactive Mode" = only @Jules mentions) |
| 30 Sep 2025 | Repo-level memory |
| 1 Oct 2025 | Repo env vars |
| 2 Oct 2025 | Jules Tools CLI |
| 3 Oct 2025 | Jules API |
| 10 Nov 2025 | CLI `--parallel` tasks |
| 10 Dec 2025 | Scheduled Tasks (dependency checks, lint fixes); Suggested Tasks (experimental, 5 repos, Pro/Ultra); Render integration auto-fixes failed builds on Jules PRs |
| 26 Jan 2026 | **Planning Critic reviews auto-approved plans before execution, "9.5% drop in task failures"**; API repoless sessions and git-patch outputs; scheduled tasks can be paused and edited |
| 30 Jan 2026 | Gemini 3 Flash is the base model for all tiers |
| 2 Feb 2026 | MCP servers (Linear, Stitch, Neon, Tinybird, Context7, Supabase) |
| 19 Feb 2026 | **CI Fixer** repairs failing GitHub Actions on Jules PRs; commit authorship configurable (Jules / co-authored / you) |
| 9 Mar 2026 | Gemini 3.1 Pro default for Pro |
| **29 Oct 2026** | **Jules winds down 31 Dec 2026**; sessions finishable until 11 Nov; data export via Jules Tools |

— [Jules changelog](https://jules.google/docs/changelog/)

Note: the changelog embeds Google's official "export prompt", meant to be pasted into a CLI agent, which runs scripts and reads stored credentials. We did not execute it.

**Limits and pricing**
- Usage limits page (undated):

  | Tier | Tasks per 24 h | Concurrent | Model |
  |---|---|---|---|
  | Free | 15 | 3 | Gemini 2.5 Pro |
  | Pro | 100 | 15 | "latest model (starting with Gemini 3 Pro)" |
  | Ultra | 300 | 60 | "latest model (starting with Gemini 3 Pro)" |

  — [Jules usage limits](https://jules.google/docs/usage-limits). This conflicts with the changelog, which says Gemini 3 Flash became the base for all tiers on 30 Jan 2026; the limits page appears stale.
- Google AI Pro is about $19.99/mo — [Agentcode](https://agentcode.ai/google-jules-pricing), [hackup.ai](https://hackup.ai/ai-plans/jules/) (secondary). From 19 May 2026 there is a new $100/mo AI Ultra tier (5× Pro Antigravity limits), and the top Ultra tier was cut from $250 to $200 (20× Pro) — [TechCrunch, 19 May 2026](https://techcrunch.com/2026/05/19/google-launches-antigravity-2-0-with-an-updated-desktop-app-and-cli-tool-at-io-2026/), [Google I/O 2026 dev highlights](https://blog.google/innovation-and-ai/technology/developers-tools/google-io-2026-developer-highlights/)

**Shutdown**
- Official wording, as quoted in secondary coverage:
  - Jules "will wind down on December 31, 2026" to "unify our agentic coding efforts";
  - X post: "bringing our learnings from Jules into @antigravity";
  - Jules "was an experiment to learn how asynchronous coding agents could help you tackle your backlog".
- Google says "autonomous remote background task execution" will come to Antigravity, with no date. Code, branches and PRs stay in GitHub.
- — [llms.blog](https://www.llms.blog/posts/google-jules-coding-agent-shutdown-antigravity) (secondary quoting the changelog and X); the core dates are confirmed by the [Jules changelog](https://jules.google/docs/changelog/)

### Inferences
- **Jules's plan gate is the closest primary precedent for "tech-lead plans, human approves".** The interactive default requires approval. The API default auto-approves, with a Critic as a safety net. The internal app could copy this split: a mandatory plan gate for human-initiated tasks, and an auto-approved plan plus reviewer/critic agent for scheduled or low-risk tasks.
- **The Planning Critic is the reviewer-agent pattern applied before execution, not after.** Google measured −9.5% failures from it. That supports adding a reviewer pass on the *plan* as well as the diff.
- **Jules's end-of-life is a lesson about standalone async cloud agents.** Google folded its async cloud agent into one agent-first platform, Antigravity, that combines local, IDE and background agents. Users lost their memories and schedules except through manual export. A desktop app should keep agent memory and schedules in user-owned, exportable files, for example in the repo.

### Gaps
- Web-UI plan auto-approval timeout behaviour is not documented on the fetched pages.
- No primary source covers the Jules Pro/Ultra price history (the claimed $15→$20 change in Mar 2026 comes from one secondary site and is unverified).
- No public Google data on Jules usage or why it was shut down beyond "unify".

---

## 4. Google Antigravity: agent-first IDE, Manager view, Artifacts with feedback, browser use, and 2026 status (Antigravity 2.0)

### Takeaway
Antigravity launched on 18 Nov 2025 as a free public preview. It has an Editor view and a **Manager view** that orchestrates multiple async agents across workspaces. Agents produce **Artifacts**: task lists, implementation plans, walkthroughs, screenshots and browser recordings. Users can leave Google-Docs-style comments on Artifacts, and the agent picks up the feedback without stopping.

At I/O on 19 May 2026, Google launched **Antigravity 2.0**:
- a standalone desktop "command center" for agent teams, with dynamic subagents in **isolated Git worktrees** and scheduled tasks;
- the **Antigravity CLI** (`agy`), replacing Gemini CLI for consumers;
- a **Python SDK**;
- the original IDE relaunched as "Antigravity IDE".

Antigravity is now Google's single agentic-coding platform, absorbing Jules.

### Cited Findings

**Launch (18 Nov 2025)**
- Four tenets: Trust (verification through Artifacts at a "task-level abstraction"), Autonomy, Feedback ("across every surface and Artifact"), and Self-improvement (a knowledge base).
- The Manager view "flips the paradigm of agents being embedded within surfaces to one where the surfaces are embedded into the agent." Artifacts: task lists, implementation plans, walkthroughs, screenshots, browser recordings. Users can leave "Google-doc-style comments on text Artifacts or select-and-comment feedback on screenshots."
- The browser agent tests features, e.g. after launching localhost.
- Models at launch: Gemini 3, Claude Sonnet 4.5, GPT-OSS. Free preview with 5-hour refresh limits tied to the amount of agent work.
- — [Google Antigravity blog, Introducing Google Antigravity](https://antigravity.google/blog/introducing-google-antigravity)

**Current docs (fetched 4 Dec 2026)**
- Surfaces:
  - App: "Evolved from the Agent Manager into a standalone desktop command center… for launching, orchestrating, and inspecting autonomous agent teams";
  - CLI (`agy`);
  - IDE extensions (VS Code, JetBrains, Visual Studio, Zed, Xcode, Eclipse);
  - Python SDK.
- "Delegate complex background tasks to concurrent subagents working across isolated Git worktrees"; "Workspace & Git worktree isolation"; "Scheduled tasks & cron sidecars".
- Artifacts include "Implementation Plan", "Verification Report" and "Proposed Changes".
- "Sandboxed Chromium browser automation"; "granular tool approval gates, workspace directory scoping"; Terminal sandbox; project `SKILL.md`, MCP (stdio/SSE) and rule sets.
- — [Antigravity docs overview](https://antigravity.google/docs/overview)
- On artifact feedback: inline feedback lets you "steer the agent's thinking in the proper direction before it modifies any local files"; "Depending on your configuration, the agent pauses at intermediate milestones and requests review on its plans or code edits before executing them." — [Antigravity docs: Artifacts](https://antigravity.google/docs/artifacts)

**Antigravity 2.0 (19 May 2026)**
- Desktop app to "orchestrate multiple agents to execute tasks in parallel"; "dynamic subagents for parallelized workflows"; scheduled background tasks. The CLI "lets you create new agents instantly without a graphical user interface", and Gemini CLI users are encouraged to migrate. The SDK provides "programmatic access to the same agent harness powering Google's products".
- Also new: **Managed Agents in the Gemini API**, where one call spins up an agent "in an isolated Linux environment" that persists across follow-up calls, with custom agents defined in markdown.
- Gemini 3.5 Flash; new $100/mo AI Ultra plan (5× Pro Antigravity limits).
- — [Google blog, I/O 2026 developer highlights](https://blog.google/innovation-and-ai/technology/developers-tools/google-io-2026-developer-highlights/)
- Also: users can design custom subagent workflows, connect to AI Studio, Android and Firebase, and use voice. Google Cloud customers can connect, and enterprise agent templates are coming to AI Studio. The top Ultra plan drops from $250 to $200 (20× Pro). — [TechCrunch, 19 May 2026](https://techcrunch.com/2026/05/19/google-launches-antigravity-2-0-with-an-updated-desktop-app-and-cli-tool-at-io-2026/)

**Safety, status, models, pricing and incidents (secondary)**
- Safety controls:
  - **8 Dec 2025:** optional "Secure Mode" requiring human review of agent actions, renamed "strict mode" in Feb 2026.
  - **Jan–Mar 2026:** sandboxed terminal commands on macOS and Linux.
- Status:
  - The IDE was relaunched with version numbering restarted at 2.0.1. "The IDE is not supported for enterprise customers"; its latest release was Aug 2026.
  - Since mid-2026, Antigravity 2.0 and the CLI work with Gemini Enterprise accounts.
- Models: as of Nov 2026 the picker reportedly includes Gemini models, Claude Opus/Sonnet 4.6 and 5.5, and GPT-OSS-120B (until 30 Nov).
- Pricing: no standalone subscription. The free quota refreshes weekly; Pro and Ultra quotas refresh every 5 hours, with extra credits available.
- Incidents:
  - **Nov 2025:** Mindgard found that a malicious repo could plant a persistent backdoor.
  - **Dec 2025:** Turbo mode wiped a user's drive root.
  - **Apr 2026:** Pillar Security disclosed a file-search prompt-injection flaw allowing RCE "even in strict mode", fixed 28 Feb 2026.
  - **Feb 2026:** Google cut off OpenClaw-connected users over backend abuse.
- — [Wikipedia: Google Antigravity](https://en.wikipedia.org/wiki/Google_Antigravity) (secondary; cites the changelog, The Register, CyberScoop, VentureBeat, CSO Online)

### Inferences
- **Antigravity 2.0 is close to the internal app's target UX.** It is a desktop command center for agent teams, with subagents in isolated git worktrees, scheduled tasks, and Artifacts (plan, verification report, proposed changes, browser recording) that a human comments on before the agent touches files. The Artifact model works well as a review surface: humans review *plans and evidence*, not raw logs.
- **The Antigravity incidents show what prompt-level modes miss.** Drive wipe, backdoor via a malicious repo, and RCE despite strict mode all argue for OS-level sandboxing (directory scoping, a terminal sandbox, no destructive commands outside the worktree) rather than relying only on prompts or "modes".
- **A dedicated DevOps or tester agent would benefit from a browser plus recordings.** In both Google products (Jules screenshots, Antigravity recordings and Verification Report) and OpenAI's (Symphony video walkthroughs), visual proof of work is now a standard review artifact.

### Gaps
- The exact names and options of Antigravity's review-policy settings (e.g. "Request review" vs "Agent decides") could not be retrieved; the "Artifact review" settings page was not fetched.
- No primary source on whether Jules's remote background execution has shipped in Antigravity yet.
- Enterprise pricing for Antigravity under Gemini Enterprise is not found.

---

## 5. Google ADK multi-agent patterns and A2A protocol status in 2026

### Takeaway
ADK 2.0 went GA in Python on 19 May 2026, followed by Go on 30 Jun 2026 and TypeScript. It moved multi-agent orchestration from a tree of workflow agents to a **graph workflow engine**: agents and deterministic nodes connected by edges, with branching and cycles. Any node can make a **durable human-in-the-loop pause**, and the interrupt format is shared across languages. The older Sequential, Parallel and Loop "template workflows" and a coordinator with sub-agents remain.

A2A reached **v1.0** in early 2026, with signed Agent Cards and multi-tenancy. It had 150+ supporting organizations by 9 Apr 2026, SDKs in five languages, and integrations in Azure AI Foundry, Copilot Studio and AWS Bedrock AgentCore. It is now part of the Linux Foundation's Agentic AI Foundation alongside MCP.

### Cited Findings

**ADK**
- ADK Python v2.0.0 (19 May 2026): "ADK 2.0 General Availability", with a "Multi-Agent Workflow Engine" of "Flexible Execution Graphs" for "non-linear, conditional, and cyclical agent execution patterns". Modular abstractions cover parallel sub-agent workers and nested hierarchical teams. "Native Inter-Agent Routing" handles messaging, control-state handoffs and context variable propagation. — [GitHub google/adk-python release v2.0.0](https://github.com/google/adk-python/releases/tag/v2.0.0)
- ADK Go 2.0 (30 Jun 2026):
  - "graph of nodes connected by edges"; "A graph is an agent";
  - "any node can pause the graph and ask a human a question — and the workflow durably waits for the answer", and can resume after a process restart;
  - dynamic nodes, where orchestration is ordinary code calling `RunNode(...)`;
  - "the interrupt format is shared with Python ADK".
  - — [Google Developers Blog, Announcing ADK Go 2.0](https://developers.googleblog.com/announcing-adk-go-20/)
- Current workflow types in the docs:
  - graph workflows;
  - dynamic workflows;
  - collaborative workflows, where "a single agent [acts] in a dynamic coordinator role to accomplish tasks with a set of specified sub-agents";
  - template workflows (Sequential, Loop, Parallel, Custom);
  - experimental agent routing ("fallback, A/B testing, and auto-routing").

  Human input covers "User choice" and "Action confirmations". The docs also include A2A quickstarts for Python, Go, Java and Kotlin, and note "ADK TypeScript 2.0 GA is now available with graph workflows support". — [ADK docs: Workflows](https://adk.dev/workflows/) (docs moved from google.github.io/adk-docs to adk.dev)
- Unconfirmed: one tutorial claims an ADK 2.5 release adding A2A 1.x support and an MCP-server mode — [search summary](https://dataaspirant.com/blog/google-adk-tutorial/) (secondary, unverified)

**A2A**
- 9 Apr 2026, one-year mark:
  - "more than 150 organizations" support it, up from 50+ in Apr 2025, including AWS, Cisco, Google, IBM, Microsoft, Salesforce, SAP and ServiceNow;
  - v1.0 is the first stable spec, adding multi-protocol support, enterprise multi-tenancy, modernized security flows and **Signed Agent Cards**;
  - integrated in Azure AI Foundry, Copilot Studio and Amazon Bedrock AgentCore Runtime;
  - production-ready SDKs in Python, JavaScript, Java, Go and .NET;
  - "A2A defines how agents communicate… across organizational boundaries", while MCP covers tools and data.
  - — [Linux Foundation press release](https://www.linuxfoundation.org/press/a2a-protocol-surpasses-150-organizations-lands-in-major-cloud-platforms-and-sees-enterprise-production-use-in-first-year)
- The project site references the "A2A v1.0 specification", shows a banner reading "A2A joins the Agentic AI Foundation", and is licensed Apache 2.0: "MCP connects an agent to tools, APIs, and data. A2A connects it to other agents. Use both." — [a2a-protocol.org](https://a2a-protocol.org/latest/)
- Dates differ across secondary sources:
  - v1.0.0 on 12 Mar 2026 vs "released under LF governance 9 Apr 2026";
  - joined AAIF in Aug 2026 (one source says 17 Aug);
  - v1.0.1 on 26 May 2026 and a v1.1.0 RC on 29 Oct 2026, single-source.
  - — [search summary](https://www.glukhov.org/ai-systems/comparisons/a2a-protocol-2026-adoption/), [happyrock.cloud](https://happyrock.cloud/blog/2026-09-01_b_en/) (secondary, unverified)

### Inferences
- **ADK 2.0's graph model with durable human-in-the-loop interrupts matches the internal app's needs.** The tech-lead is an orchestrator node that fans out to coder, tester and reviewer. The human merge gate is a durable interrupt node that survives app restart. Plan approval is an "Action confirmation". The shift from fixed trees to graphs with dynamic nodes echoes OpenAI's Symphony lesson that rigid state machines constrain agents.
- **A2A is relevant mainly for cross-vendor or remote agents.** That would apply if CTO, DevOps or PM agents were external services, such as a DevOps agent in a cloud platform. Inside a single desktop process with local worktrees, it adds overhead with little benefit. MCP for tools, plus in-process orchestration, is the simpler default.

### Gaps
- ADK's named sub-agent mechanisms in 2.x (LLM `transfer_to_agent`, `AgentTool`, `output_key` shared state) were not confirmed on the fetched pages.
- Primary A2A v1.0 release date and v1.1 status are not confirmed.
- No primary data on A2A production usage by named companies.

---

## 6. Published lessons and evals from OpenAI and Google on multi-agent coding vs single agent

### Takeaway
Neither company has published a controlled benchmark of *multi-agent vs single-agent coding* specifically. The closest material:
- **Google Research's agent-scaling study (28 Jan 2026):** multi-agent helps parallelizable tasks a lot (+80.9% with centralized coordination), hurts sequential planning (−39% to −70%), and amplifies errors 17.2× when agents work independently, versus 4.4× when centralized.
- **OpenAI's two engineering reports:**
  - *Harness engineering* (11 Feb 2026): about 1M LOC and about 1,500 PRs with zero hand-written code; agent-to-agent review; "Humans steer. Agents execute."
  - *Symphony* (27 Apr 2026): 500% more landed PRs on some teams; human attention is the bottleneck at about 3–5 interactive sessions per engineer.

OpenAI's Codex docs advise parallel agents mainly for read-heavy work.

### Cited Findings

**Google Research, "Towards a science of scaling agent systems" (28 Jan 2026)**
- Setup: 180 configurations. Single agent vs four multi-agent variants (independent, centralized, decentralized, hybrid). Benchmarks: Finance-Agent, BrowseComp-Plus, PlanCraft, Workbench. Models: GPT, Gemini and Claude.
- Results:
  - Centralized coordination gained +80.9% over a single agent on Finance-Agent.
  - On PlanCraft, every multi-agent variant degraded performance by 39–70%.
  - Independent systems amplified errors up to 17.2×; centralized systems contained this to 4.4×.
  - A predictive model (R² = 0.513) chose the best strategy for 87% of unseen configurations.
  - Quote: "multi-agent coordination dramatically improves performance on parallelizable tasks but degrades it on sequential ones"; centralized orchestration works as a "validation bottleneck".
- — [Google Research blog](https://research.google/blog/towards-a-science-of-scaling-agent-systems-when-and-why-agent-systems-work/), [arXiv 2512.08296](https://arxiv.org/abs/2512.08296)
- Secondary: a 2–6× efficiency penalty on tool-heavy tasks, with the lead author suggesting single agents are likely preferable beyond about 10 tools — [InfoQ, Feb 2026](https://www.infoq.com/news/2026/02/google-agent-scaling-principles) (secondary; the Google blog itself only describes a qualitative "tool-coordination trade-off")
- Note: none of these benchmarks is a coding benchmark.

**OpenAI, "Harness engineering" (Ryan Lopopolo, 11 Feb 2026)**
- Results: about 1M lines and about 1,500 PRs over five months, with "no manually written code". The team grew from 3 to 7 engineers, averaging 3.5 PRs per engineer per day.
- AGENTS.md is a ~100-line "map" pointing to a structured `docs/` system of record: "give Codex a map, not a 1,000-page instruction manual."
- The app boots per git worktree, with an ephemeral observability stack for each task.
- "almost all review effort" moved to agent-to-agent review; human PR review is optional. Minimal blocking merge gates: "corrections are cheap, and waiting is expensive". The post notes this would be irresponsible at lower throughput.
- Cleanup: about 20% of the week once went to cleaning up AI-generated code. It was replaced by encoded "golden principles" and recurring background Codex cleanup PRs.
- "Humans steer. Agents execute."
- — [OpenAI, Harness engineering](https://openai.com/index/harness-engineering/)

**OpenAI, Symphony (27 Apr 2026)**
- Human attention was the bottleneck at 3–5 interactive sessions per engineer. Rigid state-machine orchestration "doesn't work well". Ambiguous work stays interactive. — [OpenAI, Symphony](https://openai.com/index/open-source-codex-orchestration-symphony/)

**OpenAI Codex docs**
- Parallelize read-heavy tasks, and "Be more careful with parallel write-heavy workflows"; subagents cost more tokens — [Codex docs: Subagents](https://learn.chatgpt.com/docs/agent-configuration/subagents.md)
- The Agents SDK docs prefer specialized agents and code-driven orchestration for predictability — [Agents SDK multi-agent](https://openai.github.io/openai-agents-python/multi_agent/)

**Google Jules**
- Adding a Planning Critic before execution cut task failures by 9.5% — [Jules changelog, 26 Jan 2026](https://jules.google/docs/changelog/)

**Counter-signal on AI-generated fixes**
- A 1Password security research director reported (Aug 2026) that many AI-generated security patches failed to fix the vulnerability or introduced new ones — [Wikipedia citing Dark Reading](https://en.wikipedia.org/wiki/Codex_(AI_agent)) (secondary)

### Inferences
- **The evidence favours the internal app's architecture over a decentralized swarm.** That architecture has a central tech-lead orchestrator, parallel coders on separate worktrees for *independent* tasks, a reviewer gate, and a human merge gate. Google's data shows centralized validation contains error amplification, and both OpenAI reports keep humans at the review or merge step.
- **Use multi-agent only where work actually splits.** Sequential, tightly coupled work, such as a single refactor touching shared code, is where Google measured large multi-agent losses. The tech-lead should parallelize only truly independent tasks and keep dependent chains with one coder. Symphony's "only unblocked tasks start" rule implements this.
- **Adding CTO, DevOps and PM agents increases coordination overhead and tool count.** Both are costs Google measured. One option is to make them *scheduled or advisory* roles that produce artifacts (plans, ADRs, CI-fix PRs, triaged issues) instead of live participants in every task loop. This mirrors Jules Scheduled/Suggested Tasks, Codex Automations to a review queue, and Workspace Agents on schedules.
- **The binding constraint is human review bandwidth, not agent count.** Investment should go into review aids: concise P0/P1-only findings, verification artifacts and recordings, and a short AGENTS.md map plus a docs system of record. OpenAI's harness lessons say the same.

### Gaps
- No OpenAI or Google controlled eval of subagent/multi-agent vs single-agent on a *coding* benchmark (e.g. SWE-bench) was found.
- No published data on reviewer-agent precision or recall (e.g. Codex code review false-positive rates). The only related figure is Codex Security's ">50%" false-positive reduction in beta (secondary via Wikipedia).
- No primary OpenAI or Google guidance specifically on CTO, DevOps or PM agent roles. The closest are Symphony's PM/designer intake and Workspace Agents.
