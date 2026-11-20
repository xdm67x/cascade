"""Sandboxed workspace tools available to Cascade agents.

Every path is resolved and checked against the workspace root: writes outside the
root, into ``.git`` or oversized payloads are refused. Shell commands run inside
the workspace with a timeout and a small blocklist of destructive or
privilege-escalating commands.
"""

from __future__ import annotations

import asyncio
import json
import os
import re
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

from i18n import t

IGNORED_DIRS = {
    ".git", ".hg", ".svn", ".venv", "venv", "env", "node_modules", "__pycache__",
    ".mypy_cache", ".pytest_cache", ".ruff_cache", ".next", ".nuxt", ".turbo",
    "dist", "build", "target", ".idea", ".vscode", ".DS_Store",
}

MAX_READ_BYTES = 160_000
MAX_WRITE_BYTES = 400_000
MAX_OUTPUT_CHARS = 12_000

DANGEROUS_PATTERNS: tuple[re.Pattern[str], ...] = (
    re.compile(r"\brm\s+(-[a-zA-Z]*\s+)*-[a-zA-Z]*[rf]", re.IGNORECASE),
    re.compile(r"\bsudo\b", re.IGNORECASE),
    re.compile(r"\b(mkfs|fdisk|parted)\b", re.IGNORECASE),
    re.compile(r"\bdd\s+if=", re.IGNORECASE),
    re.compile(r"\b(shutdown|reboot|halt)\b", re.IGNORECASE),
    re.compile(r":\s*\(\s*\)\s*\{"),
    re.compile(r"\bchmod\s+(-R\s+)?777\s+/", re.IGNORECASE),
    re.compile(r"(curl|wget)[^|]*\|\s*(sudo\s+)?(ba)?sh", re.IGNORECASE),
    re.compile(r">\s*/dev/[sh]d", re.IGNORECASE),
)


class ToolError(Exception):
    """Raised for user/agent facing tool failures."""


@dataclass
class ToolOutcome:
    output: str
    ok: bool = True
    changed_files: list[str] = field(default_factory=list)

    @classmethod
    def fail(cls, message: str) -> ToolOutcome:
        return cls(message, ok=False)


@dataclass
class AgentContext:
    """Everything an agent needs to work on one ticket."""

    ticket_id: int
    ticket_code: str
    title: str
    intent: str
    spec: str
    workspace: Path
    agent_role: str = "coder"
    parents: list[dict[str, Any]] = field(default_factory=list)
    changed_files: list[str] = field(default_factory=list)

    def prompt_block(self) -> str:
        lines = [
            f"Ticket {self.ticket_code} — {self.title}",
            t("tool.prompt_intent", intent=self.intent.strip() or t("tool.prompt_no_intent")),
            t("tool.prompt_workspace", path=self.workspace),
        ]
        if self.parents:
            lines.append(f"\n{t('tool.prompt_parents')}")
            for parent in self.parents:
                files = ", ".join(parent.get("changed_files") or []) or t(
                    "tool.prompt_parent_no_files"
                )
                summary = (parent.get("summary") or "").strip() or t("tool.prompt_no_summary")
                lines.append(
                    f"- {parent.get('code')} · {parent.get('title')} — "
                    + t("tool.prompt_parent_files", files=files)
                )
                lines.append(t("tool.prompt_parent_summary", summary=summary[:600]))
        if self.spec.strip():
            lines.append(f"\n{t('tool.prompt_spec')}\n{self.spec.strip()}")
        return "\n".join(lines)


