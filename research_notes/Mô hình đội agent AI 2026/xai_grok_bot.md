# xAI / SpaceXAI Grok Bot and Team Bots (2026): mechanics, packaging, pricing, verified vs. claimed

*Research date: 2026-12-04. How to read the sourcing:*
- *Official xAI news pages (x.ai/news/* now redirect to grok.com/news/*) and grok.com/product/bot returned HTTP 403 to the fetcher. Per instructions, I did not try to get around this.*
- *The official **Grok Bot docs** at docs.grok.com did load (cursor.com/docs/grok-bot redirects there). They reflect the current, post-1.0 product as of Dec 2026, and I treat them as the main primary source.*
- *Official announcement content is quoted second-hand through reputable press (VentureBeat) or through sourced trackers (Keywords Everywhere, CellCog). These are marked "via". CellCog sells a competing product and says so.*
- *Docs pages were read through a summarizing fetch tool. Phrases in quotation marks are the verbatim text that tool returned.*
- *Naming: VentureBeat calls the company "SpaceXAI, the division of SpaceX formerly known as xAI". The Grok Bot FAQ, as returned, calls first-party models "SpaceXSI". Below, "xAI" and "SpaceXAI" mean the same company.*

## 1. Timeline: beta, plan expansions, Enterprise, Team Bots, 1.0

### Takeaway
- **Aug 11, 2026:** Grok Bot launched in early beta for top paid tiers.
- **Aug 21–29:** it spread to cheaper plans and gained an X connector.
- **Sep 3:** the Enterprise launch ended the waitlist.
- **Sep 28:** Team Bots entered public beta.
- **Nov 11:** Grok Bot 1.0 left beta. It added shared bots in Slack, Microsoft Teams and video calls, proactive work offers, and better browser use.

Two official pages show date stamps that differ from their real launch dates (see below).

### Cited Findings
- **Aug 11, 2026 – beta launch.** Cursor's forum post by @kevinn calls Grok Bot an early beta of "AI teammates you can give real work to".
  - Bots sign into your tools and work on "a persistent cloud computer with a browser, filesystem, and terminal". They share one computer, each with its own screen, and they message each other.
  - Access: beta on desktop and iOS for SuperGrok Heavy, Cursor Ultra and Cursor Teams Premium subscribers, with an Enterprise waitlist.
  - — [Cursor Forum, "Introducing Grok Bot", 2026-08-11](https://forum.cursor.com/t/introducing-grok-bot/168053)
- VentureBeat (Carl Franzen, 2026-08-11) reported the same launch and the same three-tier access. It listed platforms as macOS, Windows, Linux and iOS, with Android "coming soon". — [VentureBeat](https://venturebeat.com/ai/spacexais-grok-bot-turns-agents-into-persistent-digital-coworkers-that-can-operate-your-apps-for-120-per-month/)
- **Aug 21, 2026 – plan expansion.** Grok Bot was added to SuperGrok Plus and three Cursor plans, and the headline references a "$100 tier".
  - On Aug 26 the same post was edited and re-dated. It then added base SuperGrok ($30/month) and Cursor Pro. An Internet Archive snapshot shows the edit.
  - — [Keywords Everywhere tracker citing x.ai/news/grok-bot-more-plans](https://keywordseverywhere.com/news/grok-updates/grok-bot/)
- **Aug 29, 2026 – X connector.** Grok Bot connects to X. Paid users get free X API credits, connecting creates an X developer account, and bots can search posts, timelines and mentions. — [Keywords Everywhere citing x.ai/news/grok-bot-and-x](https://keywordseverywhere.com/news/grok-updates/grok-bot/)
- **Sep 3, 2026 – "Grok Bot for Enterprise".** The launch waitlist ended. Enterprise customers got two weeks free, plus access, network and audit controls.
  - A companion post, "Designing Grok Bot for a world of persistent agents", is dated the same day. I could not read it (403).
  - — [Keywords Everywhere citing x.ai/news/grok-bot-for-enterprise](https://keywordseverywhere.com/news/grok-updates/grok-bot/); the free two-week trial is also reported by [Blockchain.News](https://blockchain.news/news/xai-grok-bot-enterprise-launch) (search snippet only)
- **Sep 28, 2026 – Team Bots public beta.** The launch post is titled "Team Bots: AI coworkers that learn from your team" and says: "Team Bots is available today in public beta on Teams and Enterprise plans." — [CellCog quoting x.ai/news/team-bots](https://cellcog.ai/blog/grok-team-bots/)
- **Oct 7, 2026 – Musk on models.** Elon Musk posted that Grok Bot will use "the best back end model for any given task", naming Claude Opus 5.5, Midjourney and Suno. xAI's pricing page does not mention these. — [Keywords Everywhere citing Musk's X post and The Next Web](https://keywordseverywhere.com/news/grok-updates/grok-bot/)
- **Oct 12, 2026 – pricing change.** New sign-ups get Grok Bot through the Premium tier of "The X Subscription" at $30/month, per the FAQ. — [Keywords Everywhere](https://keywordseverywhere.com/news/grok-updates/grok-bot/)
- **Oct 27, 2026 – sales post.** An official post on internal sales bots (x.ai/news/grok-bot-sales) says xAI expects its bots "to take on more responsibilities and coordinate more of their work with one another". — [CellCog quoting the post](https://cellcog.ai/blog/grok-team-bots/)
- **Nov 11, 2026 – Grok Bot 1.0.** The x.ai/news/grok-bot-1-0 page is stamped Nov 2. Both Keywords Everywhere and CellCog note the mismatch. Official claims, via CellCog:
  - "You can share Bots and bring them into Slack, Microsoft Teams, and video calls."
  - Bots can spot work and offer to do it.
  - Bots are "faster and more reliable at using the browser and completing complex work", with no figures given.
  - Also new: Interactive Pages, improved Gmail, Google Calendar and GitHub connections, and Team Bot settings and analytics.
  - — [CellCog, "Grok Bot 1.0: What Changed Since the Beta"](https://cellcog.ai/blog/grok-bot-1-0/); [Keywords Everywhere](https://keywordseverywhere.com/news/grok-updates/grok-bot/)
- **Nov 12–13, 2026 – follow-up posts (official X account, not news pages).** Nov 12: Grok Bot on Mac can use seven apps, including Messages and Mail. Nov 13: Meetings extended to Super and "equivalent legacy plans". — [CellCog](https://cellcog.ai/blog/grok-bot-1-0/)
- **Platforms (current docs):**
  - macOS (Apple silicon and Intel)
  - Windows (x64/Arm64)
  - Linux (x64/Arm64; .deb, .rpm, AppImage)
  - iPhone/iPad (iOS/iPadOS 18+)
  - Android 9+
  - — [Grok Bot FAQ](https://docs.grok.com/grok-bot/faq)

### Inferences
- The release order ran from single-user bots, to cheaper plans, to enterprise controls, to humans sharing bots, to bots inside chat and meeting tools. Each step widened distribution and governance. None of the official release notes describes a new orchestration feature for multiple bots.
- Official pages were edited and re-dated after publication (the Aug 21 post re-dated Aug 26; the 1.0 page stamped Nov 2 for a Nov 11 launch). The report should cite events by launch date and note the page stamps.

### Gaps
- I could not read the official text of x.ai/news/introducing-grok-bot, team-bots, grok-bot-1-0, grok-bot-for-enterprise or designing-grok-bot (grok.com returns 403). Their contents come from VentureBeat, Keywords Everywhere and CellCog.
- What the Sep 3 "Designing Grok Bot for a world of persistent agents" post says is unknown.
- No exact exit date from public beta for Team Bots is published. It is unclear whether 1.0 formally ended the Team Bots beta.

## 2. Mechanics: configuration, runtime, always-on work, triggers, reporting, approval gates

### Takeaway
- **What a Bot is:** a durable, named agent with its own chat, per-bot memory and rules. It uses shared private skills, plugins/MCP and a credential vault.
- **Where it runs:** all of a user's Bots share one persistent cloud computer (browser, terminal, filesystem, `/workspace`). Each Bot has its own screen on it.
- **Background work:** routines run on schedules or on events (Slack, GitHub, webhooks) while your laptop is closed.
- **Approvals:** a model-based "Auto Review" gate decides which actions need a human approval card. Ask-first rules always stop a matching action, and drafts wait for an explicit Send.

### Cited Findings
- **Bot definition:** "A Bot is a durable AI teammate with a name, a job, its own conversation, and working context that develops over time." Each Bot has its own name, picture and label. — [Docs: Bots](https://docs.grok.com/grok-bot/bots)
- **Configuration is conversational.** You set the job, sources and approval boundaries in your first message and "ask it to remember them". "The Bot keeps lasting rules in its memory." — [Docs: Bots](https://docs.grok.com/grok-bot/bots)
- **The "Context / Plugins / Credentials / Memories" framing comes from the Team Bots launch post.** It names four parts:
  - context (files, instructions, skills)
  - plugins (Salesforce, Notion, GitHub and more)
  - credentials for APIs without a plugin
  - memories
  - — [CellCog summarizing x.ai/news/team-bots](https://cellcog.ai/blog/grok-team-bots/)
  - The current docs do not present "Context" as a named settings section. — [Docs: How Grok Bot works](https://docs.grok.com/grok-bot/how-grok-bot-works); [Docs: Bots](https://docs.grok.com/grok-bot/bots)
- **Memory model:**
  - Each Bot keeps its own preferences, rules and dated work log.
  - Personal facts such as your name and time zone are shared across all your Bots.
  - The docs warn that memories go stale and that changing numbers, such as prices, should be looked up again.
  - — [Docs: How Grok Bot works](https://docs.grok.com/grok-bot/how-grok-bot-works)
- **Credentials:**
  - Logins and cards go in Vault, 1Password or a Secure Form, not in memory.
  - "Bots sign in without seeing your passwords."
  - Saved cards let a Bot see the card number and security code at checkout.
  - — [Docs: Approvals, security, and privacy](https://docs.grok.com/grok-bot/approvals-security-and-privacy); [Docs: Bots](https://docs.grok.com/grok-bot/bots)
- **Skills:**
  - You can ask a Bot to save a process as a skill, or teach a browser workflow by demonstration. The taught skill is "a draft" to refine.
  - Private skills are "one library shared by all your Bots".
  - On a team, skills can be published and kept in sync. Admins can turn off publishing.
  - — [Docs: Skills and routines](https://docs.grok.com/grok-bot/skills-routines-and-automations)
- **Plugins and MCP:**
  - Connected apps include Slack, Notion, Google Drive, Gmail, Google Calendar, Granola and Teams, browsable at cursor.com/marketplace. — [Docs: Overview](https://docs.grok.com/grok-bot/overview)
  - "Custom tooling" works with "any MCP or API". — [Docs: Overview](https://docs.grok.com/grok-bot/overview)
  - "A Bot can also add an MCP server that isn't in the catalog, by URL or by a command that runs on its computer." Adding a server on a private network needs approval. — [Docs: Computer and apps](https://docs.grok.com/grok-bot/computer-and-apps)
- **The cloud computer:**
  - "Your Bots work from a persistent cloud computer with a browser, command line, and filesystem."
  - "Work continues while your laptop is closed, and files, sign-ins, and browser sessions persist between tasks."
  - Shared workspace at `/workspace`.
  - "The computer is assigned to your user account, not an individual Bot."
  - "Each Bot gets its own screen on the shared computer", and "one Bot can run only one computer-use task on its screen at a time."
  - — [Docs: Computer and apps](https://docs.grok.com/grok-bot/computer-and-apps)
  - The FAQ gives no CPU, RAM, storage or OS specs. — [FAQ](https://docs.grok.com/grok-bot/faq)
- **Conflict: one computer per Bot, or one per user?**
  - VentureBeat's launch coverage says "each Bot runs in its own computer environment". The Keywords Everywhere tracker quotes the launch tagline "AI teammates that run on their own cloud computer". — [VentureBeat](https://venturebeat.com/ai/spacexais-grok-bot-turns-agents-into-persistent-digital-coworkers-that-can-operate-your-apps-for-120-per-month/); [Keywords Everywhere](https://keywordseverywhere.com/news/grok-updates/grok-bot/)
  - The docs say all of a user's Bots share one computer. — [Docs: How Grok Bot works](https://docs.grok.com/grok-bot/how-grok-bot-works)
  - The docs are the authoritative description.
- **Computer use on apps without an API:**
  - "Use the browser for services without an app or for visual workflows an app does not expose." — [Docs: Computer and apps](https://docs.grok.com/grok-bot/computer-and-apps)
  - VentureBeat: bots operate interfaces with "no clean API or MCP". — [VentureBeat](https://venturebeat.com/ai/spacexais-grok-bot-turns-agents-into-persistent-digital-coworkers-that-can-operate-your-apps-for-120-per-month/)
  - **Take over:** SSO, passkeys, CAPTCHAs and bank verification need a manual handoff. "The Bot hands you the computer when a form can't do the step." — [Docs: Computer and apps](https://docs.grok.com/grok-bot/computer-and-apps); [Docs: Approvals](https://docs.grok.com/grok-bot/approvals-security-and-privacy)
- **Local computer:** "A Bot only runs commands on your local computer when that capability is enabled and you approve it." The default is per-command approval ("Ask every time"). The docs recommend "Never allow" unless a Bot has a specific reason to touch local files. — [Docs: Computer and apps](https://docs.grok.com/grok-bot/computer-and-apps); [Docs: Approvals](https://docs.grok.com/grok-bot/approvals-security-and-privacy)
- **Routines, schedules and triggers:**
  - "A routine tells one Bot when to run a workflow, on a schedule or when an event occurs."
  - Event triggers include Slack messages and GitHub events, and a Webhook label appears when a webhook starts a run. The docs advise narrow triggers: "Name one channel, repository, project, or sender…"
  - "Routines run in the cloud while your laptop is closed."
  - Every run, including tests, consumes usage.
  - — [Docs: Skills and routines](https://docs.grok.com/grok-bot/skills-routines-and-automations)
  - The how-it-works page also lists "an email to your Bot" as a trigger. — [Docs: How Grok Bot works](https://docs.grok.com/grok-bot/how-grok-bot-works)
- **Learning by demonstration (launch claim):** users show a workflow, the bot saves it as a routine, reruns it, and incorporates corrections. — [VentureBeat](https://venturebeat.com/ai/spacexais-grok-bot-turns-agents-into-persistent-digital-coworkers-that-can-operate-your-apps-for-120-per-month/)
- **Reporting back:**
  - Routines post results into a chat. Mobile run history marks each run Running, Succeeded or Failed, with a reason for failures. — [Docs: Skills and routines](https://docs.grok.com/grok-bot/skills-routines-and-automations)
  - You can ask your primary Bot what's new, and it "answers for every Bot working for you". A morning briefing combines mail, calendar, Slack and docs "in a single post". — [Docs: Overview](https://docs.grok.com/grok-bot/overview)
- **Proactivity:**
  - The primary Bot "checks in with you on its own". — [Docs: Bots](https://docs.grok.com/grok-bot/bots)
  - Since 1.0, Bots offer work first and ask before risky actions (docs, via [CellCog](https://cellcog.ai/blog/grok-bot-1-0/)).
  - The primary Bot may move a scheduled routine to an event trigger on its own. Grok Bot pauses routines after a long user absence if you don't answer. — [Docs: Skills and routines](https://docs.grok.com/grok-bot/skills-routines-and-automations)
- **Approval gates:**
  - "Auto Review" is a model-based check before each action. It is on by default. "Most actions run on their own." An action that needs you shows an approval card with the proposed operation and inputs. — [Docs: Approvals](https://docs.grok.com/grok-bot/approvals-security-and-privacy)
  - Options are "Allow once", "Always allow" and "Deny". An approval "does not reverse work already completed".
  - "Ask first" rules always produce a card. "Allow automatically" rules apply only when review finds no other reason to stop. If both match, "Ask first" wins. Each rule type is capped at 20 rules.
  - Cards from chat wait with no timer. Cards from routines or background work expire after 30 minutes.
  - Email from routines, incoming messages or unrequested work "waits as a draft until you press Send".
- **Instruction provenance (anti prompt injection):**
  - "Only your own messages count as instructions." — [Docs: How Grok Bot works](https://docs.grok.com/grok-bot/how-grok-bot-works)
  - "Text from somewhere else, such as an email or a web page, doesn't count as your request." — [Docs: Approvals](https://docs.grok.com/grok-bot/approvals-security-and-privacy)
  - "A Bot treats email from other people as information, not instructions." — [Docs: Computer and apps](https://docs.grok.com/grok-bot/computer-and-apps)
- **Recommended approval boundaries:**
  - The docs recommend requiring approval for sending, purchasing, deleting, publishing or changing production systems. Example rule: "Never post back to Slack without approval." — [Docs: Skills and routines](https://docs.grok.com/grok-bot/skills-routines-and-automations)
  - Prebuilt bots are framed as draft-only. Tradbot "never sends without you"; Overheard "never posts on your behalf". — [Docs: Overview](https://docs.grok.com/grok-bot/overview)
- **Model routing:**
  - "Grok Bot picks the model for each task." There is no model picker, and the app does not show which model handled a request. The model may be first-party or a third-party provider on the sub-processor list. — [FAQ](https://docs.grok.com/grok-bot/faq)
  - VentureBeat: the company does not say which models the router uses. — [VentureBeat](https://venturebeat.com/ai/spacexais-grok-bot-turns-agents-into-persistent-digital-coworkers-that-can-operate-your-apps-for-120-per-month/)

### Inferences
- The core design is a set of persistent, role-scoped agents with private memory and a shared execution environment and skill library. Safety comes from (a) a model-based action reviewer, (b) deterministic user rules where "Ask first" overrides "allow", (c) draft-then-send for outbound messages, and (d) counting only the owner's messages as instructions.
- Several of these patterns carry over directly to a coding-agent desktop app:
  - "deny beats allow" rule precedence
  - per-action approval cards with Allow once / Always / Deny
  - a timeout on approvals raised by unattended work
  - external text treated as data, not instructions
- Sharing one computer is a deliberate convenience trade-off: sign-ins persist across bots. It is the opposite of a per-task git worktree or sandbox model.

### Gaps
- No published hardware or OS specs for the cloud computer, and no numeric limits on routines per Bot or run frequency (the docs point to a "Routine triggers" page I did not reach).
- How Auto Review is implemented (which model, what it checks) is not documented beyond "model-based".

## 3. Team Bots: sharing model, Slack, Microsoft Teams and meetings, admin controls, prebuilt bots

### Takeaway
"Team" in Team Bots mainly means **humans sharing one configured bot**:
- What is shared: the bot's secrets, apps, files and skills.
- What stays private: each member's chat (private even from the owner), plus per-user context and memories.
- Team Bots run only in the cloud, get their own Slack handle, can be added to Microsoft Teams with admin approval, and can join meetings.
- Governance is fairly deep, but most of it is Enterprise-only.

### Cited Findings
- **What the launch post (Sep 28) says, via CellCog:**
  - "Today we're launching Team Bots, Grok Bots that work and learn alongside your team."
  - "Although the Bot is shared, each person's conversations with it remain private." Context and memories are separate per user, and skills are shared.
  - "Each Team Bot has its own handle", so it can be invited into a Slack channel.
  - — [CellCog quoting x.ai/news/team-bots](https://cellcog.ai/blog/grok-team-bots/)
- **What the current docs say about sharing:**
  - "a member shares a cloud-hosted Bot with everyone on the team, or only with certain people and groups, and those members can chat with it."
  - "Secrets, apps, and files the owner or a Manager adds to a Team Bot are available in every teammate's chat."
  - "Each member's chat is private, including from the owner and the Bot's Managers."
  - In a member's own chat, the Bot usually works on that member's computer, with that member's connected accounts and usage.
  - — [Docs: Grok Bot for teams](https://docs.grok.com/grok-bot/teams-and-enterprises)
- **Cloud-only and not a primary Bot:** Team Bots always run in the cloud; a Bot on your own computer cannot be shared. A Team Bot "can't be your primary Bot". — [CellCog citing docs](https://cellcog.ai/blog/grok-bot-1-0/); [Docs: Bots](https://docs.grok.com/grok-bot/bots)
- **Slack:**
  - In channels, threads, group DMs and group chats, a Team Bot "uses one computer of its own".
  - "Slack Workspace Access" lets workspace members who aren't on the team use Team Bots without a linked account. It is on by default. Slack guests and Slack Connect channels are excluded.
  - — [Docs: Grok Bot for teams](https://docs.grok.com/grok-bot/teams-and-enterprises)
- **Microsoft Teams (added in 1.0):**
  - A team admin enables it by signing in with a Teams or Global administrator account. A Teams admin must also approve each Bot in the Teams admin center.
  - Admins can see and unlink members' linked Teams accounts. — [Docs: Grok Bot for teams](https://docs.grok.com/grok-bot/teams-and-enterprises)
  - Only Team Bots work in Teams, and setup "can take up to an hour". — [CellCog](https://cellcog.ai/blog/grok-bot-1-0/)
- **Meetings (1.0):**
  - A "Meetings" switch controls whether Bots can join Google Meet, Zoom and Microsoft Teams calls, transcribe them and report back. "Meetings are available on Team, Enterprise, Ultra, and Super plans."
  - A Team Bot joins only if its own team allows meetings. — [Docs: Grok Bot for teams](https://docs.grok.com/grok-bot/teams-and-enterprises)
  - Per the docs, bots answer in the meeting chat and send a summary. The docs describe no speaking in calls. — [CellCog](https://cellcog.ai/blog/grok-bot-1-0/)
- **Admin controls on all teams:**
  - Bot sharing (Everyone or Admins only)
  - public template sharing
  - Cloud Agents allow/block
  - Execution on Local Computer (Always allow / Ask every time / Never allow)
  - Meetings switch
  - requiring Auto Review, team rules that "always apply", and caps on local execution
  - — [Docs: Grok Bot for teams](https://docs.grok.com/grok-bot/teams-and-enterprises); [Docs: Approvals](https://docs.grok.com/grok-bot/approvals-security-and-privacy)
- **Enterprise-only controls:**
  - organization-wide enable switch, and "Manage Group Access"
  - SCIM
  - Network Controls: Allow All / Defaults + Team Allowlist / Team Allowlist Only; "Apply to MCP servers" is off by default
  - Team Setup Scripts, Team Secrets, Local Egress Routing
  - Action Recording (off by default; exportable via OpenTelemetry)
  - Enforce Auto-review, Auto-review rules, Inference Hooks
  - data retention settings, group-level settings, Conversation Insights
  - Audit logs cover control-plane events.
  - "Members sign in to Grok Bot with their Cursor account, so your existing SCIM and SSO setup carries over."
  - — [Docs: Grok Bot for teams](https://docs.grok.com/grok-bot/teams-and-enterprises)
- **Grok Bot can't be turned off on Teams plans.** Teams get Grok Bot by default with no off switch. On Enterprise, turning it off "blocks every member without deleting their computers". — [Docs: Grok Bot for teams](https://docs.grok.com/grok-bot/teams-and-enterprises)
- **Prebuilt bots:**
  - Templates for sales, product management, marketing and data analytics are reported for Team Bots. CellCog does not clearly attribute this to the launch post. — [CellCog](https://cellcog.ai/blog/grok-team-bots/); also in search snippets from [AlphaSignal](https://alphasignal.ai/news/xai-s-grok-team-bots-give-entire-teams-one-shared-ai-agent)
  - The current teams docs describe only member-published Bot templates, not bundled prebuilt team bots. — [Docs: Grok Bot for teams](https://docs.grok.com/grok-bot/teams-and-enterprises)
  - The docs overview lists individual prebuilt bots: Overheard, Tradbot, Meeting Recap Deck and Pitch Deck Coach. — [Docs: Overview](https://docs.grok.com/grok-bot/overview)
- **Templates:** "Adding a shared template creates a copy on the recipient's account." Templates can be shared by public link or team-only link. — [Docs: Bots](https://docs.grok.com/grok-bot/bots)
- **Internal sales bots (Oct 27 official post):** the bots are specialized. For example, Quote Bot cannot approve a rep's own discount, and human approval is required for judgment calls and customer-facing messages. — [CellCog quoting x.ai/news/grok-bot-sales](https://cellcog.ai/blog/grok-team-bots/)

### Inferences
- The Team Bots data model has three layers:
  - shared configuration: secrets, apps, files, skills
  - private per member: chat and context/memory
  - per execution surface: the member's computer in a 1:1 chat, or the bot's own computer in Slack channels
- This maps onto a coding-agent app as a shared agent definition with per-user sessions, not as a team of cooperating agents.
- Microsoft Teams requires a second admin approval for each bot, and Enterprise adds network allowlists. Both are signs that xAI sees shared bots as a governance risk.

### Gaps
- The launch post says per-user context and memories are private, but the current docs do not state explicitly whether a Team Bot's memories are shared or per-member. They only say each chat is private and secrets, apps and files are shared.
- Whether the four prebuilt team templates are in the official announcement could not be confirmed, because the official page is behind a 403.
- CellCog says only a macOS app was offered for Team Bots at launch. The current FAQ lists all desktop and mobile platforms. This is unresolved.

## 4. Coordination between bots (delegation, orchestrator, shared task list)

### Takeaway
Bot-to-bot coordination **does exist and is officially documented**. It is conversational and loosely coupled, though:
- A **primary Bot** "coordinates work with your other Bots".
- Bots can send **asynchronous direct messages to other Bots** and hand off work.
- **Group chats** hold several Bots with visible handoffs and "a single owner at each stage".
- Bots can **delegate coding tasks to Cursor Cloud Agents**, which run on separate computers, and to "subagents".

I found **no documented shared task list, DAG or formal orchestrator API**. Coordination runs through messages, group chats and files on the shared computer. Team Bots, by contrast, is about humans sharing a bot, not bots coordinating.

### Cited Findings
- **Primary Bot as coordinator:** "Your primary Bot is your main point of contact. It checks in with you on its own and coordinates work with your other Bots." — [Docs: Bots](https://docs.grok.com/grok-bot/bots)
  - The how-it-works page says the primary Bot can pass work to a single-purpose Bot, such as an expenses Bot. — [Docs: How Grok Bot works](https://docs.grok.com/grok-bot/how-grok-bot-works)
- **Direct bot-to-bot messages:**
  - "A Bot can send an asynchronous message to another Bot." The receiving Bot handles the request and can reply later, and handoffs appear in the conversation.
  - "A Bot can also message you in its own chat, or message another Bot to hand off work."
  - — [Docs: Chat and collaboration](https://docs.grok.com/grok-bot/chat-and-collaboration)
- **Group chats with several bots:**
  - "Use a group when several Bots need one shared outcome and visible handoffs."
  - The participating Bots decide who responds, or you use @mentions.
  - "Ask for a single owner at each stage." "Parallel handoffs create duplicate work and noisy updates."
  - "Approval requests, secret and login requests, and email or Slack drafts do not appear in a group."
  - — [Docs: Chat and collaboration](https://docs.grok.com/grok-bot/chat-and-collaboration)
  - In group chats only the requester can approve, and cards there don't offer "Always allow". — [Docs: Approvals](https://docs.grok.com/grok-bot/approvals-security-and-privacy)
- **Shared state between bots:** "Bots have separate roles and conversations, but they share the computer". They "can pass context through direct messages, group chats, and shared files." Bots can "suggest or create a focused Bot when a job should have a long-lived owner." — [Docs: Bots](https://docs.grok.com/grok-bot/bots)
- **Pipelines:** the docs overview (as summarized by the fetch tool) says multiple Bots can work together "like a real team": one routine may pull data, another draft from it, and a third review before handing off to you. — [Docs: Overview](https://docs.grok.com/grok-bot/overview)
  - The Skills and routines page does not describe such pipelines as a feature. Each routine belongs to one Bot. — [Docs: Skills and routines](https://docs.grok.com/grok-bot/skills-routines-and-automations)
- **Delegating code to Cursor Cloud Agents:**
  - "Grok Bot can delegate coding tasks to separate computers under your existing Cloud Agent controls."
  - The admin control "Allows or blocks Bots delegating coding tasks to Cursor Cloud Agents". "Admins can disable spawning."
  - Action Recording covers "work it handed to subagents or cloud agents".
  - — [Docs: Grok Bot for teams](https://docs.grok.com/grok-bot/teams-and-enterprises)
- **Launch demo (VentureBeat):**
  - Several Bots shared a thread and passed work between them: Research, Communications, Chief of Staff and Travel Bots.
  - Group conversations support ownership transfer.
  - Internally, a Chief of Staff Bot sits above specialist Bots.
  - An engineering Bot can reproduce a bug, file a ticket, and hand the repair to a debugging Bot.
  - — [VentureBeat](https://venturebeat.com/ai/spacexais-grok-bot-turns-agents-into-persistent-digital-coworkers-that-can-operate-your-apps-for-120-per-month/)
- **Future direction (Oct 27 official post):** xAI expects bots "to take on more responsibilities and coordinate more of their work with one another". This is stated as an expectation, not a shipped feature. — [CellCog quoting x.ai/news/grok-bot-sales](https://cellcog.ai/blog/grok-team-bots/)
- **Engineering fleet (official guide, via a republication):** in xAI engineer Lingxi Li's guide, domain Bots orchestrate Cloud Agents and do not code. A domain Bot "does not write code directly; its core role is orchestration." Details in section 7. — [XiaoHu.AI republication of x.ai/bot/guides/grok-bot-for-engineering](https://xiaohu.ai/en/article/grok-bot-for-engineering/)

### Inferences
- Grok Bot uses a hierarchical, chat-mediated multi-agent model:
  - a long-lived "chief of staff" or primary Bot
  - specialist Bots with their own memory
  - asynchronous messages and group threads as the coordination bus
  - ephemeral coding workers (Cloud Agents) on separate machines for code
- This is close to the "tech lead, then coder/tester/reviewer" design the internal app is considering.
- The "single owner per stage" guidance and the warning that parallel handoffs cause duplicate work are useful design lessons. Grok Bot avoids that problem by convention, not with a shared task board or locking.
- For coding, the trust boundary sits at the Cloud Agent: separate computers under existing Cloud Agent controls. The Bots' own shared computer is explicitly not a security boundary. That supports isolating each coding task (for example, a git worktree or VM per task) while keeping coordinator agents lighter-weight.

### Gaps
- No source documents a shared task list or kanban object, task-dependency graph, locking, or conflict resolution between bots beyond the "single owner" advice.
- Undocumented details: whether a primary Bot can create or assign routines to other Bots programmatically, how bot-to-bot messages are gated by approvals, and the limits on message loops between bots.
- The Lingxi Li guide is known only through a third-party republication and secondary blogs. The official grok.com guide page returned 403.

## 5. Relation to Grok 4 Heavy and Grok 4.20 multi-agent (inside one model answer) vs. Grok Bot

### Takeaway
Grok 4 Heavy and Grok 4.20 multi-agent are **inference-time multi-agent models**: parallel sub-agents inside one API request, with a leader agent's single answer returned. Grok Bot is a **product layer of persistent, named agents** with memory, a cloud computer, routines and human approvals.

The two are unrelated in any documented way. Grok Bot does not disclose its models and routes across first- and third-party providers.

### Cited Findings
- **Grok 4.20 multi-agent (official API docs):**
  - Model name `grok-4.20-multi-agent`. "Multiple agents are launched to discuss and collaborate on your query." A leader agent is "responsible for synthesizing the discussion and presenting the final answer back to you."
  - Setups: "The two available setups are 4 agents and 16 agents." Selected via `agent_count` in the xAI SDK, or `reasoning.effort` (low/medium for 4, high/xhigh for 16).
  - "Only the tool calls and the final response from the leader agent are sent back to the user."
  - All leader and sub-agent tokens are billed.
  - Client-side and custom function tools are not supported; remote MCP is supported.
  - Status: "This feature is currently in beta."
  - — [docs.grok.com (formerly docs.x.ai) multi-agent page](https://docs.grok.com/developers/model-capabilities/text/multi-agent.md)
- **Release date conflicts for Grok 4.20 multi-agent (search snippets only):** Feb 2026 per Verdent, Mar 9, 2026 per Vercel, Mar 31, 2026 per OpenRouter. — [Verdent](https://www.verdent.ai/guides/grok-4-20-multi-agent-system); [Vercel AI Gateway](https://vercel.com/ai-gateway/models/grok-4.20-multi-agent/about); [OpenRouter](https://openrouter.ai/x-ai/grok-4.20-multi-agent?view=api)
- **Secondary claims (search snippets):** "Grok 4.20 Heavy" is the 16-agent variant for SuperGrok Heavy ($300/month). Grok 4 Heavy (July 2025) used parallel agents without the explicit debate and synthesis loop. — [Verdent](https://www.verdent.ai/guides/grok-4-20-multi-agent-system); [eWEEK, "Grok 4.20 Turns AI Into a Debate Team"](https://www.eweek.com/news/grok-4-20-multi-agent-ai-debate-architecture/)
- **Grok Bot's model:** "Grok Bot picks the model for each task." There is no model picker, and the team's model allowlist or blocklist does not apply to Grok Bot. — [FAQ](https://docs.grok.com/grok-bot/faq)
  - Musk said it would use "the best back end model for any given task", including Claude Opus 5.5. — [Keywords Everywhere](https://keywordseverywhere.com/news/grok-updates/grok-bot/)

### Inferences
- For the report, keep two meanings of "multi-agent" separate:
  - **Ensemble reasoning:** Grok 4.20 / Heavy, where sub-agents are hidden, short-lived and return one answer.
  - **Organizational agents:** Grok Bot, where agents are persistent, role-based, stateful and approval-gated.
- The internal app's tech-lead, coder, tester and reviewer design corresponds to the Grok Bot pattern. The Grok 4.20 pattern resembles a "best-of-N / debate" step inside one agent turn.

### Gaps
- No official statement says whether Grok Bot ever uses Grok 4.20 multi-agent or Heavy internally.
- I could not verify the official release date of Grok 4.20 multi-agent or the official mechanics of Grok 4 Heavy (I fetched no primary source).

## 6. Pricing and plan gating

### Takeaway
Grok Bot has **no standalone price**. It is bundled into subscriptions and metered against a shared weekly usage pool on the user's **Cursor account**. Plan gating changed several times in 2026:
- **Aug 11 launch:** SuperGrok Heavy ($300), Cursor Ultra ($200), Cursor Teams Premium ($120/seat). VentureBeat's "$120/month" headline refers to that Cursor Teams Premium seat.
- **Late Aug:** expanded to cheaper plans.
- **Since Oct 12:** included in The X Subscription Premium, Super and Ultra.

The user-supplied "Teams Premium $30 / Super $100 / Ultra $200" is **partly corroborated by secondary sources only**:
- $30 / $100 / $200 match third-party reports for the *individual* X Subscription tiers Premium, Super and Ultra.
- "Teams Premium $30" appears to conflate the $30 X Premium tier with Cursor Teams Premium, which was $120/seat at launch.
- I could not verify any of these against x.ai/pricing (403).

### Cited Findings
- **Launch pricing (VentureBeat, 2026-08-11):**
  - Cursor Premium Teams is $120 per seat per month. It adds centralized billing and settings, a team marketplace for skills and plugins, shared usage analytics, and SAML/OIDC SSO.
  - Cursor Ultra is $200/month and includes "a computer for Grok Bot", tool access, scheduled routines, desktop and mobile use, and extended token limits.
  - SuperGrok Heavy is $300/month.
  - — [VentureBeat](https://venturebeat.com/ai/spacexais-grok-bot-turns-agents-into-persistent-digital-coworkers-that-can-operate-your-apps-for-120-per-month/)
- **Expansions:**
  - Aug 21: SuperGrok Plus and three Cursor plans ("$100 tier" in the headline).
  - Aug 26: base SuperGrok at $30/month and Cursor Pro.
  - Oct 12: new sign-ups get it via X Subscription Premium at $30/month.
  - — [Keywords Everywhere](https://keywordseverywhere.com/news/grok-updates/grok-bot/)
- **Current official FAQ (Dec 2026):**
  - The X Subscription includes it on "Premium, Super, and Ultra"; Plus and Free do not.
  - Legacy Cursor plans include it on Pro, Pro+, Ultra and self-serve Teams.
  - Linkable: individual SuperGrok, SuperGrok Plus, SuperGrok Heavy or X Premium+. SuperGrok Lite and Grok Enterprise can't be linked.
  - The FAQ page lists no exact prices.
  - — [FAQ](https://docs.grok.com/grok-bot/faq)
- **Usage pool:**
  - On The X Subscription, Grok Bot "draws from the same weekly pool as Cursor and the Grok apps", and prepaid credit covers overage. Super and Ultra have larger pools than Premium. Free trials use a credit with a 7-day window.
  - Usage is metered on your Cursor account. "Grok Bot signs in with your Cursor account." Deleting Grok Bot means deleting your Cursor account.
  - — [FAQ](https://docs.grok.com/grok-bot/faq)
- **Teams:** "Included; every member has access, and usage follows the seat's allowance." "A separate Grok Bot spend cap is not available today." Individuals can also get it through "a seat on a self-serve Grok Business plan". — [Docs: Grok Bot for teams](https://docs.grok.com/grok-bot/teams-and-enterprises)
- **Third-party price points (not verified against the official page):**
  - Premium $30, Super $100, Ultra $200 per month; annual $300 / $1,000 / $2,000. — search snippets from [wetheflywheel](https://wetheflywheel.com/en/ai-assistants/grok-bot/pricing/) and [ColdIQ](https://coldiq.com/university/grok-bot/grok-bot-pricing)
  - CellCog's own Nov 6 pricing post: Premium $30, Super $100, Ultra $200, "Teams seats from $30". CellCog did not recheck xAI's pricing page. — [CellCog](https://cellcog.ai/blog/grok-bot-1-0/)
- **Enterprise:** two-week free trial at the Sep 3 launch. Enterprise pricing is not published. — [Keywords Everywhere](https://keywordseverywhere.com/news/grok-updates/grok-bot/)
- **Cursor ownership:** SpaceX acquired Cursor for $60 billion in June 2026. — [VentureBeat](https://venturebeat.com/ai/spacexais-grok-bot-turns-agents-into-persistent-digital-coworkers-that-can-operate-your-apps-for-120-per-month/)
  - Search snippets suggest Cursor is now branded "Grok Build". Unverified. — [grok.com/product/build title in search results](https://grok.com/product/build)

### Inferences
- Packaging Grok Bot into a shared weekly pool with Cursor coding usage means a continuously running bot fleet competes with interactive coding for the same quota. This is also the main cost risk VentureBeat flagged.
- Seat-based pricing with no per-bot spend cap is a notable governance gap for teams running always-on agents.

### Gaps
- Official current prices for Premium, Super, Ultra, Teams and Grok Business could not be confirmed (x.ai/pricing returns 403).
- There are no published numeric weekly usage allowances for any tier.

## 7. Software engineering use (GitHub, Cursor, Linear; claims about PR throughput)

### Takeaway
For engineering work, Grok Bot is positioned as an **orchestrator of Cursor Cloud Agents**, not a coder.

In xAI's own engineering guide (Lingxi Li, Sep 10, 2026):
- Five domain Bots plus one ops Bot manage **200+ concurrent Cloud Agents**, up from 15 managed by hand.
- They require "Proof" (screenshots, test logs) on PRs.
- They patrol CI every 30 minutes.
- They auto-merge only low-blast-radius changes and queue the rest for human review.
- Humans must sign off on auth, secrets, payments and multi-module refactors.

The specific claim that **"a 5-person team shipped 100+ PRs/day using Cursor orchestrating hundreds of cloud agents" was not found in any source**. The closest official figures are "Lauren shipped 2,000+ PRs in a single month" and one engineer's fleet of 200+ cloud agents. Treat the "5-person / 100+ PRs/day" phrasing as unverified, probably a conflation of the "five Bots" setup with the per-engineer PR count.

### Cited Findings
- **Engineering guide setup:**
  - Five domain Bots: Baltata (mobile/iOS), Shaoruru (desktop and CI/CD), Hogan (ops and unowned bug triage), Craig (Android), Quill (evaluation harness).
  - One non-coding ops lead Bot: Jenny.
  - — [XiaoHu.AI republication of the official guide](https://xiaohu.ai/en/article/grok-bot-for-engineering/)
- **Coding loop in the guide:**
  - The Bot "spins up an independent Cursor Cloud Agent, provides contextual prompts".
  - It requires Proof, such as "Before vs. After Screenshots" and "passing test logs", that "corresponds strictly to the task objective".
  - Every 30 minutes it checks Bugbot findings, CI results and merge conflicts.
  - On failure it should "immediately dispatch a fix instruction to the associated Cloud Agent".
  - Tasks run in public cloud or on a private Mac mini worker (for VPN or iOS Simulator).
  - — [XiaoHu.AI](https://xiaohu.ai/en/article/grok-bot-for-engineering/)
- **Human gates in the guide:**
  - Low-blast-radius, high-confidence changes may auto-merge. Otherwise "the code and Proof are queued for human review."
  - Mandatory escalation: auth, secrets, payments, multi-module refactors.
  - Humans also review high-risk PRs each morning, handle escalations after 10 failed attempts or missing permissions, run postmortems, update the Playbook and set P0s.
  - — [XiaoHu.AI](https://xiaohu.ai/en/article/grok-bot-for-engineering/)
- **Scale claims and the guide's own caveats:**
  - "15 cloud agents simultaneously" grew to "200+ concurrently running Cloud Agents". Lauren "shipped 2,000+ PRs in a single month."
  - The guide says these are not "universal guarantees", and that "The P0 workflow burns reasoning tokens at an extreme rate".
  - — [XiaoHu.AI](https://xiaohu.ai/en/article/grok-bot-for-engineering/)
  - Secondary reports put Lauren Tan at about 4,000 PRs/month. Search snippet only, unverified. — [BigGo Finance](https://finance.biggo.com/news/e075716ae1e521f9)
  - One X post describes "6 Bots, 200+ Agents". — [X post, search result](https://x.com/m4lkxx/status/2115775972536434946)
- **Cursor's own figure:** "Thirty-five percent of the PRs we merge internally at Cursor are now created by agents operating autonomously in cloud VMs." Search snippet only; not fetched. — [Cursor blog, "third era"](https://cursor.com/blog/third-era)
- **Delegation path in the product:** Grok Bot delegates coding tasks to Cursor Cloud Agents on separate computers. Admins can allow or block this. — [Docs: Grok Bot for teams](https://docs.grok.com/grok-bot/teams-and-enterprises)
  - A Cursor forum thread (search snippet) says that when Grok Bot needs to write code, it hands off to the Cursor cloud agent in your account. — [Cursor Forum, "Confused over Grok Bot"](https://forum.cursor.com/t/confused-over-grok-bot/171745)
- **GitHub and Linear:**
  - GitHub events are routine triggers. — [Docs: Skills and routines](https://docs.grok.com/grok-bot/skills-routines-and-automations)
  - GitHub is a built-in connector. — [Docs: Grok Bot for teams](https://docs.grok.com/grok-bot/teams-and-enterprises)
  - GitHub is listed among Team Bot plugins. — [CellCog quoting launch post](https://cellcog.ai/blog/grok-team-bots/)
  - 1.0 improved the GitHub connection. — [CellCog](https://cellcog.ai/blog/grok-bot-1-0/)
  - Linear appears as an example app ("Add the Linear app"). — [Docs: Computer and apps](https://docs.grok.com/grok-bot/computer-and-apps)
- **User feedback on dev orchestration (Cursor forum, @AndrewC, 2026-09-23):**
  - "Grok Bot usage on Ultra is too little."
  - Asks for deeper integration of SSH keys, secrets and environments: "That last point is desperately needed."
  - "There appears to be some integration but its not clear."
  - — [Cursor Forum](https://forum.cursor.com/t/grok-bot-dev-team-orchestration-feedback/172777)

### Inferences
- xAI's reference engineering setup closely matches the internal app's target architecture:
  - long-lived coordinator agents, one per domain, like a tech lead
  - ephemeral coding workers, each on its own isolated machine, like a per-task worktree
  - evidence-based review: Proof plus CI plus Bugbot, like a reviewer or tester agent
  - a risk-tiered human merge gate
- One difference: xAI lets low-risk PRs auto-merge. A strict human merge gate is the more conservative choice.
- All throughput figures come from xAI or Cursor insiders, with no independent measurement and no cost disclosure.

### Gaps
- No primary source found for "5-person team, 100+ PRs/day, Cursor orchestrating hundreds of cloud agents".
- The official grok.com engineering guide could not be fetched directly (403). Its details rely on one republication.
- There is no official description of a "GitHub plugin" or "Cursor plugin" for Grok Bot beyond connectors and Cloud Agent delegation.

## 8. Limitations, security model, data handling, criticisms

### Takeaway
xAI's own docs are unusually explicit about weak points:
- All of a user's Bots share one computer, and "Do not use separate Bots as a security boundary."
- Auto Review is model-based and should not replace least privilege.
- Legacy Privacy Mode is unsupported.
- There is no Grok Bot spend cap, and team model allowlists don't apply.

Press and analyst criticism focuses on:
- undisclosed model routing
- no agentic benchmarks
- the cost of continuous usage
- permission and escalation risks of proactive agents

### Cited Findings
- **Shared computer, no isolation between bots:**
  - "All your Bots share that computer." "Your Bots aren't separated from each other." — [Docs: How Grok Bot works](https://docs.grok.com/grok-bot/how-grok-bot-works)
  - "Files, browser sessions, and command line credentials on that computer are available across your Bot roster." "Do not use separate Bots as a security boundary." — [Docs: Approvals](https://docs.grok.com/grok-bot/approvals-security-and-privacy)
  - "The screens are separate work surfaces, not separate security boundaries." — [Docs: Computer and apps](https://docs.grok.com/grok-bot/computer-and-apps)
- **Limits of Auto Review:** it is "model-based and should complement, not replace, least privilege and explicit approval boundaries." Its checks "don't remove" the risk from harmful content. — [Docs: Approvals](https://docs.grok.com/grok-bot/approvals-security-and-privacy); [Docs: How Grok Bot works](https://docs.grok.com/grok-bot/how-grok-bot-works)
- **Data handling:**
  - Grok Bot "requires data storage and does not support Legacy Privacy Mode".
  - Training opt-out follows Cursor account settings. "Backend retention and account deletion follow the applicable Cursor terms."
  - Deleting a Bot doesn't remove shared-computer files or browser sessions.
  - Only providers on the sub-processor list may process your data.
  - — [Docs: Approvals](https://docs.grok.com/grok-bot/approvals-security-and-privacy); [FAQ](https://docs.grok.com/grok-bot/faq)
- **Sharing hygiene:**
  - Shared bots should not contain "secrets, customer data, or internal URLs". Team Bot apps and files are visible to all teammates. — [Docs: Approvals](https://docs.grok.com/grok-bot/approvals-security-and-privacy)
  - This warning may apply mainly to shared templates. The docs separately describe Team Secrets as an Enterprise feature. — [Docs: Grok Bot for teams](https://docs.grok.com/grok-bot/teams-and-enterprises)
- **Audit:** the general docs recommend you "Preserve source links and an action log for important decisions". Built-in Action Recording and audit logs are Enterprise-only, and Action Recording is off by default. — [Docs: Approvals](https://docs.grok.com/grok-bot/approvals-security-and-privacy); [Docs: Grok Bot for teams](https://docs.grok.com/grok-bot/teams-and-enterprises)
- **Operational limits:**
  - Some sites block cloud-computer traffic or require CAPTCHAs, so the Bot hands those steps to the user.
  - Unattended approvals expire after about 30 minutes.
  - The team model allowlist/blocklist does not apply to Grok Bot.
  - A SuperGrok link is permanent.
  - — [FAQ](https://docs.grok.com/grok-bot/faq)
  - Email is capped at 50 recipients and 10 attachments, and the computer can run low on disk. — [Docs: Computer and apps](https://docs.grok.com/grok-bot/computer-and-apps)
  - Hardware security keys are unsupported on Linux. — [Docs: Approvals](https://docs.grok.com/grok-bot/approvals-security-and-privacy)
  - Frequent schedules or busy Slack channels can exhaust weekly limits quickly. — [Docs: Skills and routines](https://docs.grok.com/grok-bot/skills-routines-and-automations)
- **Press criticism (VentureBeat):**
  - No agentic benchmarks were released.
  - Users cannot choose the model, and the router's models are undisclosed.
  - Matt Shumer said the router "wasn't great" in his testing, though he was later told it had improved.
  - Continuous agents raise questions about the cost of usage limits.
  - Proactive autonomy will put pressure on permission controls and escalation rules.
  - — [VentureBeat](https://venturebeat.com/ai/spacexais-grok-bot-turns-agents-into-persistent-digital-coworkers-that-can-operate-your-apps-for-120-per-month/)
- **Competitor critique (CellCog; it discloses that it competes):**
  - The 1.0 speed and reliability claims have no figures.
  - Praise in late November came from single users and investors, amplified by Musk.
  - The sales case study has no metrics.
  - The Team Bots announcement doesn't explain process, network, storage or tenant isolation.
  - — [CellCog 1.0](https://cellcog.ai/blog/grok-bot-1-0/); [CellCog Team Bots](https://cellcog.ai/blog/grok-team-bots/)
- **Enterprise review (search snippet only):** "You do not choose the model". Control gaps are flagged as the main shortfall for business use. — [eesel.ai review](https://www.eesel.ai/blog/grok-bot-review)

### Inferences
- Treat Grok Bot's shared-computer convenience as an anti-pattern for code agents that hold repo credentials. The xAI docs themselves push coding onto Cloud Agents on separate computers.
- For the internal app, each coder, tester or reviewer task should run in its own worktree or sandbox with scoped credentials. Coordinator agents should not share a credential-bearing filesystem with workers.
- Worth copying:
  - a model-based action reviewer combined with deterministic deny-first rules
  - approvals that expire when raised by unattended work
  - approvals that cannot be granted inside group or multi-agent threads (only the requester can approve, and no "Always allow" there)

### Gaps
- No independent security audit, red-team or incident report on Grok Bot was found.
- No independent benchmark of Grok Bot task success rates was found.
- Data residency and retention durations are not stated beyond "follow the applicable Cursor terms".
