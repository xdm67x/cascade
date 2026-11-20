<img src="assets/cascade.svg" width="72" align="right" alt="Cascade">

# Cascade

Local agentic development environment: a Kanban board (Linear/Zed style) where tickets are
specified, linked into a DAG, then executed in cascade by autonomous agents. Cascade manages
**multiple projects** (each one a git repository) and **every ticket runs in its own git
worktree**, on its own `cascade/<ticket>` branch, so parallel agents never step on each other.

Native desktop UI built with **NiceGUI + pywebview**, **SQLite (SQLAlchemy async)**
persistence, **asyncio** orchestration, LLMs through **litellm** (OpenRouter, OpenAI,
Anthropic, Ollama, any OpenAI-compatible endpoint).

---

## Getting started

Prerequisite: [`uv`](https://docs.astral.sh/uv/) (Python itself is managed by uv).

```bash
uv sync                 # install the environment (.venv) and dependencies
uv run main.py          # open the native 1440×900 desktop window
```

Useful modes:

```bash
uv run main.py --web --port 8080     # interface in the browser
uv run main.py --web --reload        # development: hot reload
uv run main.py --no-seed             # start with an empty board
uv run pytest                        # 22 tests (DAG, projects, worktrees, i18n, dry-run)
uv run ruff check .                  # lint
```

Data lives in `~/.cascade/`:

- `config.json` — language, provider, model, API key, active project, options (chmod 600)
- `cascade.db` — projects, tickets, dependencies, execution logs
- `worktrees/<project-key>/<ticket>/` — one git checkout per ticket (outside the repository)

`CASCADE_HOME=/other/folder` isolates this data (tests, profiles).

On first launch, a demo project (`~/.cascade/demo-project`, a git repository created
automatically) and four linked tickets are created so you can try the flow immediately.
Run with `--no-seed` to start without a project.

---

## Building the macOS app

`Cascade.spec` packages the whole app as a **single-file arm64 application bundle** with the
Cascade icon and name:

```bash
./scripts/build_macos.sh        # ~2 min, needs macOS on Apple silicon + uv
open dist/Cascade.app
```

Outputs:

- `dist/Cascade.app` — one self-contained executable at `dist/Cascade.app/Contents/MacOS/Cascade`
- `dist/Cascade-<version>-macos-arm64.dmg` — the installer attached to releases
  (drag Cascade onto the Applications shortcut)

The bundle is ad-hoc signed, not notarized: on another Mac, right-click → **Open** the first
time (or `xattr -dr com.apple.quarantine Cascade.app`) to clear Gatekeeper's quarantine.

The icon is generated from code, so the app icon, the SVG logo and the web favicon cannot
drift apart:

```bash
uv run --group build python scripts/make_icon.py   # assets/cascade.svg, favicon.svg, icon-256.png, Cascade.icns
```

### Releases

`.github/workflows/release.yml` builds and publishes the bundle whenever a `v*` tag is pushed
to `main`. The tag must match the `version` in `pyproject.toml`:

```bash
git tag v0.1.0 && git push origin v0.1.0
```

The release gets the DMG plus a `SHA256SUMS.txt`.

---

## Dry-Run mode

**Enabled by default** until an API key is configured (and forceable in ⚙ Settings).
No network call, no write to the workspace: the Spec/Coder agents simulate their reasoning,
actually read the workspace tree, produce coherent specs and changed-file lists, with async
delays so you can watch the flow.

The banner of every run reminds you of this in the agent console.

## Configuring a real model

⚙ **Settings** → **Language** (French or English) → Provider (`OpenRouter`, `OpenAI`,
`Anthropic`, `Ollama`, custom) → model → API key (empty for local Ollama) → optionally
`API base` (proxy, vLLM, LM Studio). Then turn **Dry-Run** off.

Changing the language saves the preference and reloads the interface; logs and generated
specs follow the selected language. The code is entirely in English, while user-facing text
goes through `i18n.py`.

Agents then use `litellm.acompletion` with tool-calling:

- `list_files`, `read_file`, `write_file`, `run_shell_command`
- paths confined to the workspace (no `..` escape, `.git` forbidden)
- shell with a timeout and a blocklist (`sudo`, `rm -rf`, `mkfs`, `dd if=`, `curl | sh`…)

---

## Workflow

0. **Project selector** (header) — add a git repository (name, ticket prefix, folder,
   optional worktree root). The board, the DAG and the flow are always scoped to the active
   project; the selector switches between projects instantly. Tickets created before the
   multi-project migration are attached to the old workspace automatically on first start.
1. **+ New ticket** — title, raw intent, target agent (`Spec`, `Architect`, `Coder`, `Reviewer`).
   The ticket belongs to the active project; its code uses the project prefix (`API-1`, `WEB-2`…).
2. Open the card → **✨ Generate Spec (Agent)**: the agent inspects the project repository and
   writes Technical context / Implementation plan / Target files / Acceptance criteria.
3. Edit the spec, pick **dependencies** from the same project (cycles and cross-project links
   are refused), then **Validate & move to Ready**.
4. **▶ Run flow**: the engine sorts the DAG, starts in parallel the `Ready` tickets whose
   parents are all `Done`, re-evaluates the graph after each completion, and injects into
   children the summary and changed files of their parents.
5. At execution time Cascade creates (or reuses) the **ticket worktree**: branch `cascade/<code>`
   under `~/.cascade/worktrees/<project-key>/<code>/` (or the root configured on the project).
   A child ticket's branch is created **from its parent's branch**, so it inherits work already
   delivered upstream. The agent works exclusively in that checkout; the path and branch are
   shown in the **Result** tab.
6. `Auto-validation` ON → `Done`; OFF → `Review` (the flow pauses until human validation in
   the **Result** tab).

Cascade does not merge automatically: each ticket's work stays on its `cascade/<code>` branch,
to be reviewed then merged (fast-forward is possible following the DAG order).

Drag & drop between columns updates the status in the database (the *Running* column is driven
by the flow engine). The **DAG graph** view (Mermaid) shows the execution order, bottlenecks
(2+ descendants) and flags cycles. The graph **pans with the mouse** (click and hold), **zooms
with the wheel** (or via the − / % / + bar), and refits on double-click or with the fit button.

---

## Architecture

```text
main.py                 NiceGUI entry point (native / web, --reload)
config.py               Pydantic-validated JSON config (~/.cascade/config.json)
i18n.py                 FR/EN catalogs + `t()` helper for all user-facing text
core/
  models.py             SQLAlchemy ORM + shared Pydantic DTOs (Project, Ticket, worktree)
  database.py           Async SQLite/aiosqlite, projects, CRUD, logs, migrations, seed
  dag_engine.py         Topological sort, cycles, waves, critical path, Mermaid
  worktrees.py          Git worktree lifecycle: create/reuse/clean up
  orchestrator.py       Asyncio flow: parallelism, re-evaluation, parent context
agents/
  tools.py              Sandboxed tools + tool-calling schemas
  base_agent.py         ReAct/LLM loop, streaming logs to the UI
  spec_agent.py         Repository exploration + spec writing
  dev_agent.py          Coder / Architect / Reviewer
ui/
  theme.py              Dark design system (tokens, CSS, components)
  desktop.py            macOS Dock icon / app name for native runs
  state.py              Shared UI ↔ DB state (projects, polling, mutations)
  header.py             Project selector/creation, Kanban/DAG switch, flow, settings
  kanban_board.py       6 columns + HTML5 drag & drop
  dag_view.py           Mermaid rendering + execution waves
  ticket_drawer.py      Spec & links, live console, result/worktree
tests/                  DAG, persistence, multi-project isolation, worktrees, i18n, dry-run
Cascade.spec            PyInstaller spec: single-file macOS app bundle
scripts/
  make_icon.py          Generates the icon set (SVG, PNG, .icns) from one geometry
  build_macos.sh        Build + ad-hoc sign the bundle, then package a DMG
```

**NiceGUI lifecycle.** No background task touches a UI element: agents only write to the
database, and a `ui.timer` (0.6 s) detects changes (`db.signature()`), updates the shared state
then refreshes `@ui.refreshable` blocks. Logs are pushed incrementally into `ui.log`. This avoids
`RuntimeError: The client ... has been deleted`.

---

## Tests

```bash
uv run pytest
```

Covered: cycle detection, topological order, waves, critical path, Mermaid sanitisation,
SQLite CRUD, multi-project isolation (codes, stats, cross-project dependencies refused),
per-ticket worktree creation/reuse, full dry-run flow with parent-context injection,
spec generation, adoption of an existing single-workspace database, and translation catalog
completeness and consistency.

## Troubleshooting

- **No native window**: `uv add pywebview` (already in the dependencies); on macOS the first
  launch may ask for automation permission.
- **No agent starts**: check that a project is selected and its folder exists (folder icon in
  the header), and that the flow is not already running; a leftover `Running` ticket is sent
  back to `Ready` at startup.
- **Worktree impossible**: the project must be a git repository with at least one commit.
  Create it through the project dialog (automatic initialisation) or with
  `git init && git commit --allow-empty`. In the meantime, the agent runs in the main
  repository with a warning in the console.
- **Reset**: delete `~/.cascade/cascade.db` (projects and tickets) and optionally
  `~/.cascade/worktrees/` — the config is kept.