class WorkspaceTools:
    """A small, async, workspace-scoped toolbox."""

    def __init__(self, root: Path | str, *, timeout: int = 120, allow_shell: bool = True) -> None:
        self.root = Path(root).expanduser().resolve()
        self.timeout = timeout
        self.allow_shell = allow_shell
        self.changed_files: list[str] = []

    # ------------------------------------------------------------------ #
    # Paths
    # ------------------------------------------------------------------ #

    def _resolve(self, relative: str | Path) -> Path:
        raw = str(relative or ".").strip() or "."
        candidate = Path(raw).expanduser()
        resolved = (candidate if candidate.is_absolute() else self.root / candidate).resolve()
        if resolved != self.root and self.root not in resolved.parents:
            raise ToolError(t("tool.err_outside", path=raw))
        if ".git" in resolved.relative_to(self.root).parts:
            raise ToolError(t("tool.err_git_dir"))
        return resolved

    def _relative(self, path: Path) -> str:
        rel = path.relative_to(self.root)
        return "." if str(rel) == "." else rel.as_posix()

    # ------------------------------------------------------------------ #
    # Tools
    # ------------------------------------------------------------------ #

    async def list_files(self, path: str = ".", depth: int = 3, limit: int = 250) -> ToolOutcome:
        try:
            target = self._resolve(path)
        except ToolError as exc:
            return ToolOutcome.fail(str(exc))
        if not target.exists():
            return ToolOutcome.fail(t("tool.err_dir_missing", path=path))
        if target.is_file():
            return ToolOutcome(self._relative(target))
        depth = max(1, min(int(depth or 3), 6))
        limit = max(10, min(int(limit or 250), 800))
        rows: list[str] = []
        base_depth = len(target.parts)

        def walk(directory: Path) -> None:
            if len(rows) >= limit:
                return
            try:
                entries = sorted(
                    directory.iterdir(), key=lambda item: (item.is_file(), item.name.lower())
                )
            except PermissionError:
                return
            for entry in entries:
                if len(rows) >= limit:
                    return
                if entry.name in IGNORED_DIRS:
                    continue
                level = len(entry.parts) - base_depth
                indent = "  " * (level - 1)
                if entry.is_dir():
                    rows.append(f"{indent}{entry.name}/")
                    if level < depth:
                        walk(entry)
                    continue
                try:
                    size = entry.stat().st_size
                except OSError:
                    size = 0
                rows.append(f"{indent}{entry.name}  ({size} B)")

        walk(target)
        if not rows:
            return ToolOutcome(t("tool.tree_empty", path=self._relative(target)))
        suffix = f"\n{t('tool.tree_limit', limit=limit)}" if len(rows) >= limit else ""
        return ToolOutcome(
            t("tool.tree", path=self._relative(target)) + "\n" + "\n".join(rows) + suffix
        )

    async def read_file(self, path: str, start: int = 1, end: int = 0) -> ToolOutcome:
        try:
            target = self._resolve(path)
        except ToolError as exc:
            return ToolOutcome.fail(str(exc))
        if not target.is_file():
            return ToolOutcome.fail(t("tool.err_file_missing", path=path))
        try:
            raw = target.read_bytes()
        except OSError as exc:
            return ToolOutcome.fail(t("tool.err_read", error=exc))
        if b"\x00" in raw[:2048]:
            return ToolOutcome.fail(t("tool.err_binary", path=path))
        if len(raw) > MAX_READ_BYTES:
            return ToolOutcome.fail(
                t("tool.err_too_large", size=len(raw), limit=MAX_READ_BYTES)
            )
        text = raw.decode("utf-8", errors="replace")
        all_lines = text.splitlines()
        start = max(1, int(start or 1))
        end = int(end or 0)
        if end and end >= start:
            lines = all_lines[start - 1 : end]
            header = t("tool.read_range", path=path, start=start, end=end, total=len(all_lines))
        else:
            lines = all_lines
            header = t("tool.read_lines", path=path, count=len(lines))
        body = "\n".join(f"{start + index:>4} | {line}" for index, line in enumerate(lines))
        return ToolOutcome(f"{header}\n{body}")

    async def write_file(self, path: str, content: str) -> ToolOutcome:
        try:
            target = self._resolve(path)
        except ToolError as exc:
            return ToolOutcome.fail(str(exc))
        payload = str(content)
        if len(payload.encode("utf-8")) > MAX_WRITE_BYTES:
            return ToolOutcome.fail(t("tool.err_write_large", limit=MAX_WRITE_BYTES))
        if target.is_dir():
            return ToolOutcome.fail(t("tool.err_is_dir", path=path))
        existed = target.exists()
        try:
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_text(payload, encoding="utf-8")
        except OSError as exc:
            return ToolOutcome.fail(t("tool.err_write", error=exc))
        rel = self._relative(target)
        if rel not in self.changed_files:
            self.changed_files.append(rel)
        key = "tool.file_modified" if existed else "tool.file_created"
        preview = payload if len(payload) <= 600 else payload[:600] + "\n…"
        return ToolOutcome(
            t(key, path=rel, size=len(payload)) + f"\n{preview}", changed_files=[rel]
        )

    async def run_shell_command(self, command: str) -> ToolOutcome:
        if not self.allow_shell:
            return ToolOutcome.fail(t("tool.err_shell_disabled"))
        command = str(command or "").strip()
        if not command:
            return ToolOutcome.fail(t("tool.err_empty_command"))
        for pattern in DANGEROUS_PATTERNS:
            if pattern.search(command):
                return ToolOutcome.fail(t("tool.err_blocked", command=command))
        try:
            process = await asyncio.create_subprocess_shell(
                command,
                cwd=str(self.root),
                stdout=asyncio.subprocess.PIPE,
                stderr=asyncio.subprocess.STDOUT,
                start_new_session=True,
            )
            try:
                stdout, _ = await asyncio.wait_for(process.communicate(), timeout=self.timeout)
            except TimeoutError:
                try:
                    os.killpg(os.getpgid(process.pid), 9)
                except (ProcessLookupError, PermissionError):
                    process.kill()
                await process.wait()
                return ToolOutcome.fail(
                    t("tool.err_timeout", seconds=self.timeout, command=command)
                )
        except OSError as exc:
            return ToolOutcome.fail(t("tool.err_spawn", error=exc))
        output = stdout.decode("utf-8", errors="replace") if stdout else ""
        if len(output) > MAX_OUTPUT_CHARS:
            output = output[:MAX_OUTPUT_CHARS] + f"\n{t('tool.truncated', size=len(output))}"
        code = process.returncode or 0
        body = t("tool.command_header", command=command, code=code)
        return ToolOutcome(f"{body}\n{output or t('tool.no_output')}", ok=code == 0)

    async def file_tree(self, max_entries: int = 120) -> str:
        return (await self.list_files(".", depth=3, limit=max_entries)).output

    async def dispatch(self, name: str, arguments: str | dict[str, Any]) -> ToolOutcome:
        parsed = arguments
        if isinstance(arguments, str):
            try:
                parsed = json.loads(arguments or "{}")
            except json.JSONDecodeError:
                return ToolOutcome.fail(t("tool.err_json", args=arguments[:200]))
        if not isinstance(parsed, dict):
            return ToolOutcome.fail(t("tool.err_not_object"))
        handlers = {
            "list_files": self.list_files,
            "read_file": self.read_file,
            "write_file": self.write_file,
            "run_shell_command": self.run_shell_command,
        }
        handler = handlers.get(name)
        if handler is None:
            return ToolOutcome.fail(t("tool.err_unknown", name=name))
        try:
            return await handler(**parsed)
        except TypeError as exc:
            return ToolOutcome.fail(t("tool.err_bad_args", name=name, error=exc))
        except ToolError as exc:
            return ToolOutcome.fail(str(exc))


