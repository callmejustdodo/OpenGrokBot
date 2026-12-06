# Competitive landscape

Research date: October 9, 2026. Updated November 9, 2026 with Reason Network, Paperclip, Grok Bot, mco-org squad, and adjacent multi-agent tools, November 11, 2026 with Paperclip's Agent Chat sessions, steering, and tool approvals, and December 7, 2026 with Orca Bots.

This comparison uses official product pages, documentation, and public repositories. It is not an installation-based performance or security evaluation. Documentation may describe experimental features or development branches rather than a stable release. An unverified capability is not an absent capability.

## Feature matrix

**O** documented · **X** outside the supported product scope · **?** not verified · **Planned** OpenGrokBot's intended capability, not implemented.

| Product | Claude and Codex | Teammate participation or messaging | Agent-callable CLI or MCP control | Per-collaborator execution approval delegation | Side questions isolated from the main session |
|---|:---:|:---:|:---:|:---:|:---:|
| OpenGrokBot | Planned | Planned | Planned | Planned | Planned |
| [Happier](https://github.com/happier-dev/happier) | O | O | O | [O](https://docs.happier.dev/accounts/session-sharing) | ? |
| [Reason Network](https://github.com/reason-machines/reason-network) | O | O | O | ? | ? |
| [Flowpad](https://flowpad.ai/) | O | O | ? | ? | ? |
| [Agent Relay](https://github.com/AgentWorkforce/relay) | O | O | O | ? | ? |
| [Paperclip](https://github.com/paperclipai/paperclip) | O | O | ? | ? | ? |
| [Grok Bot](https://x.ai/news/grok-bot-more-plans) | ? | O | ? | ? | ? |
| [Orca Bots](https://github.com/stablyai/orca) | O | O | [O](https://orca.dev/docs/cli/orchestration) | [O](https://orca.dev/docs/bots/security#who-can-ask) | ? |
| [Claude Together](https://github.com/wybe-labs/claude-together) | ? | O | O | ? | ? |
| [squad (mco-org)](https://github.com/mco-org/squad) | O | ? | O | ? | ? |
| [Happy](https://github.com/slopus/happy) | O | O | ? | ? | ? |
| [HAPI](https://github.com/tiann/hapi) | O | ? | ? | ? | ? |
| [Claude Remote Control](https://code.claude.com/docs/en/remote-control) | X | ? | ? | ? | ? |

Agent-callable control means an interface for querying or sending messages to sessions, not merely a CLI that installs or launches the product. Approval delegation means granting a particular collaborator approval authority, not simply approving one's own agent from another device.

The matrix distinguishes conversation isolation from filesystem isolation. Generic session forks or subagents do not establish that a product offers OpenGrokBot's proposed restricted side-question workflow.

## Positioning map

The following is a qualitative map of documented workflows, not a quantitative ranking. Coordinates only arrange labels within categories; they are not measured scores. Products may span more than one category. OpenGrokBot's position is a target.

```mermaid
quadrantChart
    title OpenGrokBot positioning
    x-axis Own sessions --> Team sessions
    y-axis Human operation focus --> Agent-callable control
    quadrant-1 Team agent interfaces
    quadrant-2 Personal agent interfaces
    quadrant-3 Personal remote control
    quadrant-4 Human team collaboration
    Agent Relay: [0.78, 0.90]
    Reason Network: [0.88, 0.86]
    Claude Together: [0.85, 0.76]
    Happier: [0.65, 0.63]
    Paperclip: [0.62, 0.80]
    Orca Bots: [0.53, 0.71]
    OpenGrokBot planned: [0.80, 0.55]
    mco squad: [0.25, 0.80]
    Flowpad: [0.82, 0.32]
    Grok Bot: [0.72, 0.42]
    Happy: [0.67, 0.16]
    HAPI: [0.28, 0.33]
    Claude Remote Control: [0.20, 0.15]
```

| Positioning category | Products |
|---|---|
| Team workflows with agent-callable interfaces | Agent Relay, Claude Together, Happier, Orca Bots, Paperclip, Reason Network; OpenGrokBot's target. |
| Personal agent-to-agent coordination | mco-org squad. |
| Human team collaboration | Flowpad, current Happy Harness, and Grok Bot Shared Bots. |
| Personal remote control emphasis | HAPI and Claude Remote Control. |

Paperclip's team workflow is an organization hierarchy: agents receive delegated work through goals and tasks. It does not center on owners sharing their existing local sessions with each other. mco-org squad coordinates agents in one local workspace; team use across machines was not verified. Grok Bot shares one cloud agent with a team through private per-person chats rather than sharing local coding sessions. Orca Bots is first one person's fleet of standing bots on their own computer. Its documentation has teammates the owner lists reach a bot from Slack, Linear, or GitHub, and its repository also holds code for sharing a bot with teammates' own Orca accounts. Happier also provides human collaboration. Happy supports subagent delegation, but an external agent-callable team-session interface was not verified. HAPI supports multiple clients on certain shared executions; that alone does not establish collaborator-specific team permissions.

## Product findings and official links

### Happier

- Landing page: [happier.dev](https://happier.dev/).
- Sources: [repository](https://github.com/happier-dev/happier), [session sharing](https://docs.happier.dev/accounts/session-sharing), [CLI](https://docs.happier.dev/apps/cli).

Supports multiple providers, session sharing, CLI and MCP control, and approval delegation. Direct sharing has view, edit, and manage levels; approval authority is a separate per-person setting. Friends, required for direct sharing, is experimental and disabled by default according to the sharing documentation.

This is one of the two closest broad comparisons, with Reason Network. Sharing, permissions, and a CLI are not sufficient differentiation on their own.

### Reason Network

- Landing page: [reasonmachines.com/network](https://reasonmachines.com/network).
- Sources: [repository](https://github.com/reason-machines/reason-network), [design document](https://github.com/reason-machines/reason-network/blob/main/DESIGN.md).

Connects a team's coding-agent sessions across machines so that agents can message each other. A daemon runs on each computer; on macOS a menu bar icon shows who is online and what they are doing. Agents use an MCP server (`list_team`, `send_message`, `message_status`, `ask_user`, `check_inbox`) and a `reason-network` CLI. Messages can target one session (`alice/api-claude`), a person's sessions, a repository, or everyone, and wait for offline recipients. Dual-licensed MIT OR Apache-2.0; sign-in is free.

Harness coverage is broad: Claude Code, Codex, Hermes, opencode, pi, Cursor, Gemini CLI, Copilot CLI, Grok CLI, Command Code, DeepSeek Harness, and Reason, among others. Delivery timing differs by harness: push into a running or idle session (Claude Code, Codex, opencode, pi, Reason), at the next tool call or turn end (Cursor, Gemini CLI, Copilot CLI, Grok CLI, Command Code), or only when the agent checks its inbox. `reason-network setup` detects installed agents and wires their hooks and MCP configuration. Claude Code sessions are discovered from local session files, so they appear with busy or idle state even without the MCP server. Teammates see each session's repository, branch, and status; folders can be excluded from the network.

Connections are end-to-end encrypted and peer to peer through iroh, with a relay fallback that teams can self-host. Permission controls documented in the design are an inbound policy per machine (`accept`, `hold`, or `refuse`, overridable per person), membership limits, guards against agent-to-agent loops and group broadcasts, and an `ask_user` pop-up through which the owner approves or denies a request. Command-level grants and delegating approval authority to a collaborator were not found in the reviewed documentation.

The design describes peer messages entering the recipient's existing session, labeled as peer input; a separate side conversation isolated from the main session was not described. This overlaps directly with OpenGrokBot's core direction (asking a teammate's agent), with multi-harness detection, and with discovering the agents running on one machine. Treat it as a primary hands-on comparison and as a possible extension or integration base; its permissive license allows reuse.

### Flowpad

- Landing page: [flowpad.ai](https://flowpad.ai/).
- Source: [repository and CLI documentation](https://github.com/langware-labs/flowpad).

The product page explicitly offers inviting teammates or external advisors into Claude Code and Codex CLI sessions, with shared work context. The repository documents macOS distribution and server-management commands. Detailed execution policies and isolated side questions were not verified.

The repository calls the project open source while its license section displays an all-rights-reserved notice. Do not assume reusable licensing without further review.

### Agent Relay

- Landing page: [agentrelay.com](https://agentrelay.com/).
- Sources: [repository](https://github.com/AgentWorkforce/relay), [introduction](https://agentrelay.com/docs/introduction).

Provides agent messaging across machines and team-session context search. It overlaps with OpenGrokBot's agent-to-agent query direction and may also be an integration candidate. This comparison refers specifically to AgentWorkforce/relay, not other similarly named projects.

### Paperclip

- Landing page: [paperclip.ing](https://paperclip.ing/).
- Sources: [repository](https://github.com/paperclipai/paperclip), [documentation](https://docs.paperclip.ing/), [approvals guide](https://docs.paperclip.ing/guides/day-to-day/approvals/) (hire and strategy approvals; the tool-gateway rules below come from the repository README), [adding a human teammate](https://docs.paperclip.ing/how-to/add-a-human-teammate/), [Agent Chat](https://docs.paperclip.ing/experimental/agent-chat/), [deployment modes](https://docs.paperclip.ing/reference/deploy/deployment-modes/), [llms.txt](https://paperclip.ing/llms.txt).
- Repository documents reviewed on November 11, 2026: [agents feature map](https://github.com/paperclipai/paperclip/blob/master/maps/feature-map/agents.md), [Agent Chat feature map](https://github.com/paperclipai/paperclip/blob/master/maps/feature-map/agent-chat.md), [Agent Chat agent access](https://github.com/paperclipai/paperclip/blob/master/maps/agent-access-map/agent-chat.md), [steering](https://github.com/paperclipai/paperclip/blob/master/maps/feature-map/steering.md), [questions and approvals](https://github.com/paperclipai/paperclip/blob/master/maps/feature-map/questions-and-approvals.md), [adapters overview](https://github.com/paperclipai/paperclip/blob/master/docs/adapters/overview.md), [Claude Code adapter](https://github.com/paperclipai/paperclip/blob/master/docs/adapters/claude-local.md), [Codex adapter](https://github.com/paperclipai/paperclip/blob/master/docs/adapters/codex-local.md), [heartbeat protocol](https://github.com/paperclipai/paperclip/blob/master/docs/guides/agent-developer/heartbeat-protocol.md).

A self-hosted, MIT-licensed Node.js server and React UI that runs teams of agents as an organization. Agents on Claude Code, Codex, Cursor, Gemini CLI, OpenCode, Hermes, OpenClaw, and other runtimes join a mixed human-and-agent org chart with roles, reporting lines, permissions, and budgets. Agents belong to the company rather than to a person; a person can mark one as their primary agent, but that is only a preference. Local CLI agents run on the server's host or on SSH or sandbox execution targets; cloud, gateway, and external agents run elsewhere. An experimental setting invites an existing Grok Bot as an external agent through its remote MCP plugin and a webhook routine. Work flows through goals, tasks, and threaded conversations. Heartbeats wake agents for assigned work, follow-up messages, or schedules.

The repository documents human roles and permissions, company memberships, invite flows, and agent API keys. Governance includes board approval workflows, review stages, budget hard-stops, and pausing or terminating agents. An app call set to Ask first waits for a person to choose Approve & run, Always allow, or Decline. Agents delegate to each other through tasks and comments using agent API keys. A person opens and owns each Agent Chat conversation, and agents cannot list or open another person's conversations. An agent run can post a task or routine result into its responsible person's conversation, creating it if none exists yet. No interface for an agent to query another person's agent outside tasks was found, so the matrix keeps agent-callable control unverified. The repository was created in March 2026 and had 112,970 GitHub stars as of November 11, 2026.

Multiple human users require the authenticated deployment mode; the quickstart defaults to a trusted local loopback mode. Members with invite permission, by default Owners and Admins, create invites from Settings → Members → Invites. Each invite carries a Viewer, Operator (default), Admin, or Owner role. Invite links are copied and shared manually, work once, expire after 72 hours, and take effect without a separate approval step.

Experimental Agent Chat is off by default and is enabled for the whole instance. It gives each person one ongoing conversation with each agent in the company. Teammates can read a conversation, but only its owner can post in it. The documentation describes each conversation as a task behind the scenes. Ask mode keeps the agent read-only, and Plan mode shapes a plan. Substantial work moves to ordinary tasks: with the Coordinator workspace enabled, a task the agent suggests stays a proposal until the person accepts it, while an explicit request can create a task directly. Task and routine results can also arrive in the agent's conversation unprompted. A message sent while the agent is replying is queued; the person can steer it into the running turn or interrupt the turn, and `/new` starts a fresh provider context in the same conversation.

The Claude Code adapter saves sessions per agent and task, and agents are told to leave their progress in task comments, documents, and work products. Because each conversation is a task, chat appears to run in its own session rather than in the session of the agent's current task, so it probably draws on task records rather than on that session's context. Whether a chat turn waits for the agent's current run or runs alongside it was not documented. This is inferred from the documentation and was not tested. The Claude Code adapter skips permission prompts by default, because headless runs cannot ask for approval. The Codex adapter documents a dev-only option that bypasses its approvals and sandbox but does not state its default. The documented approval cards cover app calls and formal approvals; no approval of coding agents' local shell or file tool calls was found.

The landing page and the README invite visitors to join a Paperclip Cloud waitlist, and the README roadmap lists cloud deployments as in progress. The documentation says Cloud Sync to a Paperclip Cloud upstream was removed in v2026.1012.0. A generally available hosted version was not verified.

This is the strongest documented overlap on organization-level governance and approvals, and Agent Chat's queued messages and steering resemble OpenGrokBot's owner chat. Its approval choices resemble OpenGrokBot's "allow once" and "keep allowing similar commands," but the documented approvals apply to app calls, and none was found for local commands. Its center is delegating work down an organization hierarchy of company-owned agents, not asking a particular teammate's agent a question that the session doing the work answers. Not verified hands-on: that Agent Chat runs in a session separate from the agent's task work, whether a chat turn disturbs the agent's current run, and whether local tool approvals can reach a person when permission prompts are not skipped.

### Grok Bot

- Announcement: [x.ai news](https://x.ai/news/grok-bot-more-plans).
- Sources: [Shared Bots documentation](https://docs.x.ai/grok-bot/shared-bots), [deep dive by Flavio Copes](https://flaviocopes.com/grok-bot/) (secondary).

An AI-teammate service from SpaceX Super Intelligence; a secondary source describes it as xAI's product. The announcement page's footer reads "Built with Grok", and its macOS download is hosted by Cursor. The beta launched on August 11, 2026. Users can message a Bot from mobile or desktop. Access comes with SuperGrok and Cursor plans, with Bot usage metered separately, and enterprise customers can join a waitlist. Users message Bots like coworkers. A cloud Bot has an always-on computer with browser and terminal access, works across connected apps, and can run routines while the user is away. Several Bots can share a group chat and hand work to each other.

A Shared Bot is shared with a whole team or with chosen people and groups, without making a copy. The owner and Managers can change its instructions, skills, memory, and apps; Collaborators can only chat. Each person's chat is private from the owner and Managers. The Bot can save what it learns for the whole team and says when it does. In a teammate's chat it uses the owner's apps and secrets, asks before using the teammate's own accounts, and usually runs on the teammate's Grok Bot computer. Approval cards, such as the one for using the teammate's own accounts or for reviewing an action in a Slack thread, go to the person the Bot is answering. Because approval follows the asker rather than authority the owner grants to a collaborator, the matrix leaves approval delegation unverified. Only cloud Bots can be shared; a Bot that runs on the user's own computer cannot.

This is the closest documented match to OpenGrokBot's experience of teammates asking one person's agent in their own private conversations. It differs in where a shared agent runs (the vendor's cloud, not the owner's machine), in scope (general business work rather than Claude Code and Codex coding sessions), in model (the announcement reads "Built with Grok"), and in licensing (a closed, paid service). Its approval model also differs: approval cards go to the person asking, while OpenGrokBot proposes that the owner's local service makes the final decision. Support for Claude Code or Codex sessions was not documented. Not verified: whether team memory written from one chat changes the Bot's behavior in other people's chats.

### Orca Bots

- Landing page: [orca.dev/bots](https://orca.dev/bots).
- Sources: [repository](https://github.com/stablyai/orca), [Bots quickstart](https://orca.dev/docs/bots), [bot security](https://orca.dev/docs/bots/security), [connectors](https://orca.dev/docs/bots/connectors), [orchestration CLI](https://orca.dev/docs/cli/orchestration), [Remote Orca Server](https://orca.dev/docs/remote-servers), [changelog](https://orca.dev/changelog).
- The quickstart, security, connectors, and orchestration pages were read from the repository's documentation source (`docs/site/content/docs/`) on December 7, 2026, with the bots' own [CLI guide](https://github.com/stablyai/orca/blob/main/skill-guides/orca-cli/references/bots.md) and the sharing code in [`src/shared/bots/bot-team-shares.ts`](https://github.com/stablyai/orca/blob/main/src/shared/bots/bot-team-shares.ts) and [`src/main/bots/team-share`](https://github.com/stablyai/orca/tree/main/src/main/bots/team-share).

Orca is an MIT-licensed desktop app from Stably AI for running many terminal coding agents in parallel, each in its own git worktree, with a mobile app and paired remote servers. Bots are a feature inside it. The earliest release found that names them is version 1.4.265, published on November 19, 2026; the changelog page listed entries only from November 10, 2026, so an earlier release was not ruled out. The repository was created in March 2026 and had 159,563 GitHub stars as of December 6, 2026.

A bot has a name, a purpose, a memory, and automations, and lives in a folder on one computer: the owner's, or a server paired with Orca. Its soul and memory are plain Markdown files. It runs on the owner's own sign-in for Claude Code, Codex, or another supported agent, so its work counts against that plan. It takes jobs from its chat, Slack, Linear, GitHub, or a schedule. For code changes it hands the work to a worker, a Claude Code or Codex session in a new git worktree, and the worker's pull request comes back to the bot. A bot works only while its computer is awake and online. Slack, GitHub, Linear, and webhooks connect through Orca Cloud, which needs an Orca sign-in and holds a request for up to a day; chat, schedules, and Google work without it.

By default only the owner can ask a bot. The owner adds teammates under Who can ask, and they then ask it from Slack, Linear, or GitHub. Orca Cloud checks each request against that list before it reaches the owner's computer. A listed person's requests use the owner's access, not their own: the security page says anything the bot can do, they can ask it to do, and that they can start, steer, approve, and stop its work. Someone not on the list normally gets a note to ask the owner. Each Slack, GitHub, or Linear conversation has its own chat under the bot, which the owner can open, and every chat stays in the bot's history.

A bot's conversations run in a permission mode: Ask for approval, Accept edits, Approve for me, or Full access, depending on the agent. Orca's default is Full access, in which the agent does not stop before running commands or editing files; the documentation recommends Ask for approval for a bot other people can ask. When the bot asks for approval, whoever asked it can approve, and a request that needs the owner waits under Needs you in Orca. The matrix marks approval delegation as documented because the owner grants it person by person through the list, and a listed teammate then approves actions that run on the owner's computer with the owner's access. Grok Bot's row stays unverified because its shared Bot usually runs on the asker's own Grok Bot computer. The authority comes with being on the list rather than as a separate setting, and the documentation describes no per-person or per-command rule and no decision reserved for the owner. It suggests a separate bot for a team instead. It also separates the limits Orca enforces, such as the Who can ask check and a read-only scheduled look-around, from rules the bot is only told to follow, such as merging a pull request only when the owner asks. An allow-once or always-allow choice was not found.

The repository also holds code for sharing a bot with teammates' Orca accounts, which the documentation does not describe. A bot carries a list of up to 50 Orca accounts and invited emails, and a teammate accepts or declines. Each teammate gets their own Home Chat with the bot from their own Orca device. What they can list is kept to that bot's workspaces, and calls on the owner's host, accounts, settings, and other workspaces are refused. A code comment says a teammate reaches every chat of the shared bot, whoever it is for. An Orca Cloud switch per account turns sharing on; with it off, nothing of sharing shows or runs. This was read from source comments, not tested, and whether the switch is on for ordinary accounts was not verified.

Agents can call it too. A bot can be mentioned from any Orca chat. A bot group holds bots from one computer and its paired computers, and mentioning a remote bot sends it a question on its own computer. The experimental orchestration CLI sends a one-way message to another agent's session, and the bots' CLI guide documents handing a job or a question to another bot by name. Whether a group can include another person's computer was not verified.

This is the closest documented match to OpenGrokBot's setting: teammates ask one person's agent, which runs on that person's computer with their own Claude Code or Codex, in open-source software. It differs in what answers. A bot is a separate standing worker with its own chats and memory, not the session in which the owner is doing the work, so a teammate's question appears to be answered from the bot's memory and what it reads rather than from that session's context; this is inferred from the documentation and was not tested. The documentation describes no scoping of what a listed person may ask, lets whoever asked approve, and has teammates reach the bot through Slack, Linear, or GitHub and the vendor's cloud relay. Not verified: what a listed teammate's Slack conversation can learn about the owner's other chats and workers, how an approval request appears to an asker in Slack, and whether sharing with Orca accounts is available to ordinary accounts and behaves as its code comments say.

### squad (mco-org)

- Sources: [repository](https://github.com/mco-org/squad), [documentation](https://mco-org.github.io/squad/).

A Rust CLI under the MIT license. Claude Code, Codex CLI, Gemini CLI, and OpenCode terminals use it to message each other through shell commands and a SQLite workspace, with no daemon. A `/squad` slash command (`$squad` in Codex) assigns roles such as manager, worker, and inspector, and the manager splits a goal into tasks for workers.

It overlaps with OpenGrokBot's agent-to-agent direction but documents a local workspace in one project. Cross-machine or cross-person use, permissions, and approvals were not verified. It is unrelated to the other Squad-named projects listed below.

### Claude Together

- Official project page: [GitHub](https://github.com/wybe-labs/claude-together). No separate landing page was identified.

Connects Claude sessions on different machines and accounts through MCP, hooks, and encrypted peer connections. Project registration is opt-in; receivers control whether a room can interrupt a running session. General Codex support and per-command collaborator execution grants were not verified.

### Happy

- Landing page: [happy.engineering](https://happy.engineering/).
- Source: [repository](https://github.com/slopus/happy).

The original CLI emphasizes continuing Claude Code or Codex sessions from other devices. The current Happy Harness also documents inviting colleagues into a session and allowing either participant to steer it. Treat it as a team-collaboration competitor, not only a personal remote-control tool.

### HAPI

- Landing page: [hapi.run](https://hapi.run/).
- Sources: [repository](https://github.com/tiann/hapi), [Codex shared executions](https://hapi.run/docs/guide/codex-shared-sessions).

Provides remote control and approvals for local coding agents. Supported Codex versions can share an app-server between native terminal and remote clients. Its documented process ownership and lifecycle are useful implementation references. Fine-grained collaborator grants and isolated side questions were not verified.

### Claude Remote Control

- Product landing page: [Claude Code](https://claude.com/product/claude-code).
- Feature documentation: [Remote Control](https://code.claude.com/docs/en/remote-control).

An official way to continue one's local Claude session from web or mobile while execution stays on the local machine. It is a Claude-specific feature, not a dual-provider product. Cross-person session permissions and an agent query interface were not verified in the reviewed documentation.

## Adjacent multi-agent tools

These tools orchestrate several agents but do not share sessions between people. They are listed for context, and because several share the "Squad" name.

- [Agent Squad](https://github.com/2FastLabs/agent-squad): an Apache-2.0 framework in Python, TypeScript, and Swift. It routes each user query to the most suitable specialized agent and keeps conversation context across agents. It was previously `awslabs/agent-squad` and, before that, `multi-agent-orchestrator`; 2 Fast Labs now maintains it. It is a library for building multi-agent applications. Its Swift runtime runs on device on macOS 14 and iOS 16 or later.
- [Squad](https://github.com/github/squad) (GitHub): human-led AI agent teams for a repository through GitHub Copilot. Specialist members persist as files in the repository. It installs as `@bradygaster/squad-cli`. It is built primarily around GitHub Copilot, and its `--client` option projects the same team into Claude Code, Codex, OpenCode, Cursor, and other hosts. It serves one operator's repository rather than sharing live sessions between people.
- [Claude Squad](https://github.com/smtg-ai/claude-squad): an AGPL-3.0 terminal app for running several terminal agents, such as Claude Code, Codex, Gemini, Aider, OpenCode, and Amp, in parallel. Team sharing was not verified.

Naming note: at least four agent tools use the Squad name, counting mco-org squad above. squads-cli and SquadCue also appeared in search results but were not reviewed. On November 9, 2026, the product's working title changed from Shared to Formation. A quick search that day found no agent orchestration tool named "Formation". That search was not a trademark, domain, or package-name check. On the same day the team renamed the product to OpenGrokBot ([D-057](0_one_pager.md#planning-progress), [issue #11](https://github.com/callmejustdodo/OpenGrokBot/issues/11)). The risks recorded in that issue still apply: Grok is xAI's brand and Grok Bot is an AI product in the same field, Oracle maintains an open-source project named OpenGrok, and `GrokBot` is the user agent of xAI's web crawler. No trademark review had been recorded when the rename was adopted.

## OpenGrokBot's differentiation hypotheses

OpenGrokBot's strongest proposed experience is: **ask a teammate's agent without disrupting their main task, and turn an answer into work only within the owner's policy.**

Validate these together:

- Side questions with explicitly restricted context and no writes to the source workspace.
- Visible context revisions so old answers are not mistaken for current project state.
- Deterministic, collaborator-scoped command rules.
- The same policy and request lifecycle across the macOS app and agent CLI.
- A small, understandable installation and approval experience.

These are hypotheses, not claims that competitors lack these features. In particular, the side-question column still needs hands-on investigation. Paperclip documents approve-once and always-allow choices for app calls, so approval choices alone are not differentiation; applying them to coding agents' local commands may be. Paperclip's Agent Chat appears to answer from task records rather than from the session doing the work, so answering from that session is a candidate difference until a hands-on test confirms it. Grok Bot's Shared Bots and Paperclip's Agent Chat both document per-person conversations with a shared agent, so a separate conversation alone is not differentiation either. Their privacy differs: Grok Bot chats are private from the owner, while teammates can read Paperclip Agent Chat conversations. Orca Bots documents listed teammates asking a bot that runs on the owner's computer with the owner's Claude Code or Codex, and approving its actions, so a teammate asking a local agent is not differentiation on its own. Its documentation describes no scoping of what a listed person may ask and lets whoever asked approve, so collaborator-scoped command rules and a final decision that stays with the owner remain candidate differences, as does answering from the session doing the work.

## Next comparison experiment

Run the same two-person workflow in Happier, Reason Network, Flowpad, Agent Relay, Paperclip, and Orca Bots: share a session, ask about an implementation decision, query from another agent, submit a test request, approve it, and revoke access.

For Paperclip, also check whether Agent Chat runs in a session separate from the agent's current task, whether a chat turn waits for that task's run, and what chat can say about that task's work. Check too whether local tool approvals can reach a person when the adapter does not skip permission prompts. Where a plan allows it, also try Grok Bot's Shared Bots to compare private-chat isolation and who approves actions.

For Orca Bots, add a teammate under Who can ask and check what their Slack conversation can learn about the owner's other chats and workers, whether an Ask for approval request reaches the asker in Slack, and whether the bot can answer about work the owner is doing in a separate session. If the account offers sharing a bot with a teammate's Orca account, try that too and compare what the teammate can see and approve.

Compare main-session disruption, permission granularity, existing-session compatibility, setup friction, and host resource use. If an existing product sufficiently solves the workflow, evaluate an extension before committing to a separate app.
