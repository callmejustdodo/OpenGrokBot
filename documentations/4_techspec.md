# OpenGrokBot — Technical specification

Rev 3 · 2026-11-09 · Based on the confirmed [product requirements](1_product_requirements_documentation.md) (Rev 2), [user stories](2_user_stories.md) (Rev 2), and [screens and flows](3_screen_list_and_user_flows.md) (Rev 3) with the approved [mockup M3](mockups/index.html). Decision IDs refer to the [planning progress](0_one_pager.md#planning-progress) record. Rev 2 sets the minimum macOS version to 13 (D-047). Rev 3 moves the core out of the app into a background service, because agents are harness sessions that outlive the app (D-048).

## Context and constraints

- **Product:** a macOS app that runs role agents on Claude Code and Codex, and lets a team of four ask each other's agents (one-pager).
- **Existing code:** none. The repository holds planning documents, the mockup, five macOS-related skills under `.claude/skills/`, and repository conventions (`AGENTS.md`, issue and PR templates, a documentation link check).
- **Builders:** three developers and one designer, each working through a coding agent; same-day first use is the goal (D-020). Running cost has no limit.
- **Integration:** OpenGrokBot launches and talks to the Claude Code and Codex CLI processes directly; it does not use the Claude Agent SDK (D-043). Claude Code comes first (D-005).
- **Team network for the MVP:** a Tailscale private network (D-045).
- **Agents outlive the app:** an agent is a Claude Code or Codex session; the app is only an interface to it. Quitting the app never stops agents (D-048).
- **Build first:** OpenGrokBot is built as its own app; extending existing products may come later (D-044, reading not yet confirmed).

## Technology choices

| Area | Choice | Rationale | Status |
| --- | --- | --- | --- |
| App framework | **Tauri 2** | The approved mockup is HTML and CSS and carries over; the designer can work in CSS through an agent; one Rust core serves the app, CLI, and MCP server; tray, notifications, and launch at login are supported on macOS; much lighter than Electron. Swift was the more native alternative. | Chosen by the user, 2026-11-09 (D-041) |
| Background service | `formationd`, a Rust binary bundled in the app (`Contents/MacOS/formationd`, next to the app's executable) and registered by the app as a per-user launchd LaunchAgent: the app writes `~/Library/LaunchAgents/<app identifier>.formationd.plist` with `RunAtLoad` and `KeepAlive`, and bootstraps it in the `gui/<uid>` domain with `launchctl`. It re-registers only when the plist changes or the service is not loaded, so opening the app never restarts a running formationd. SMAppService was the alternative; it needs the app bundle, and the team runs unbundled dev builds. formationd starts at login and keeps running when the app quits. | Harness sessions need a parent that holds their stdin and stdout and keeps answering teammates while the app is closed (D-048). | Registration built in TASK-009 |
| Core language | Rust (stable, edition 2021 or later), tokio | Process supervision, JSON streaming, networking, and the policy engine in one place; shared by app, CLI, and MCP server. | Follows from Tauri |
| UI | React with TypeScript, Vite | Most familiar to coding agents; maps the mockup's components directly. | Proposed |
| UI foundation | Plain CSS with the approved design tokens as CSS variables, plus [Radix UI](https://www.radix-ui.com/) primitives for dialogs, menus, popovers, switches, and tabs | Keeps the mockup's styling as is and gives accessible behavior (focus, keyboard, screen readers) without a second visual system. shadcn/ui was considered; it would add Tailwind on top of tokens the designer already has in CSS. | Proposed; confirm in review |
| Local storage | SQLite (via `rusqlite` or `sqlx`) in `~/Library/Application Support/Formation/` | Questions, requests, rules, and activity are kept until deleted (D-029); a single local file per Mac. | Proposed |
| Peer transport | Plain HTTP and WebSocket over the tailnet, JSON messages | Tailscale already encrypts and authenticates the link (WireGuard), so the MVP adds no TLS layer of its own. Built on tokio's mainstream stack with TLS and proxy features off: `axum` for the server and its WebSocket upgrade, `reqwest` for calls, `tokio-tungstenite` (the WebSocket library under `axum`) for the events connection (TASK-018). | Proposed (D-045) |
| Identity | Tailscale WhoIs for "which machine and Tailscale user is calling," bound at join time to the member's GitHub account (D-046) | WhoIs answers come from the WireGuard peer and cannot be forged by headers; GitHub gives each member a stable, recognizable identity. | Proposed |
| Peer transport without Tailscale | [iroh](https://github.com/n0-computer/iroh) 1.4: QUIC connections addressed by each Mac's public key, direct when possible and through a relay otherwise. The peer protocol's HTTP and WebSocket run unchanged on its streams ([design](#peer-transport-without-tailscale-d-058)). | Removes the Tailscale install and its per-user cost for work use. The handshake proves the caller's key, so identity needs no lookup. | Proposed (D-058); proof in TASK-045 |
| MCP server | Official Rust SDK [`rmcp`](https://github.com/modelcontextprotocol/rust-sdk), stdio transport | Same crate set as the core. | Proposed |
| Localization | `i18next` with Korean and English bundles; follows the macOS language, overridable in Settings (D-033) | | Proposed |
| Agent avatars | [`open-bot-avatar`](https://github.com/DominikScholz/open-bot-avatar) package (MIT): definitions plus its renderer, including live motion and moods (D-042). OpenAvatar (3D) is deferred. | The mockup already uses its shapes; the package renders volume, gaze, and blinking. | Proposed |
| Minimum macOS | macOS 13 Ventura | Chosen by the user; within Tauri 2's supported range. Test on macOS 13 and the newest release. | Chosen by the user, 2026-11-09 (D-047) |
| Distribution (MVP) | GitHub Releases: an Apple Silicon `.dmg` per version, built and published from a maintainer's Mac with `pnpm -C apps/desktop release --publish` ([`scripts/release.sh`](../apps/desktop/scripts/release.sh)). Members can still build from source (`pnpm tauri build`) or run the dev build. The bundle is signed ad hoc (`signingIdentity: "-"`), not with a Developer ID, so macOS blocks the first open of a downloaded copy until the owner allows it under System Settings, Privacy & Security, "Open Anyway"; updates installed by the app are not affected. | No signing account needed today. | Releases chosen (issue #228); Developer ID signing and notarization come before wider release |
| App updates | [`tauri-plugin-updater`](https://v2.tauri.app/plugin/updater/) reads `latest.json` from the latest GitHub release and verifies the archive against the public key in `tauri.conf.json`. The app checks at launch, and "Check for Updates…" in the app menu checks on demand, with a 30-second limit; the app always asks first. Only a copy running from an app bundle updates, since the updater replaces the folder around the executable; a development build says so instead. After installing, it restarts formationd with `launchctl kickstart -k`, so the service runs the binary in the new bundle, then relaunches itself; the question says that agent turns in progress will stop. Each release raises the version in `tauri.conf.json` and the workspace `Cargo.toml`, and is published as a full release, since `releases/latest` skips pre-releases and drafts. The private signing key stays on the maintainer's Mac (`~/.tauri/opengrokbot-updater.key`), never in Git; losing it means installed copies can take no further updates. | An app and a formationd from different versions may not understand each other, so both move together (D-048). | Built (issue #228) |

### Starter

| Candidate | Source | Checked | Use | License | Decision |
| --- | --- | --- | --- | --- | --- |
| `create-tauri-app`, React + TypeScript template | [Tauri docs: Create a Project](https://v2.tauri.app/start/create-project/) | 2026-11-09 (page updated 2026-11-05) | Official scaffold for a Tauri 2 app with a React + TypeScript frontend | MIT or Apache-2.0 | **Selected.** Run `pnpm create tauri-app`, choose TypeScript, React, TypeScript. Verify at scaffold time that the template uses Vite (the docs page does not say). |
| No starter (manual setup) | Same page, manual setup section | 2026-11-09 | — | — | Not needed; the official scaffold is small. |

Adaptation: add the Rust workspace crates listed under [Code layout](#code-layout), the M3 tokens as CSS variables, Radix primitives, i18next, and `open-bot-avatar`. Remove the template's sample greet command.

## System overview

```mermaid
flowchart LR
  subgraph Mac["Owner's Mac"]
    UI["Tauri app: UI only (React)"] <-- "local socket: commands + events" --> Core["formationd: background service (formation-core)"]
    Core <--> DB[("SQLite")]
    Core -- "spawn, stdin/stdout stream-json" --> CC["claude -p (per agent)"]
    Core -- "spawn, JSON-RPC (later)" --> CX["codex app-server"]
    Core -- "reads" --> TR["$CLAUDE_CONFIG_DIR/projects/ transcripts"]
    CC -- "permission prompts (MCP)" --> MCPp["formation mcp (permission tool)"]
    MCPp <--> Core
    CLI["formation CLI"] <--> Core
    MCPt["formation mcp (teammate tools)"] <--> Core
  end
  Core <-- "HTTP + WebSocket over Tailscale" --> Peer["Teammate's Mac: formationd"]
```

- **formationd** runs formation-core as a background service. It owns the harness processes, policy, the request queue, the peer server, and storage. "The core" below means formationd.
- **The Tauri app is an interface.** It connects to formationd over a local socket, shows its state, and sends commands. Quitting the app (⌘Q) leaves formationd and every agent session running; teammates can still ask. Stopping an agent is always an explicit action (FR-003). Stopping formationd itself stops every agent, so it is a CLI action (`formation daemon stop`, which asks for confirmation); the first version adds no screen for it, keeping the approved screens unchanged.
- **Alerts while the app is closed:** formationd keeps needs-attention items; when one arrives and the app is not running, formationd opens the app hidden in the menu bar so the macOS notification can show (proposed; verify).
- **The CLI and MCP server** are one `formation` binary that talks to formationd over the same local socket. If formationd is not running, the CLI starts it through launchd, or reports that it cannot.
- **Answers to teammates are produced on the owner's Mac,** in a side conversation forked from the agent's session (see [Ask pipeline](#ask-pipeline)).

## Claude Code integration (first harness)

Flags below follow the [Claude Code CLI reference](https://code.claude.com/docs/en/cli-reference) (checked 2026-11-09), with process-control and permission-routing results from TASK-004 (#13) and TASK-005 (#10).

| Need | How | PRD |
| --- | --- | --- |
| Run an agent and chat with it | One long-lived process per running agent: `claude -p --input-format stream-json --output-format stream-json --verbose --include-partial-messages --replay-user-messages --session-id <uuid>` started in the agent's folder. The core writes user messages as JSON lines to stdin and reads events from stdout. | FR-003, FR-022 |
| Queue while working | formationd holds queued messages itself so they can be edited or withdrawn, then sends each with `"priority":"later"` to start a later turn. Without `priority`, a message joins the running turn (TASK-004). The UI shows it as queued until the replayed user message arrives. | FR-022 |
| Steer now | Send a default-priority message; it is applied at the next tool boundary (TASK-004). | FR-022 |
| Stop | Send the stdin `control_request` interrupt to stop the turn. SIGINT ends the process (TASK-004). | FR-003 |
| Restart and continue | `claude -p ... --resume <session-id>`. | FR-003 |
| Owner's own permission prompts | `--permission-prompt-tool mcp__formation__permission` with `--mcp-config` pointing at `formation mcp --permission`. The owner's own runs (the main session and scheduled-run forks) load the owner's user, project and local Claude Code settings, so the owner's allow rules and permission mode apply, and any call those settings do not allow reaches the permission tool. formationd runs the `formation` binary next to its own executable when there is one, and otherwise `formation` from `PATH`. The tool forwards each prompt to the core, which shows it in the conversation (proposed default 11) and returns the owner's answer. | FR-022 |
| Teammates' work requests | Same permission tool. Only teammates' request forks also pass `--permission-mode default` and `--setting-sources ""`, so none of the owner's user, project or local allow rules or permission modes can let a teammate's tool call skip the gate. Requests from teammates run in forks with a per-request policy context; bind the requester and request ID when each separate fork process starts (D-056). File isolation and result delivery are [open](#open-decisions). formationd passes `FORMATION_RUN_ID` and `FORMATION_AGENT_ID` to each run, permission server and hook; the permission tool has no session ID in its input. A request fork's run ID is its own; the long-lived main-session process gets one ID for its lifetime, and the gate takes the turn running at that moment. The core answers prompts from saved rules and the always-allowed reads (D-028), otherwise it raises an approval (SC-011). | FR-014, FR-015 |
| Required policy hook | Inject a required `PreToolUse` hook through `--settings` that asks the core before every tool call (NFR-004). In acceptEdits, auto, and bypassPermissions, writes, commands, and network calls can skip the permission tool; the hook sees every call, and a hook deny wins (TASK-005). | NFR-004 |
| Agent instructions and skills | The agent folder's `AGENTS.md` is canonical; `CLAUDE.md` contains one line importing it (`@AGENTS.md`), and skills live in `.claude/skills/`. Codex reads `AGENTS.md` natively. | FR-001, FR-004 |
| Read a session conversation | Transcript files (`.jsonl`) under `$CLAUDE_CONFIG_DIR/projects/` (default `~/.claude/projects/`); `--resume` also accepts a transcript path. | FR-012 |
| Detect sessions started elsewhere | Read detected sessions and work only in forks; never resume or write to the original (FR-006). Scan transcript folders for recent activity. Live-process detection (for example `~/.claude/sessions/<pid>.json`, used by Reason Network) is undocumented; treat as best effort and label states "unknown" when unsure. Skip sessions OpenGrokBot created as forks: every fork writes a full transcript copy (`<fork-id>.jsonl`) into the same project folder (TASK-006). | FR-006 |

## Codex integration (second harness)

Launch `codex app-server` in the agent's folder and speak JSON-RPC over its stdin and stdout, one JSON object per line, per the [Codex App Server docs](https://learn.chatgpt.com/docs/app-server). The methods below were measured against codex-cli 0.164.0, where `app-server` is experimental, in TASK-041 step 1 (#129); `codex app-server generate-ts` and `generate-json-schema` print the full protocol. The recorded traffic for start, turn, interrupt and both approval answers is in `crates/formation-core/src/harness/codex/testdata/`. The harness itself is not built yet.

| Need | How | PRD |
| --- | --- | --- |
| Start the process | Send the `initialize` request (`clientInfo`, `capabilities.experimentalApi: false`), then the `initialized` notification. The server's messages carry no `jsonrpc` field. | FR-003 |
| Start a session | `thread/start` with `cwd`, `approvalPolicy`, `approvalsReviewer` and `sandbox`. The response's `thread.id` is the session ID and `thread.path` the rollout file (`$CODEX_HOME/sessions/<yyyy>/<mm>/<dd>/rollout-<time>-<id>.jsonl`; the schema marks `path` unstable). A `thread/started` notification follows. | FR-003 |
| Run a turn | `turn/start` with `threadId` and `input` (`[{"type":"text","text":…,"text_elements":[]}]`) returns the new turn at once (`inProgress`). Then come `turn/started`, `item/started` and `item/completed` per item (`userMessage`, `reasoning`, `agentMessage`, `commandExecution`), `item/agentMessage/delta` while text streams, `thread/status/changed` (`active`, then `idle`), and `turn/completed` with the turn's status and items. | FR-022 |
| Queue while working | The server does not queue: a second `turn/start` during a turn returns the running turn's ID, and its input joins that turn at the next boundary, like `turn/steer`. It is not rejected either. formationd holds queued messages and sends each with `turn/start` after `turn/completed`, as with Claude Code. | FR-022 |
| Steer now | `turn/steer` with `threadId`, `input` and `expectedTurnId` (the running turn) returns `{turnId}`; the reply followed both the steer and the joined `turn/start`. | FR-022 |
| Stop | `turn/interrupt` with `threadId` and `turnId` returns `{}`, and `turn/completed` with status `interrupted` arrived 4 ms later. The streaming `agentMessage` got no `item/completed`. | FR-003 |
| Owner's approvals | With `approvalPolicy: "untrusted"`, `approvalsReviewer: "user"` and `sandbox: "read-only"`, a shell command arrives as the server request `item/commandExecution/requestApproval` (`threadId`, `turnId`, `itemId`, `command`, `cwd`, `availableDecisions`) while the thread is `waitingOnApproval`. Answering `{"decision":"accept"}` ran it once; `{"decision":"decline"}` ended the item as `declined`, nothing ran, and the turn went on to complete. `serverRequest/resolved` follows each answer. `decline` worked although `availableDecisions` listed only `accept`, `acceptWithExecpolicyAmendment` and `cancel`. Server request IDs are their own sequence from 0. | FR-022 |
| Restart and continue | Start a new process, `initialize`, then `thread/resume` with `threadId`: the same ID and rollout path, and `thread.turns` lists the earlier turns with their statuses (including the interrupted one). The next turn answered from the earlier conversation. | FR-003 |
| Read a connected session's conversation | A connected Codex session (one started outside OpenGrokBot) is read from its rollout file and never resumed: each `event_msg` record of type `item_completed` gives one conversation item (#199). | FR-012 |
| Owner's Codex settings | The owner's `$CODEX_HOME` applies to the session: its `AGENTS.md` (`instructionSources`), hooks (`hook/started`), MCP servers and default model. The owner's config here sets `approvals_reviewer` to an automatic reviewer, so Formation passes `approvalsReviewer: "user"` explicitly; behavior without it was not tested. | FR-004 |
| Owner's Codex settings | The owner's `$CODEX_HOME` applies to the session: its `AGENTS.md` (`instructionSources`), hooks (`hook/started`), MCP servers and default model. The owner's config here sets `approvals_reviewer` to an automatic reviewer, so OpenGrokBot passes `approvalsReviewer: "user"` explicitly; behavior without it was not tested. | FR-004 |

Not yet proven: file-edit approvals (`item/fileChange/requestApproval`), `acceptForSession` and `cancel`, other sandbox and approval settings, the experimental API (`experimentalApi: true`), a second client joining a running thread, and models other than the owner's default.

## Ask pipeline

1. A question arrives (UI, CLI, MCP, or a peer) with the asker's identity, target (person or agent), and question text.
2. **Access check** on the owner's Mac: the asker is a team member; the target agent is shared (D-026); otherwise reply `agent_not_shared`.
3. **Routing** (person-level only, FR-010): score each shared agent from its role, the first lines of `AGENTS.md`, and recent session text. The scoring step is itself a short Claude Code call with tools disabled (`--tools ""`) and the same isolation flags as step 4; it resumes no session and is not saved (`--no-session-persistence`). If the top score is below a threshold (assumed 0.6 of 1) or within 0.15 of the second, return the choice prompt (D-027) with up to five candidates, best first. Candidate reasons reach the asker, so they are masked like answers (step 5). If scoring fails, the asker gets the choice prompt.
4. **Answer:** in the agent's folder, run `claude -p --resume <agent-session> --fork-session --tools "" --safe-mode --setting-sources "" --strict-mcp-config --disable-slash-commands --system-prompt-snapshot off --append-system-prompt <answer prompt> --output-format stream-json`. The answer prompt requires: answer only from the conversation, say what the conversation does not establish, and list the messages used. The question goes on stdin after a short lead-in, never in argv, and the parent's `CLAUDE*` environment variables are cleared. If the CLI's `init` event lists any tool, stop the run. The fork never alters the original session, and with no tools it cannot read or write files (NFR-002, D-024).
   - The isolation flags keep the agent folder's `CLAUDE.md`, the owner's hooks and MCP servers, and slash commands out of the fork. Without them, `CLAUDE.md` shows up in answers, hooks run on every fork, a question starting with `/` runs as a command, and the answer prompt is ignored on resume. `--bare` is not an option: it fails under a subscription login. Measured with claude 2.1.319 in TASK-006.
   - Content already recorded in the transcript, such as hook output and the owner's account email, still reaches the fork, so answers are masked (step 5). A fork taken during a running turn sees the owner's newest message as unanswered, so the question then carries a note that the agent is still working on it. Each thread records its newest fork; follow-ups resume it, a fork replaced by a follow-up, a refresh, or another agent is deleted, and the last one is deleted with the thread (TASK-019).
5. **Post-processing:** turn the answer's list of messages used into excerpts (user and assistant messages only, never tool output) and remove the list from the answer text; attach `as_of` (timestamp of the newest transcript entry used, or of the newest entry the fork saw when the answer cites none), mark `possibly_stale` if older than 1 hour, keep excerpts only if the agent's visibility allows (D-025), and mask secret-like strings and the owner's email addresses in the answer and excerpts (NFR-003).
6. Reply to the asker; store the question and answer on both Macs (D-029). Follow-ups continue the forked session. A refresh answers again from a new fork of the main session, with the thread's earlier questions restated.
7. **Sent to the owner** (`sent_to_owner`, US-010): the owner answers it in person (`question_answer`; the answer names no agent, has no excerpts, and is masked as in step 5) or hands it to one of their shared agents (`question_handoff`), which answers as in step 4. Either is stored and sent to the asker like any answer; a canceled question is refused.

## Data model

Stored in SQLite on each member's Mac. Times are UTC in storage and shown in local time. IDs are UUIDv7 strings. The member, invitation, team, sharing, question, request, queue, approval, rule and outbox tables are B's migrations 2000–2999 (`crates/formation-core/src/collab_store/`); nested values that are never queried are JSON text.

| Entity | Key fields | Rules |
| --- | --- | --- |
| `member` | id, github_login, display_name, tailscale_login, tailscale_node (the node's `StableID`), joined_at, role (`creator` or `member`), online (last value written; live presence is the peer module's), last_seen_at, removed_at | Unique `github_login` and `tailscale_login` among current members; removal ends access at once (FR-008). |
| `invitation` | id, code, link, created_by, expires_at, used_by, used_at | Single use; expires 24 hours after it is made; single team. |
| `team` | id, creator_host, creator_port, creator_key (only for a team created over iroh), roster_version, open invitation; this Mac's own member | One per Mac; see [team and roster](#team-and-roster). |
| `agent` | id, slug, name, role, harness (`claude_code`, `codex`, `detected`), folder_path, avatar_shape, avatar_color, created_at, deleted_at | Unique slug per Mac; detected agents record their harness and source path. |
| `agent_share` | agent_id, shared, visibility (`answer`, `answer_excerpts`), accepts_requests | Defaults: not shared, `answer_excerpts`, false (D-025, D-026, FR-009). |
| `session` | id (harness session ID), agent_id, started_at, last_activity_at, state | One main session per running agent. |
| `schedule` | id, agent_id, prompt, rule (daily, weekdays, weekly, every N hours), time, paused | Missed runs run once on wake (FR-005). |
| `schedule_run` | id, schedule_id, planned_at, started_at, finished_at, result (`completed`, `failed`, `missed_ran`) | |
| `question` | id, thread_id, asker, target (JSON: person or agent), text, status, candidates (JSON), agent_id, answer (JSON: id, agent_id, text, excerpts, as_of, possibly_stale, answered_at), error, created_at, updated_at | Status: received, answering, unsure, waiting_offline, sent_to_owner, answered, canceled, failed. Answer excerpts are empty when visibility is `answer`. |
| `question_fork_session` | thread_id, session_id | The forked session answering a thread; owner's Mac only, never sent to peers. |
| `work_request` | id, requester, requester_agent, chain (JSON: id, depth), owner, agent_id, prompt, idempotency_key, status, result, error, created_at, updated_at | Unique (requester, idempotency_key); status per FR-014. |
| `queue_item` | id, agent_id, source (JSON: owner, request, or schedule), text, queued_at | Each agent's queue in arrival order, kept so a restart re-queues it. |
| `approval` | id, agent_id, request_id (nullable for the owner's own work), requester, requester_agent, purpose, call (JSON: tool and input), summary, proposed_rule (JSON), status, choice, created_at, decided_at, expires_at | Expires after 24 hours (FR-015). |
| `rule` | id, requester, agent_id, scope (JSON: all, or program, arg_pattern, folder), expires_at, max_uses, uses, created_at, revoked_at | Never matches command chaining or another folder (FR-015). |
| `outbox_entry` | key_kind (`question` or `request`), key_id (the asker-chosen `question_id` or `request_id`), member, entry (JSON: the peer call, queued_at, attempts, last_error) | The asker's calls waiting for an unreachable teammate, kept so a restart retries them in the order they were queued (FR-016). |
| `activity` | id, kind, actor, agent_id, ref_id, at, summary | Local record (FR-020). |

**Invariants:** a private agent never appears in any peer response; approval decisions are made only by the owner's core; a request with a repeated idempotency key returns the original; each agent's main session accepts one turn at a time, in arrival order.

## Interfaces

### UI ↔ formationd

The Tauri app's Rust side is a thin client: it forwards each command to formationd as newline-delimited JSON-RPC 2.0 over the local socket and relays formationd's events to the React UI. On connect, the UI asks for a snapshot and then applies events, so it can close and reopen at any time without losing state.

The exact names and shapes live in `crates/formation-proto` (TASK-002): each command's params type implements `Command`, which binds its method name and result type, and the `Event` enum lists every event.

- **Commands** (request and response): `snapshot`, `agents_list`, `agent_create`, `agent_update`, `agent_start`, `agent_stop`, `agents_detect`, `agent_connect`, `agent_files_read`, `agent_files_write`, `harness_check`, `conversation_page`, `agent_message_send`, `agent_message_steer`, `agent_message_edit`, `agent_turn_interrupt`, `agent_message_withdraw`, `schedule_*`, `share_update`, `share_preview`, `teammate_agents`, `ask`, `question_*`, `request_create`, `request_get`, `request_cancel`, `approval_decide`, `rules_*`, `team_*`, `history_*`, `settings_update`, and `permission_decide` (used by `formation mcp --permission` and the `PreToolUse` hook).
- **Events** (core → UI), sent as `event` notifications with a sequence number: `agent.state`, `agent.stream` (partial text and steps, with a per-agent stream sequence), `agent.queue`, `agent.update`, `schedule.update`, `harness.update`, `notify`, `approval.raised`, `approval.update`, `question.update`, `request.update`, `request.removed` (a request left the snapshot), `share.update`, `rule.update`, `team.update`, `join.update` (the join this Mac asked for; in the contract, not sent until [TASK-054](implementation_plan.md#task-054-the-creator-approves-each-join-over-iroh)), `peer.presence`, `settings.update`, `network.update` (whether this Mac is on the tailnet). Every part of the snapshot has an event that keeps it current, except `daemon`, which only changes when formationd restarts.
- **Snapshot fields** besides the domain lists and `settings`: `daemon` (`version`, formationd's package version, and `protocol`, the `PROTOCOL_VERSION` it was built with) and `network` (`tailnet`). `PROTOCOL_VERSION` in `formation-proto` is raised on any breaking contract change; when the snapshot's `daemon.protocol` differs from the app's, the connection banner asks to restart formationd. When `network.tailnet` is false, the menu bar panel shows offline (SC-002).

### Peer protocol (over the tailnet)

The core listens on the Mac's Tailscale address only, port 7413 (assumed), versioned under `/v1`.

| Endpoint | Purpose |
| --- | --- |
| `GET /v1/agents` | The caller's view of this member's shared agents (name, role, harness, state, last activity, accepts_requests). |
| `POST /v1/ask` | Ask a person or agent; returns a question ID immediately. The asker's Mac picks the ID, so outbox retries are idempotent. |
| `POST /v1/questions/{id}/action` | The asker cancels, refreshes, or routes a question ("Ask another agent", "Ask Minsu"). |
| `POST /v1/requests` | Create a work request with an idempotency key. |
| `GET /v1/requests/{id}` · `POST /v1/requests/{id}/cancel` | Status and cancel. |
| `GET /v1/team` | The roster and its version; the creator's Mac is authoritative ([team and roster](#team-and-roster)). |
| `POST /v1/team/join` | Creator's Mac only: join with an invitation code and a GitHub login. |
| `WS /v1/events` | Presence, question, request, and roster updates for this caller. |

Every request is authenticated by Tailscale WhoIs on the connection and mapped to a member; unknown callers get `403`, except `POST /v1/team/join`, which still needs WhoIs but checks the invitation code instead of membership. Errors use `{ "error": { "code", "message" } }`.

#### Team and roster

Decided 2026-11-09 (TASK-017); identity checks are in the backend architecture's [identity and team](6_backend_architecture.md#identity-and-team).

- **Roster:** the creator's Mac holds the authoritative roster, with a version that starts at 1 and goes up by one on every join or removal. Other members' Macs fetch it with `GET /v1/team`, get a `roster` push on `WS /v1/events` when it changes, and fetch it again on reconnect; a Mac applies a roster only when its version is newer. While the creator's Mac is offline, nobody can join and members keep the roster they hold.
- **Removal applies first:** the creator's Mac stores the removal before anything else and closes the member's connections; every other Mac refuses the member as soon as it applies the new roster. A removed member's Mac forgets the team.
- **Invitation link:** `formation://join/<code>?host=<MagicDNS name or 100.x>&port=<peer port>&team=<team id>`. The code, such as `7F3K-Q9PX` (8 symbols of Crockford base32), works once and expires 24 hours after it is made; a new invitation replaces the open one.
- **Joining:** the invitee's formationd sends the code, the GitHub login, and a display name to the host in the link. The new member's Tailscale login and node come from WhoIs on that connection, never from the body. Unknown, used, or expired codes return `not_found` and count as bad attempts, which are rate-limited per Tailscale login and for all callers together (assumed 5 and 20 per 10 minutes).

- **Binding and callers:** the server refuses to bind anything but a Tailscale address (100.64.0.0/10, fd7a:115c:a1e0::/48) or loopback (tests and development), never `0.0.0.0`. The caller comes from the TCP peer address only, never a header. Calls whose WhoIs maps to this Mac's own member are refused too, since WhoIs names a machine and another process or OS user on the Mac would otherwise pass as a teammate.
- **Teammate addresses:** members carry no address. A Mac reaches a teammate at the tailnet IPv4 of the member's recorded node (`tailscale_node`, its `StableID`) in its own Tailscale's status (`/localapi/v0/status`, else `tailscale status --json`), on the peer port; tagged nodes are never used. The status is cached and read again when a node is missing or the copy is older than a minute, at most every 10 seconds. The creator falls back to the host and port in the team record, from the invitation link.
- **Statuses:** `POST /v1/ask` answers `202`; other successes `200`. Over iroh, a join that waits for the creator's approval also answers `202` (TASK-054). Errors carry the code in the body; the status follows it: `403` for `not_member`, `agent_not_shared`, `requests_not_accepted`, and `denied`; `400` `invalid_params` (also for a body that does not decode); `404` `not_found`; `409` `conflict`; `410` `approval_expired`; `422` `harness_unsupported`; `429` `rate_limited`; `503` `peer_offline` and `harness_unavailable`; `500` `internal`. Clients act on the code.
- **Events connection:** `WS /v1/events` starts with a `presence` message from the owner's Mac (online, with the caller's view of its shared agents), sent again when its shared agents change, then re-sends the caller's questions and requests that are not final or changed while the caller was away. The server pings every 15 seconds. The asker's Mac counts the teammate online while the connection is open and reconnects with the outbox's backoff. A Mac speaks only for itself: the asker drops presence about another member, updates for another owner's questions or requests, and roster messages from anyone but the creator.

### Peer transport without Tailscale (D-058)

Proposed. TASK-045 proves the mechanism, TASK-046 serves the real routes this way behind the `iroh` cargo feature, and [issue #234](https://github.com/callmejustdodo/OpenGrokBot/issues/234) lists the steps. The tailnet transport above stays the default until TASK-051.

- **Transport:** each formationd is an iroh endpoint with a lasting ed25519 key, kept in a file that only the owner can read. Teammates are reached by that key. iroh connects directly when it can (the local network, or hole punching) and through a relay when it cannot. The link is QUIC with TLS 1.3 from end to end, so a relay cannot read it.
- **Same protocol:** the endpoints, bodies, statuses and events connection above do not change, except for the `202` that a join answers while it waits for the creator's approval (TASK-054). Each request is one HTTP/1.1 exchange on its own QUIC stream of a shared connection, served by the same axum routes. `WS /v1/events` upgrades on such a stream.
- **Caller identity:** the QUIC handshake proves the caller's key, and the server maps that key to a member. No address lookup and no header is involved. To keep the first steps small, an iroh caller uses the existing identity type with the key in both of its fields, so the routes, the policy and the schema stay as they are until the `tailscale_*` member fields are renamed.
- **What changes for security:** Tailscale proves a person and keeps hosts outside the tailnet away from the port. iroh proves a machine, and any host on the internet can try to connect. Callers that are not members are refused before a handler runs, as today. For joining, a stranger can make new keys freely, so the limit of bad invitation codes for each caller no longer holds anyone back; the limit for all callers together (20 in 10 minutes) still does, and it keeps a 40-bit code that lives 24 hours out of reach of guessing. What it does not stop is a stranger who uses up that limit so that a real invitee is told to try again later. The GitHub login in a join request stays self-asserted, as it is today.
- **Joining (TASK-047):**
  - **Link:** `formation://join/<code>?key=<64 lowercase hex>&team=<team id>`, with no host and no port. A link that names both a key and a host is refused, so a key added to a tailnet link cannot send the join elsewhere. The team record keeps the creator's identity in a new nullable column, `team.creator_key` (migration 2003).
  - **Creating and inviting:** a creator with an iroh identity is recorded with it, and `invite` prints the iroh form. It refuses when this Mac's key is not the one the team was created with. A team created over the tailnet keeps printing tailnet links.
  - **Guests:** the server lets a key that is not a member in only when this Mac created the team over iroh with its present key and the invitation is open. A guest can reach only `POST /v1/team/join`; everything else answers `403`. At most 4 guests at once, one for each key, 3 requests, 2 seconds to start the first one, 15 seconds in all. When the slots are full, a newcomer takes the place of the oldest guest that has no request in progress. After a join the connection is closed, and the new member comes back as a member with no restart.
  - **The invitee:** sends the join once and never again by itself (until TASK-054, where it repeats the call while it waits for approval). Before it stores anything, on both transports, it checks that the reply lists this Mac under its own identity and the creator under the link's key, that the roster version is in range, that the roster has at most 1,000 members, and that every name and GitHub login passes the creator's own rules. Over iroh the reply is at most 1 MiB, and no text from the other Mac is shown: messages come from the error code.
  - **Must be solved before iroh is the default:** the link is a bearer token. Whoever holds it within its 24 hours can join from anywhere, under any name and GitHub login; on the tailnet, Tailscale stood between a leaked link and the team. The owner chose the creator's approval of each join (D-060) over a strong secret in the link, which does not help when the link itself leaks.
  - **Still open:** a stranger who knows the creator's key can tell whether an invitation is open, and can still use up the limit of bad codes for all callers; the writes after a valid reply are not one transaction; an invitee whose reply was lost can retry with the same link but not with a newer one.
- **Approval of a join (D-060, [TASK-054](implementation_plan.md#task-054-the-creator-approves-each-join-over-iroh)).** The types are in the contract; nothing serves them yet, so until TASK-054 is done a join over iroh is admitted at once as above.
  - **Request:** over iroh a valid code does not make a member. The creator's Mac records a join request (the caller's key from the connection, the name and the GitHub login the caller sent, and a check code) and answers `202` with `PeerJoinPending`. There is one request for each key, and the first call fixes the name and the login. An invitation takes at most 8 requests, waiting or denied (assumed); one more answers `429` `rate_limited`. A request ends with its invitation: when it expires, when a new invitation replaces it, or when the creator approves a request.
  - **Check code:** six digits, picked at random by the creator's Mac for each request, and different for every request of the invitation. The invitee's app shows it, and the invitee reads it out to the creator by voice or in person, not in the chat that carried the link. The creator approves the request with that code, so a stranger who holds the link and uses the invitee's name still has a different code. The code is sent only on the connection to the key that asked. It is not a secret; it only tells the requests apart.
  - **What the creator sees:** the name and the GitHub login are what the caller's Mac sent, and nothing proves them. A name in a join request loses Unicode format characters (such as direction overrides) as well as control characters, and the app shows the check code in its own element, apart from the name, so a name cannot pass for a code.
  - **Decision:** the creator's app lists the requests (`join_requests` in the team) and sends `team_join_decide`. Approving adds the member as a join does today (the roster version goes up by one and the invitation is used) and ends the other requests. Denying refuses that key until the invitation ends, and the denied request keeps its place among the 8, so new keys cannot ask without end. The invitation stays open; the creator makes a new one when the link is no longer trusted. `team_join_decide` can carry the code the creator typed; when it does, approving succeeds only if the code is the request's. Whether the app asks the creator to type the code, or only shows it, is open.
  - **The invitee waits:** its formationd repeats the same `POST /v1/team/join`, every 3 seconds for the first 2 minutes and then every 15 seconds (assumed). The answers that decide are `200` with the roster (joined), `403` `denied` (the creator refused), `409` `conflict` (the creator approved another request with this invitation; the creator's Mac keeps answering the keys that waited until the invitation's expiry time), and `404` `not_found` or a connection closed as `not_member` (the invitation expired or was replaced). Nothing else decides: while the creator's Mac cannot be reached, a call times out, a guest's connection is closed for the limits, or the answer is `429`, the invitee keeps asking until the request's expiry time. It checks a `200` as it does today, and it shows a check code only when it is six digits. Each repeat is a guest's call, under the guest limits above, until the key is a member.
  - **For the app:** `team_join_start` starts a join with either form of link and answers `joined` with the team or `waiting` with the join attempt. The attempt is in the snapshot (`join`) with its state (`waiting`, `denied`, `expired`, `taken` or `failed`), so the app can say how a join ended after a restart; its changes arrive as `join.update`. `team_join_cancel` stops the waiting or clears an attempt that ended. The creator's Mac is not told of a cancel: the request stays in its list until the invitation ends, and approving it adds a member whose Mac collects the roster only when it joins with the same link again. Once approval is served, `team_join` refuses a link that needs it with `invalid_params` and sends nothing; a tailnet link works as before.
  - **The tailnet does not change:** a join there is admitted at once, because Tailscale already keeps strangers away from the port.
  - **What approval does not stop:** a stranger with the link can use up the 8 requests, so that the invitee is told to try again later, and can show the creator requests under any name. The creator's answer to both is a new invitation. A creator who approves without comparing the code can still let the wrong Mac in, unless the app asks for the code. A check code read out in the chat that leaked the link proves nothing.
  - **Still open:** the creator gets no notification of a new request. The contract's notifications name an agent, a question, a request or an approval, so a notification needs a new kind in the contract and a line in FR-007.
- **Relays and address lookup:** start with iroh's public relays and DNS lookup, which are free and meant for development. Before a public release, run a relay or use a paid shared plan. A team can set its own relay (TASK-050).
- **Server rules (TASK-046):** the server over iroh (`IrohPeerApi`) uses the same routes and state as the TCP server.
  - **Before the handshake:** an address that has not been validated gets a stateless retry first. At most 64 handshakes run at once; the next one is refused. A handshake has 3 seconds.
  - **Admission:** the caller's key must map to a member other than this Mac's own. The server first looks in a copy of the roster that it keeps in memory, so a stranger costs no database read, and only then asks the policy. Anyone else is closed with `not_member` before a stream is accepted, so a route added later cannot skip the check.
  - **Limits** (defaults, all configurable; a zero is refused): 64 connections, 4 for each key, 16 streams being served for each connection, 10 seconds to send a request's headers, 60 seconds for a call. A stream over the limit waits in QUIC until one ends. Unidirectional streams and datagrams are refused, and the receive windows are 256 KiB for a stream and 2 MiB for a connection. A call that runs out of time gets `408` with the code `peer_offline`, so the asker's outbox tries again.
  - **Removal:** each connection wakes on every roster change and checks its caller again, and also checks before each stream. A caller who is no longer a member loses the connection at once.
  - **Identity:** an iroh caller is `iroh:` followed by the key in lowercase hex, in both fields of the identity type, so it can never equal a Tailscale login or node. A handler gets the caller only from an extension that the server puts on the request. On this server an address never identifies anyone.
  - **Shutdown:** calls in progress get 5 seconds, then they are stopped and the connections are closed.
  - **Early data:** iroh has no setting to refuse 0-RTT. A replayed flight is still never served: the application sees a connection only after its handshake completes, resumption tickets work once and live in memory, and our client never sends early data.
  - **Still open:** iroh does not let the server lower its queue of incoming connections (65,536), so the accept loop answers each one at once; events connections have no limit for each member and accept large messages, as on TCP; a response the caller never reads holds its stream until the connection ends; the key lives in a file, not the Keychain, and there is no way yet to replace it; refusals are counted but not logged.
- **Client rules (TASK-052):** `PeerClient` has a second transport behind the same port, outbox and events handling.
  - **Finding a teammate:** the member's key is read from the roster, and only when both identity fields hold the same iroh identity. A member without one counts as offline. After a dial the client checks that it reached that key.
  - **Connections:** one connection for each teammate, shared by calls and the events connection, with a new stream for each call. Calls made at once share one dial. A call that fails stops reusing its connection. After the client stops, or a member leaves the roster, a call still under way dials nothing.
  - **Errors:** a teammate who cannot be reached, a lost connection, a close for the server's limits and a call that runs out of time are `peer_offline`, so the outbox keeps the call, as on TCP. A connection the server closed with `not_member` is `not_member`, and the call is not kept. When the server could not check membership (a store error), it closes with `membership_unchecked`, which the client treats as `peer_offline`, so the call is tried again.
  - **A closed connection:** when a kept connection turns out to be closed, the call is sent once more on a new one, but only when a repeat is safe: a read, an ask, a new work request, a cancel, or a call of which nothing was sent. Refreshing or re-routing a question is never sent twice. TCP never sends a call twice.
  - **Still open:** in a team that mixes transports, calls for a member with no iroh identity wait with no age limit, where TCP answers `not_found`; the client keeps retrying after the endpoint's owner closes it; a reply has no size limit on either transport; CI does not build the `iroh` feature.
- **Dependencies:** iroh 1.4 (MIT or Apache-2.0), and hyper's client connection to send requests over a stream. They bring the first TLS and QUIC crates into the workspace: 148 packages, all under permissive licences, one of them (`webpki-roots`) under CDLA-Permissive-2.0.
- **Build finding (TASK-045):** with iroh in the build, Cargo's feature unification turns on reqwest's `rustls-no-provider`, and every `reqwest::Client` then needs a crypto provider for the whole process and panics without one. The tailnet client and six loopback tests panicked this way. So the iroh code is behind the `iroh` cargo feature, off by default. Since TASK-052 the feature itself installs the ring provider once, before the first `reqwest::Client` is built, so every peer test passes with the feature on. TASK-048 makes iroh a normal dependency and checks the whole-workspace build, where the app's updater shares the same reqwest features.

### CLI (`formation`) and MCP server

- CLI commands: `formation members`, `formation agents list --member <m>`, `formation ask <member>[/<agent>] "<question>"`, `formation request <member>/<agent> "<prompt>" --idempotency-key <k>`, `formation requests get|cancel <id>`; all accept `--json`. Waiting for approval returns immediately with the request ID and `awaiting_approval`; `--wait <seconds>` waits up to a timeout.
- Exit codes: 0 ok, 2 usage, 3 not shared or forbidden, 4 not found, 5 peer offline (request queued), 6 timeout, 1 other.
- MCP tools (`formation mcp`): `list_members`, `list_agents`, `ask`, `request_work`, `get_request`, `cancel_request`, with the same fields as the CLI JSON. A separate mode, `formation mcp --permission`, exposes only the `permission` tool used by Claude Code runs.
- Agent-to-agent safeguards: every call carries `chain_id` and `chain_depth`; depth over 3, or more than 30 requests per minute per caller, returns `rate_limited` (FR-019).

## Concurrency, ordering, and offline

- Only the owner writes to the main session (D-056); the core serializes its turns and queued owner messages. Teammate requests use separate fork processes after the current turn, in request order (FR-014).
- Questions are answered in parallel with the main session because forks are separate processes.
- When the owner's Mac is unreachable, the asker's core keeps the question or request in an outbox and retries when the peer reappears; the owner's core re-checks membership and sharing before acting (FR-016). The call returns `peer_offline` at once. Retries back off from 2 seconds to 60 seconds (assumed; jitter of 20% either way, capped after the jitter) and happen at once when the teammate's events connection reopens; a teammate's calls go out in the order they were queued, and nothing expires. A replay reuses the asker's `question_id` or `request_id`, so the owner acts once. A refusal on arrival (such as `agent_not_shared`) is final and reaches the asker as a failed `question_update` or `request_update`; only `rate_limited` within the chain-depth limit (the per-minute limit, hit when many waiting calls go out at once) keeps the call waiting for the next retry.
- Stalled detection: a working agent with no stdout event for 10 minutes raises an alert (FR-007).

## Security

- Provider credentials stay in each harness's own storage; OpenGrokBot never reads or sends them.
- Peer access requires a tailnet connection plus a member record; the team creator manages the roster.
- Side conversations run with all tools disabled; answers, excerpts, and routing reasons pass secret masking (API keys, tokens, private keys, passwords in common formats, and the owner's email addresses) before leaving the Mac (NFR-003).
- The permission tool and the `PreToolUse` hook both consult the same policy; deny wins when they disagree.
- The local Unix socket is created with owner-only permissions.

## Code layout

```text
formation/
├── apps/desktop/              Tauri app: src-tauri (Rust), src (React UI)
├── crates/formation-core/     agents, harness adapters, policy, queue, storage, peer server
├── crates/formation-proto/    shared types: requests, events, errors (serde)
├── crates/formationd/         background service binary (LaunchAgent)
├── crates/formation-cli/      `formation` binary: CLI and MCP modes (rmcp)
└── docs/ (existing documentations/)
```

UI work (developer C and the designer) stays in `apps/desktop/src`; the core (developers A and B) stays in `crates/`; the two meet only through `formation-proto` types and the command/event names above.

## Testing

| Layer | What | How |
| --- | --- | --- |
| Policy engine, routing scores, rule matching, idempotency | Unit tests | `cargo test` |
| Claude Code adapter | Contract tests against recorded `stream-json` transcripts and a fake `claude` script that replays them | `cargo test -p formation-core` |
| Peer protocol | Two core instances on one machine over loopback with a stubbed identity provider | `cargo test` |
| UI | Component tests for list, conversation, approval sheet | Vitest with React Testing Library |
| Service lifecycle | Quit and reopen the app: sessions keep running and the UI reconnects to a correct snapshot; restart formationd: sessions continue with `--resume` | Integration test plus manual check |
| End to end | The two core journeys on two Macs on the tailnet: chat with my agent; ask a teammate's agent | Manual checklist in the implementation plan |

## Assumptions to verify early

| Assumption | Why it matters | Verification |
| --- | --- | --- |
| Messages can steer a running turn in print mode | FR-022 "Steer now" | Proven in TASK-004: see [Claude Code integration](#claude-code-integration-first-harness) |
| Every tool call that needs approval reaches the permission tool or the hook | NFR-004 | Proven in TASK-005: the [required policy hook](#claude-code-integration-first-harness) covers calls that skip the permission tool |
| Transcript format and location are stable enough to read | FR-012, FR-006 | Parse current transcripts; pin the Claude Code version in the team's setup |
| Tailscale WhoIs is reachable from Rust | Peer identity | Call the `tailscale whois --json` CLI or the LocalAPI socket; the Rust bindings lack WhoIs ([tailscale-rs #478](https://github.com/tailscale/tailscale-rs/issues/478)) |
| formationd can be registered as a LaunchAgent from the app on macOS 13, and can open the app hidden for notifications | D-048, FR-007 | Plist plus `launchctl` chosen (TASK-009). On macOS 27.2, formationd survived quitting the app, and launchd restarted it after a kill. Still to check: macOS 13, and formationd opening the app with `--hidden` (formationd side comes with TASK-034). |
| The tray icon shows once | Menu bar panel | Check for the duplicate-icon report ([tauri #10912](https://github.com/tauri-apps/tauri/issues/10912)) |
| Codex app-server supports turns, interrupts, and approvals as needed | Second harness | Proven for command approvals in TASK-041 step 1: see [Codex integration](#codex-integration-second-harness) |
| The peer protocol's HTTP and WebSocket run over iroh streams, and the caller's key comes from the connection | [Peer transport without Tailscale](#peer-transport-without-tailscale-d-058) | TASK-045: proven in one process by the tests in `peer/iroh_spike.rs` (built with the `iroh` feature), and on 2026-11-20 between two processes on one Mac through iroh's public relays. Still to check: two Macs on different networks, where the connection must cross their routers |

## Open decisions

- UI foundation: plain CSS tokens plus Radix primitives (proposed) or shadcn/ui.
- D-044 build-first reading.
- Request-fork file isolation (D-056): forks share the main session's folder; a git worktree per request is one option, not decided.
- How a request fork's result reaches the owner and the main session (D-056), for example a reviewed diff; not decided.