TOOL_SCHEMAS: list[dict[str, Any]] = [
    {
        "type": "function",
        "function": {
            "name": "list_files",
            "description": "List the workspace tree (folders and files with an indicative size).",
            "parameters": {
                "type": "object",
                "properties": {
                    "path": {
                        "type": "string",
                        "description": "Path relative to the workspace",
                        "default": ".",
                    },
                    "depth": {
                        "type": "integer",
                        "description": "Maximum depth (1-6)",
                        "default": 3,
                    },
                    "limit": {
                        "type": "integer",
                        "description": "Maximum number of entries",
                        "default": 250,
                    },
                },
            },
        },
    },
    {
        "type": "function",
        "function": {
            "name": "read_file",
            "description": "Read a text file from the workspace with line numbers.",
            "parameters": {
                "type": "object",
                "properties": {
                    "path": {"type": "string", "description": "File path relative to the workspace"},
                    "start": {"type": "integer", "description": "First line (1-indexed)", "default": 1},
                    "end": {
                        "type": "integer",
                        "description": "Last line (0 = end of file)",
                        "default": 0,
                    },
                },
                "required": ["path"],
            },
        },
    },
    {
        "type": "function",
        "function": {
            "name": "write_file",
            "description": "Create or replace a workspace file with the full content provided.",
            "parameters": {
                "type": "object",
                "properties": {
                    "path": {"type": "string", "description": "File path relative to the workspace"},
                    "content": {"type": "string", "description": "Full file content"},
                },
                "required": ["path", "content"],
            },
        },
    },
    {
        "type": "function",
        "function": {
            "name": "run_shell_command",
            "description": "Run a shell command inside the workspace (tests, build, grep…). Returns the output.",
            "parameters": {
                "type": "object",
                "properties": {
                    "command": {"type": "string", "description": "Command to run"},
                },
                "required": ["command"],
            },
        },
    },
]
