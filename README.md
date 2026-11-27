<img src="assets/cascade.svg" width="72" align="right" alt="Cascade">

# Cascade

Local agentic development environment: a Kanban board where a **feature brief** is handed to an
**orchestrator agent**, which splits it into clearly separated, dependency-linked tickets in the
backlog. Tickets are then executed by an installed coding-agent harness (Claude Code, Hermes, Pi,
OpenCode or a custom command), each one in its own git worktree on its own `cascade/<ticket>`
branch, so parallel agents never step on each other.

Native desktop UI in **Rust + [GPUI](https://gpui.rs)** (the Zed UI framework) through
[GPUI Kit](https://gpui-kit.com).

---

## Getting started

Prerequisite: a Rust toolchain (`rustup`) and, on macOS, the Command Line Tools. GPUI builds
without the full Xcode toolchain thanks to the `runtime_shaders` feature.

```bash
cargo run -p cascade-app        # open the 1440×900 desktop window
```

Useful variants:

```bash
cargo test --workspace                     # core engine + i18n + end-to-end flows
cargo clippy --workspace --all-targets -- -D warnings
bacon                                      # type-check on every save
bacon run                                  # build + relaunch the app on every save (hot reload)
CASCADE_NO_SEED=1 cargo run -p cascade-app        # start with an empty board
```

Data lives in `~/.cascade/`:

- `config.json` — language, harness (or custom command), per-phase models, execution policy, active project (chmod 600)
- `cascade.db` — projects, tickets, dependencies, execution logs
- `worktrees/<project-key>/<ticket>/` — one git checkout per ticket

`CASCADE_HOME=/other/folder` isolates this data (tests, profiles).

`config.json` stays compatible in both directions: every key is `#[serde(default)]`, so a
file written by an older build (no `harness`, no `agent_models`) still loads. Per-phase
models are optional overrides of the harness default:

```json
"harness": "claude",
"agent_models": { "planning": "", "architecture": "opus", "implementation": "sonnet", "review": "haiku" }
```

An absent, empty or whitespace-only entry means "use the default model of the harness".
The slots map onto the phase roles (`Role::Orchestrator` → planning, `Role::Architect` →
architecture, `Role::Implementer` → implementation, `Role::Reviewer` → review); the values
are forwarded verbatim to the CLI (as `--model <value>`, or as `{model}` in a custom
command) and are never validated against any list: the models offered by Settings are a
shortcut, not a whitelist.

That whole path — persisted config → `model_for` → command line → real process — is pinned by
the integration suite `crates/cascade-core/tests/agent_models.rs`: it drives a `Custom` harness
running `echo`, so it proves the behaviour on a machine where no agent CLI is installed, and it
also checks that a phase without a model fails with its phase name instead of borrowing another
phase's model.

The **Settings** dialog edits these overrides directly: one editable field per phase
(Planning, Architecture, Implementation, Review), each with a narrow dropdown that offers
"Default model", the models **listed by the selected harness itself** — resolved through
`AppConfig::resolved_harness()` when the harness is `Auto` — and the values already typed for
the other phases (see [Model lists](#model-lists)). The list is a shortcut, not a constraint: any identifier can be typed, and
picking one never changes the harness. The kit's delegate-backed `Combobox` cannot hold a
free-text value, so a row is composed from `Input` + a `select_field` trigger + a
`DropdownMenu` of `PopupMenuItem`s — no new widget file. `MODEL_ROLES` in `forms.rs` is the
single ordered list shared by the rows, the reload and the save path.

On first launch, a demo project (`~/.cascade/demo-project`, a git repository created
automatically) and four linked tickets are created so you can try the flow immediately.

---

## Workflow

0. **Project selector** (header) — add a git repository (name, ticket prefix, folder,
   optional worktree root). The board and the flow are always scoped to the active project.
1. **+ Nouvelle tâche** — describe the feature intent (title optional, intent required). No
   column and no agent picker: the brief goes to the **orchestrator agent**.
2. The orchestrator explores the repository, then creates a small set of tickets **directly in
   the Backlog** — the only column where a ticket can appear — each with its own specification (context, plan, target files, acceptance
   criteria), separated by responsibility so two tickets never edit the same files. It also
   **links the dependencies** between them (design → implementation → tests, etc.).
   In Dry-Run the decomposition is deterministic (three linked tickets) so the product works
   offline; with a harness the plan is a strict JSON contract parsed and validated.
**Editing the specification.** The **Spec & links** tab of a ticket edits the spec with the
`MarkdownEditor` component, in three modes (FR: Aperçu / Édition / Markdown):

- **Edit** (default) renders each block as Markdown; clicking a block opens it as an input
  field. **Enter** validates the block and creates a new one (**Shift+Enter** inserts a line
  break), and the trash button removes a block.
- **Preview** is read-only with the full rendering (clickable links, tables, code blocks).
- **Markdown** shows the raw source in a plain text area.

The toolbar applies bold / italic / code / link to the selection, and heading / list / quote /
code block to the active block. **Save** writes exactly what the editor holds, including a block
still being edited. If the agent stores a new spec while the buffer is untouched, it replaces the
content silently; if the buffer has local edits, they are kept and a banner offers **Reload**.

The spec is still Markdown stored as is in `cascade.db` (`tickets.spec`): prompts and harnesses
are unchanged and an existing database opens without migration. Known limit: inside the block
being edited, the Markdown markers stay visible (GPUI exposes no rich-text input); the rendering
applies once the block is validated or shown in Preview.

3. **▶ Run flow** — the engine promotes the unblocked backlog tickets to **Architecture**,
   starts in parallel the `Architecture` tickets whose parents are all `Done`, re-evaluates the
   graph after each completion, and injects into children the summary and changed files of
   their parents. A blocked ticket stays in the backlog until its parents finish.
4. **Agent selection is autonomous**: it follows the ticket's column, never a user choice.
   - Backlog / Architecture → **Architect**
   - Running → **Implementer**
   - Review / Done → **Reviewer**
   The orchestrator role is only used for the planning step.
5. At execution time Cascade creates (or reuses) the **ticket worktree**: branch `cascade/<code>`
   under `~/.cascade/worktrees/<project-key>/<code>/`. A child ticket's branch is created
   **from its parent's branch**, so it inherits work already delivered upstream.

   **Deleting a ticket** removes its worktree (`git worktree remove --force`, then `prune`) on a
   background thread, so the window never freezes. A ticket **an agent is running cannot be
   deleted**: the drawer's trash icon is disabled and the core refuses too. If git refuses the
   removal, the deletion is **refused**, the ticket is kept and selected, and the error stays
   **visible in the drawer** (Spec tab) until you change selection, besides the toast. The
   `cascade/<code>` branch is **never deleted**, so committed work stays in the repository.
   Codes are `PREFIX-N` with `N` strictly increasing **per project**, persisted in the
   `ticket_sequences` table of `cascade.db`: a deleted `CASC-3` is never issued again, even
   after every ticket is deleted, and a project recreated with the same key keeps counting.
6. When the agent finishes, Cascade **commits** the worktree (`{code}: {title}` on
   `cascade/<code>`), pushes it when an `origin` remote exists and opens a **pull request**
   (`gh pr create`; an already-open PR for the branch is reused). Without `gh` or a remote it
   falls back to **local PR mode**: no URL, and the merge runs as `git merge --no-ff` in the
   project's default branch. The ticket moves to `Review`.
7. The **Reviewer** agent then reviews the PR diff (`merge-base(base_branch, head)..head`,
   truncated) and persists its verdict (`approved` / `changes_requested`) plus its notes in the
   Result tab.
8. `Auto-merge` ON + `APPROVED` → the PR is merged (squash through `gh`, local merge otherwise)
   and the ticket becomes `Done`. `CHANGES REQUESTED` — or an unreadable verdict, which defaults
   to changes requested — sends the ticket back to `Architecture` with its notes kept: the next
   run pushes more commits onto the same branch and the open PR is updated. `Auto-merge` OFF →
   the flow pauses in `Review` until **Merge PR & finish** (or **Send back to Architecture**).

Statuses: `Backlog → Architecture → Running → Review → Done`. There is **no specification
column**: the spec is written when the feature intent is explained, and the old `Ready` column
is now `Architecture` (its agent is the Architect). The dependency **graph view was removed**;
only the Kanban and the scheduling helpers remain.

**Tickets are only created in the Backlog**: the header **+ Nouvelle tâche**, the backlog `+`
button and the manual ticket form all file into it; the other columns have no creation control
(their `+` was removed).

Drag & drop between columns updates the status in the database — and the agent role with it, in
the same `UPDATE`. The drag shows a floating card under the pointer, highlights the hovered
column, opens a dashed drop slot where the ticket will land, and the card settles into its new
column with a short slide/fade. Running a ticket manually from its card uses the agent of the
column it sits in. The *Running* column is driven by the flow engine.

---

## Harnesses

Cascade delegates ticket execution to an existing coding-agent CLI instead of always running its
own tool loop:

| Harness       | Invocation (non-interactive)                                        |
| ------------- | ------------------------------------------------------------------- |
| Claude Code   | `claude -p "<prompt>" --output-format text [--model <model>]`       |
| Hermes Agent  | `hermes -z "<prompt>" [--yolo] [--model <model>]`                    |
| Pi            | `pi -p "<prompt>" --mode text --no-session [--model <model>]`        |
| OpenCode      | `opencode run [--model <model>] "<prompt>"` (flag before the prompt) |
| Custom        | the command in Settings, `{prompt}` and `{model}` substituted        |

The optional `--model` comes from the **phase** of the run: the planner passes
`Role::Orchestrator` (planning), each agent its own role (architecture,
implementation, review). A phase without a model produces exactly the command
line shown above, and a whitespace-only value counts as no model.

There is **no built-in LLM loop**: Cascade always delegates to an installed agent. When the
configured harness is missing (or `Auto` finds none), the app switches to a deterministic
**Dry-Run** simulation so the board stays usable.

`Auto` (default) picks the first harness found on `PATH` in the order Claude Code, OpenCode, Pi,
Hermes. The prompt embeds the role system prompt and the ticket context (spec, parents, diff for
the Reviewer); stdout is streamed to the ticket console and `git status` determines the changed
files. Implementation and review runs are allowed to write; the **planning** run is read-only
(Claude Code is restricted to `Read,Glob,Grep`), so a bad plan cannot modify the main checkout.

⚙ **Settings** → **Language** → **Harness** (or a custom command). The external agent brings its
own model, credentials and tools: Cascade stores no API key.

### Model lists

Opening Settings (and changing the harness inside the dialog) asks the harness which models it
offers, on a background thread (`agents/model_catalog.rs`, 20 s timeout). **No prompt is ever
sent**: each mechanism only lists models, so it consumes no token. The CLI runs in a neutral
temporary directory with `CI=1` and `NO_COLOR=1`; its stdin is closed, then the process is
killed and reaped on every path.

| Harness       | How the list is obtained                                                                 | Id written in the field (`--model`) |
| ------------- | ---------------------------------------------------------------------------------------- | ----------------------------------- |
| Claude Code   | `claude -p --input-format stream-json --output-format stream-json --verbose`, one `initialize` control request on stdin; the `models` of the `control_response` (hook lines ignored, `default` skipped) | the model `value` (`opus`, `sonnet`, `claude-fable-5-2[1m]`…) |
| Hermes Agent  | `hermes acp` (JSON-RPC over stdio): `initialize`, then `session/new`; `result.models.availableModels` | `provider:model` (`openrouter:anthropic/claude-sonnet-5.5`): accepted by `hermes --model`, whose startup route splits a known provider before the colon |
| Pi            | `pi --list-models` (columns `provider model context max-out …`)                          | `provider/model`, the form `pi --model` documents (no `--provider` needed) |
| OpenCode      | `opencode models` (one `provider/model` per line)                                        | `provider/model`                    |
| Custom        | no list: free text                                                                       | whatever the command expects        |

The OpenCode parser is only covered by a fixture-based test: the CLI is not installed on the
development machine, so its live behaviour is unverified.

- **Fallback**: a missing binary, a timeout, an unreadable or empty answer never fails the
  dialog; it falls back to the static `Harness::model_suggestions` and the menu shows a
  disabled "List unavailable: <reason>" line.
- **Session cache**: each harness is queried once per session; the menu shows a disabled
  "Loading models…" line meanwhile. A result for a harness that is no longer selected only
  fills the cache.
- **Refresh**: the last menu item clears the cache of the harness and asks it again.
- Past 15 models, the text typed in the phase field narrows the menu (case-insensitive
  substring), and the menu scrolls. The value stays free text.

---

## Agent status

The **Agents** button of the header (terminal icon, with a badge counting the active runs of the
flow) opens a 420 px panel on the right edge; its close button or the header button hides it.
`CASCADE_DEBUG_VIEW=agents cargo run -p cascade-app` starts with the panel open. An open
ticket drawer is drawn above the panel and the modals above both; a closed panel is absent from
the element tree, so it never blocks a click.

- **Orchestrator card**: planning in progress, the flow message, the board counters, the
  done ratio (`done / total`) with a progress bar, and the task list (status, phase, number of
  changed files, a *blocked* badge while a parent is not `Done`).
- **Harness rows**: always the four slots Claude Code, Hermes, Pi and OpenCode, in that order.
  `installed` is `binary_on_path`, `selected` follows the configured harness (`Auto` resolved
  with the installed probe; a custom command owns no slot) and the number of active runs is shown.
- **One card per live run**: ticket, phase (`Role::phase_label_key()`), state (`Running`,
  `Reviewing`, `Finishing`, `Failed`), step counter, elapsed time (`mm:ss`), last message and
  changed files (the first eight, then « +N more »). Clicking a card opens the ticket drawer.
  While the process runs, the files come from a `git status` sampled every 400 ms
  (`HarnessTick`); once the ticket is persisted, from `ticket.changed_files`.
- **Dry-Run**: there is no process and therefore no `HarnessTick`, so the changed files of a
  live card stay empty; the persisted `ticket.changed_files` are still filled at the end.

The board is refreshed by the 350 ms poll, but `Orchestrator::agents` queries SQLite and probes
`PATH`, so it runs on the background executor, only while the panel is open, never two at a
time, and the result replaces the stored board (and repaints) only when it changed. `render`
only reads that stored `AgentBoard`: no database, filesystem or git access from the UI thread.
The formatting (duration, percentage from `done_ratio()`, file list split) lives in pure,
unit-tested functions of `agents_panel.rs`.

---

## Architecture

```text
crates/cascade-core/            UI-agnostic engine (no GPUI dependency)
  models.rs                     Status/Role/Project/Ticket/LogEntry/Stats
  markdown.rs                   Markdown block model, exact parsing and rewriting (no dependency)
  db.rs                         rusqlite, schema + migrations, seed
  dag.rs                        cycle detection, topological order, ready/blocked sets, waves
  worktrees.rs                  git worktree lifecycle (one checkout per ticket)
  pull_requests.rs              commit / push / PR creation, review diff, merge + local fallback
  config.rs                     ~/.cascade/config.json (language, harness, per-phase models, policy)
  i18n.rs + locales/*.yml       FR/EN catalogs embedded with include_str!
  agent_status.rs               progress vocabulary (AgentState, AgentBoard) + pure aggregations
  agents/
    harness.rs                  Claude Code / Hermes / Pi / OpenCode / custom runner
    model_catalog.rs            models listed by each harness (no prompt), static fallback
    planner.rs                  orchestrator: brief -> dependency-linked tickets (JSON)
    tools.rs                    ticket context + workspace tree for the Dry-Run
  orchestrator.rs               feature planning + thread-based flow: parallelism, live logs,
                                in-memory run tracking (phase, step, changed files)
crates/cascade-app/             GPUI desktop app
  main.rs                       window + dark theme
  app.rs                        shared state, header, polling, toasts, modals
  agents_panel.rs               « Agents » panel (orchestrator, harnesses, live runs) + pure formatting
  board.rs                      five columns, cards, drag & drop
  drawer.rs                     ticket & links, live console, result & files (overlay)
  markdown_editor.rs            WYSIWYG spec: Preview / Edit / Markdown modes (blocks)
  forms.rs                      new task / new ticket / new project / settings
                                (harness, editable per-phase model comboboxes, policy)
  widgets.rs                    design system (tokens, chips, buttons, fields)
assets/                         icon (SVG/PNG/ICNS)
packaging/Info.plist            bundle metadata
scripts/dev-run.sh              bacon runner (build + exec)
scripts/bundle_macos.sh         .app + DMG
bacon.toml                      check / test / clippy / run jobs
```

**No background task touches the UI.** Agent workers write to SQLite and to a small in-memory
progress overlay (`Orchestrator::runtime`); the view polls `db.signature()` plus the orchestrator
snapshot every 350 ms and reloads what changed. Two read APIs coexist on purpose: `snapshot()` is
the coarse flow state (`running`, `active`, `message`) that has always driven the header, while
`agents(project_id)` returns an `AgentBoard` — the four harness rows, one card per live ticket
(phase, step counter, last log preview, changed files) and the orchestrator progress. The overlay
is never persisted: a card is created by the worker that runs the ticket and removed by the same
worker on every exit path, so it lives exactly as long as the run (`stop_flow` included) and the
durable history stays in `run_logs` and `tickets`, with no schema change and no write transaction
per log line. The runtime mutex is cloned and released before any SQLite, `git` or `PATH` probe,
so a slow query can never block a worker.

**Ticket codes are monotone.** `next_ticket_number` (`db.rs`) allocates `KEY-N` from the
`ticket_sequences` table, keyed by the project **key** and deliberately not linked to
`projects` by a foreign key: deleting a project must not resurrect numbers whose
`cascade/<code>` branches still exist in git, so a project recreated with the same key keeps
counting where the old one stopped. The allocated number is
`max(persisted counter, highest code in use) + 1`, then bumped past any code that still exists:
a database written before the table existed is seeded from its own codes, and a hand-imported
gap is handled. Gaps are allowed (a failed `INSERT` burns its number); reuse never is.

**Deleting a ticket deletes its worktree first.** `Orchestrator::delete_ticket` is the single
entry point (the UI calls it from a background task). Under the `active` lock it refuses a
ticket with a live worker (`TicketDeleteError::Busy`), otherwise it reserves the id in
`deleting` *before releasing `active`*; `launch` (hence `run_ticket` and the flow loop) checks
`deleting` while holding `active`, so a worker can never start on a ticket being deleted
(`run_ticket` answers `flow.ticket_busy`). Lock order is always `active` then `deleting`, and a
RAII guard releases the reservation on every path. It then calls `Database::delete_ticket`,
which calls `worktrees::remove_ticket_worktree` before touching any row, without holding the
database mutex (a `git worktree remove` must not freeze the poller; the worktree lock
serialises it against `ensure_worktree`) and returns whether a checkout was really removed
(`TicketDeletion::worktree_removed`, used to pick the toast). A git refusal returns
`TicketDeleteError::Failed` with a `DbError` built from the `error.ticket_delete_worktree`
catalog entry and leaves the ticket, its dependencies and its logs intact; the UI keeps the
ticket selected, shows the message in a toast and in a persistent note of the drawer, and the
user can retry. The `cascade/<code>` branch always survives, and a ticket without a resolvable
project is removed from the database only.

**Translations** live in `crates/cascade-core/locales/{en,fr}.yml` (flat `key: text` maps,
`{placeholders}` allowed). They are parsed once, at first use, from the bytes embedded in the
binary. Both catalogs must define the same keys (tested).

**Phases.** The four phases of a flow are named by the `phase.*` keys, reached through
`Role::phase_label_key()` (Orchestrator → Planning, Architect → Architecture, Implementer →
Implementation, Reviewer → Review). `Role::as_str()` stays the persisted identifier
(`orchestrator`, `implementer`, …): the UI and the harness errors only ever display the
translated phase label, so both surfaces name the same phase identically in FR and EN.

---

## Tests

```bash
cargo test --workspace
```

Covered: dependency algorithms (cycles, order, waves, ready/blocked sets), SQLite CRUD and
multi-project isolation (codes, stats, cross-project dependencies refused, legacy
`ready`/`spec`/`coder` migration), monotone ticket numbering (deleted codes never reissued,
seeding from existing codes, per-project independence), ticket deletion (worktree removal,
branch kept, foreign directory preserved, idempotence, refused git removal rolled back and
retried after `git worktree unlock`, refusal while an agent is active, reservation against
`run_ticket`, released on failure, in `tests/tickets.rs` and `orchestrator.rs`), project deletion (SQL cascade, active-project repointing,
worktree cleanup, flow tracking), per-ticket worktree creation/reuse, translations (catalog
parity, interpolation, status labels), agent tools sandboxing, the planner (JSON plan parsing,
forward dependencies refused, dry-run split and dependency links persisted as backlog tickets),
harness command construction and shell quoting, live harness ticks (elapsed time, line count,
files visible before the process exits, empty list on a failing `git status`), the per-phase model
menu of the Settings dialog (harness order, labels, cross-phase reuse, deduplication, no
self-suggestion, filtering), the model catalog (parsers for the four harnesses on hand-written
fixtures; fake `sh` harnesses for valid, unreadable, silent and oversized output; static
fallback), harness command construction (per-phase `--model` propagation and `{model}`
quoting) and shell quoting, dry-run agents, the pull request lifecycle (local merge, conflict abort,
truncated review diff, verdict parsing),
the in-memory agent board (a running ticket exposed with a growing step counter and its last log,
project scoping, no ghost card after success or `stop_flow`), the live status integration suite
(`tests/agent_status_flow.rs`: progress visible during a run then cleared, orchestrator counters
mirroring the board, per-project isolation, harness slots following the config, planning reported), the pure formatting of the agents panel (mm:ss, percentage, file list
split) and end-to-end dry-run flows asserting that tickets reach `Done` in their own worktrees with a reviewed and merged (simulated)
PR, plus the paused-review path finished by `merge_ticket_pr`.

The Markdown model is covered by `crates/cascade-core/tests/markdown.rs` (block splitting for
headings, lists, quotes, code and paragraphs, byte offsets, byte-for-byte round trip, block
insertion/removal and `toggle_inline`) and `tests/spec_storage.rs` (a spec that is not edited
comes back byte for byte, CRLF and trailing blank lines included, even after a block is
activated and validated unchanged).

---

## Building the macOS app

```bash
./scripts/bundle_macos.sh
open dist/Cascade.app
```

Outputs:

- `dist/Cascade.app` — self-contained bundle (`Contents/MacOS/Cascade`)
- `dist/Cascade-<version>-macos-arm64.dmg` — installer with the Applications shortcut
- `dist/SHA256SUMS.txt`

The bundle is ad-hoc signed, not notarized: on another Mac, right-click → **Open** the first
time (or `xattr -dr com.apple.quarantine Cascade.app`).

### Releases

`.github/workflows/release.yml` builds and publishes the bundle whenever a `v*` tag is pushed
to `main`. The tag must match the workspace `version` in `Cargo.toml`:

```bash
git tag v0.1.0 && git push origin v0.1.0
```

---

## Troubleshooting

- **No agent starts**: check that a project is selected and its folder exists (folder icon in
  the header), that the flow is not already running, and that the configured harness is on
  `PATH` and logged in (Settings → Harness). Without a harness the app runs in Dry-Run. A
  leftover `Running` ticket is sent back to `Architecture` at startup.
- **Orchestrator produced no ticket**: its console trail is attached to the first created
  ticket; when nothing is created, the header shows the parse/harness error. In Dry-Run the
  deterministic split always yields three tickets.
- **Worktree impossible**: the project must be a git repository with at least one commit.
  Create it through the project dialog (automatic initialisation) or with
  `git init && git commit --allow-empty`. In the meantime, the agent runs in the main
  repository with a warning in the console.
- **Reset**: delete `~/.cascade/cascade.db` (projects and tickets) and optionally
  `~/.cascade/worktrees/` — the config is kept.
- **Custom harness**: the command is run through `sh -c` with `{prompt}` and `{model}`
  replaced by shell-quoted values (one pass, so a prompt mentioning `{model}` is not
  expanded twice); an empty command is reported as `harness.no_command`. A template that
  uses `{model}` while the phase has no model is refused before execution
  (`harness.model_required`, with the translated phase name); a template without
  `{model}` simply ignores the configured model.
- **GPUI build error about `metal`**: make sure the `runtime_shaders` feature of the `gpui`
  crate is enabled (it is, via `gpui-kit`); otherwise the build needs a full Xcode install.