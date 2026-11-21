<img src="assets/cascade.svg" width="72" align="right" alt="Cascade">

# Cascade

Local agentic development environment: a Kanban board (Linear/Zed style) where tickets are
specified, linked into a DAG, then executed in cascade by autonomous agents. Cascade manages
**multiple projects** (each one a git repository) and **every ticket runs in its own git
worktree**, on its own `cascade/<ticket>` branch, so parallel agents never step on each other.

Native desktop UI in **Rust + [GPUI](https://gpui.rs)** (the Zed UI framework) through
[GPUI Kit](https://gpui-kit.com) — same design and workflows as the original NiceGUI app, but
the binary opens instantly instead of extracting a 100 MB Python runtime.

---

## Getting started

Prerequisite: a Rust toolchain (`rustup`) and, on macOS, the Command Line Tools. GPUI builds
without the full Xcode toolchain thanks to the `runtime_shaders` feature.

```bash
cargo run -p cascade-app        # open the 1440×900 desktop window
```

Useful variants:

```bash
cargo test --workspace                     # core engine + i18n + full dry-run flow
cargo clippy --workspace --all-targets -- -D warnings
bacon                                      # type-check on every save
bacon run                                  # build + relaunch the app on every save (hot reload)
CASCADE_DEBUG_VIEW=dag cargo run -p cascade-app   # open the DAG view directly
CASCADE_NO_SEED=1 cargo run -p cascade-app        # start with an empty board
```

`bacon` uses `scripts/dev-run.sh`, which builds and then `exec`s the app so a save really
restarts *that* window instead of leaving the previous one alive.

Data lives in `~/.cascade/` and is shared with the previous Python build (same SQLite schema,
same timestamps):

- `config.json` — language, provider, model, API key, active project, options (chmod 600)
- `cascade.db` — projects, tickets, dependencies, execution logs
- `worktrees/<project-key>/<ticket>/` — one git checkout per ticket

`CASCADE_HOME=/other/folder` isolates this data (tests, profiles).

On first launch, a demo project (`~/.cascade/demo-project`, a git repository created
automatically) and four linked tickets are created so you can try the flow immediately.

---

## Workflow

0. **Project selector** (header) — add a git repository (name, ticket prefix, folder,
   optional worktree root). The board, the DAG and the flow are always scoped to the active
   project. The same menu can **delete the active project**: its tickets, dependencies and
   logs are removed from the database, and optionally its worktrees (the git repository is
   never modified and the `cascade/*` branches are kept, so no ticket work is lost).
1. **+ New ticket** — title, raw intent, target column. The agent type is derived from the
   column (Spec → Spec agent, Ready → Architect, Running → Coder, Review → Reviewer), so
   there is no agent picker. The ticket code uses the project prefix (`API-1`, `WEB-2`…).
2. Open the card → **✨ Generate Spec (Agent)**: the agent inspects the repository and writes
   Technical context / Implementation plan / Target files / Acceptance criteria.
3. Edit the spec, pick **dependencies** from the same project (cycles and cross-project links
   are refused), then **Validate & move to Ready**.
4. **▶ Run flow**: the engine sorts the DAG, starts in parallel the `Ready` tickets whose
   parents are all `Done`, re-evaluates the graph after each completion, and injects into
   children the summary and changed files of their parents.
5. At execution time Cascade creates (or reuses) the **ticket worktree**: branch `cascade/<code>`
   under `~/.cascade/worktrees/<project-key>/<code>/`. A child ticket's branch is created
   **from its parent's branch**, so it inherits work already delivered upstream.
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
   to changes requested — sends the ticket back to `Ready` with its notes kept: the next run
   pushes more commits onto the same branch and the open PR is updated. `Auto-merge` OFF → the
   flow pauses in `Review` until **Merge PR & finish** (or **Send back to Ready**) in the
   Result tab.

Statuses: `Backlog → Spec → Ready → Running → Review → Done`. `Review` now means "PR open,
review pass done, waiting for the merge decision". Two settings drive this: `auto_pr` opens a
PR after every implementation, `auto_validate` merges it automatically once the review is
approved (it no longer skips the review).

Stacked PRs are out of scope: the PR base is always the project's default branch, even when a
child branch was created from its parent's branch.

Drag & drop between columns updates the status in the database — and the agent role with it, in
the same `UPDATE`: dragging a ticket to *Ready* makes it executable by the Architect, to *Review*
by the Reviewer (the *Running* column is driven by the flow engine). Running a ticket manually
from its card uses the agent of the column it sits in: *Spec* runs the Spec agent, *Review* the
Reviewer (the dedicated **✨ Generate Spec** button remains the spec path).

### DAG view (native)

The dependency graph is laid out by [dagre](https://crates.io/crates/dagre) — the pure-Rust
port of dagre.js, i.e. the Sugiyama pipeline mermaid and d2 use — and painted by the GPUI
canvas: no Mermaid, no web view, no external `dot` binary.

- network-simplex ranking, barycentre crossing minimisation, Brandes-Köpf coordinates, and
  edge routing through waypoints (LR: every arrow points right);
- edges are painted on a background layer and docked on the card borders with arrowheads, so
  a line never crosses a frame; the connected edges light up when a card is hovered;
- pan with the mouse, zoom with the wheel (anchored on the pane centre) or the − / % / + bar,
  double-click (or the ⤢ button) to refit;
- bottlenecks (2+ downstream tickets) get a thicker accent border, cycles are reported in red,
  blocked tickets get a red status bar;
- the pane shrinks around small graphs, and the detail panel floats *above* the board instead
  of pushing it around;
- legend and execution waves below the canvas, click a card to open the ticket.

---

## Architecture

```text
crates/cascade-core/            UI-agnostic engine (no GPUI dependency)
  models.rs                     Status/Role/Project/Ticket/LogEntry/Stats
  db.rs                         rusqlite, SQLAlchemy-compatible schema, migrations, seed
  dag.rs                        topological sort, cycles, waves, critical path, dagre layout
  worktrees.rs                  git worktree lifecycle (one checkout per ticket)
  pull_requests.rs              commit / push / PR creation, review diff, merge + local fallback
  config.rs                     ~/.cascade/config.json (providers, models, policy)
  i18n.rs + locales/*.yml       FR/EN catalogs embedded with include_str!
  agents/                       sandboxed tools, dry-run agents, LLM tool-calling loop
  orchestrator.rs               thread-based flow: parallelism, re-evaluation, live logs
crates/cascade-app/             GPUI desktop app
  main.rs                       window + dark theme
  app.rs                        shared state, header, polling, toasts, modals
  board.rs                      six columns, cards, drag & drop
  dag_view.rs                   native canvas: routed edges, cards, pan/zoom, waves
  drawer.rs                     spec & links, live console, result & files (overlay)
  forms.rs                      new ticket / new project / settings
  widgets.rs                    design system (tokens, chips, buttons, fields)
assets/                         icon (SVG/PNG/ICNS)
packaging/Info.plist            bundle metadata
scripts/dev-run.sh              bacon runner (build + exec)
scripts/bundle_macos.sh         .app + DMG
bacon.toml                      check / test / clippy / run jobs
```

**No background task touches the UI.** Agent workers only write to SQLite; the view polls
`db.signature()` plus the orchestrator snapshot every 350 ms and reloads what changed. This
keeps the render loop independent from the agents and avoids cross-thread UI access.

**Translations** live in `crates/cascade-core/locales/{en,fr}.yml` (flat `key: text` maps,
`{placeholders}` allowed). They are parsed once, at first use, from the bytes embedded in the
binary — the app needs no data files to run. Both catalogs must define the same keys (tested).

---

## Agents and models

Dry-run is **enabled by default** until an API key is configured: no network call, no write to
the workspace, the agents simulate their reasoning, read the real workspace tree and produce
coherent specs and changed-file lists.

⚙ **Settings** → **Language** (French or English) → Provider (`OpenRouter`, `OpenAI`,
`Anthropic`, `Ollama`, custom) → model → API key (empty for local Ollama) → optionally
`API base`. Then turn **Dry-Run** off.

Agents then call the provider's chat API with tool-calling:

- `list_files`, `read_file`, `write_file`, `run_shell_command`
- paths confined to the workspace (no `..` escape, `.git` forbidden)
- shell with a timeout and a blocklist (`sudo`, `rm -rf`, `mkfs`, `dd if=`, `curl | sh`…)

OpenRouter/OpenAI/Ollama/custom go through the OpenAI-compatible endpoint; Anthropic uses the
Messages API.

---

## Tests

```bash
cargo test --workspace
```

Covered: DAG algorithms (cycles, order, waves, critical path, graph layout), SQLite CRUD and
multi-project isolation (codes, stats, cross-project dependencies refused), project deletion
(SQL cascade onto tickets/dependencies/logs, active-project repointing, worktree cleanup,
flow tracking), per-ticket worktree creation/reuse, translations (catalog parity,
interpolation, status labels), agent tools sandboxing (path escape, `.git`, blocklist),
dry-run spec/dev agents, the pull request lifecycle (commit without remote, local merge,
conflict abort, truncated review diff, verdict parsing) and end-to-end dry-run flows
asserting that tickets reach `Done` in their own worktrees with a reviewed and merged
(simulated) PR, plus the paused-review path finished by `merge_ticket_pr`.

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
  the header), and that the flow is not already running; a leftover `Running` ticket is sent
  back to `Ready` at startup.
- **Worktree impossible**: the project must be a git repository with at least one commit.
  Create it through the project dialog (automatic initialisation) or with
  `git init && git commit --allow-empty`. In the meantime, the agent runs in the main
  repository with a warning in the console.
- **Reset**: delete `~/.cascade/cascade.db` (projects and tickets) and optionally
  `~/.cascade/worktrees/` — the config is kept.
- **GPUI build error about `metal`**: make sure the `runtime_shaders` feature of the `gpui`
  crate is enabled (it is, via `gpui-kit`); otherwise the build needs a full Xcode install.
