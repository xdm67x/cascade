"""Sandboxed workspace tools available to Cascade agents.

Every path is resolved and checked against the workspace root; writes outside the
root, into ``.git`` or huge payloads are refused.  Shell commands run inside the
workspace with a timeout and a small blocklist for obviously destructive or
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

IGNORED_DIRS = {
    ".git",
    ".hg",
    ".svn",
    ".venv",
    "venv",
    "env",
    "node_modules",
    "__pycache__",
    ".mypy_cache",
    ".pytest_cache",
    ".ruff_cache",
    ".next",
    ".nuxt",
    ".turbo",
    "dist",
    "build",
    "target",
    ".idea",
    ".vscode",
    ".DS_Store",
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

    def as_message(self) -> str:
        return self.output if self.ok else f"ERREUR: {self.output}"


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
            f"Intention brute : {self.intent.strip() or '(non fournie)'}",
            f"Workspace : {self.workspace}",
        ]
        if self.parents:
            lines.append("\nTickets parents terminés (contexte à réutiliser) :")
            for parent in self.parents:
                files = ", ".join(parent.get("changed_files") or []) or "aucun fichier"
                summary = (parent.get("summary") or "").strip() or "(pas de résumé)"
                lines.append(f"- {parent.get('code')} · {parent.get('title')} — fichiers : {files}")
                lines.append(f"  Résumé : {summary[:600]}")
        if self.spec.strip():
            lines.append("\nSpécification validée :\n" + self.spec.strip())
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
            raise ToolError(f"Chemin hors du workspace refusé : {raw}")
        if ".git" in resolved.relative_to(self.root).parts:
            raise ToolError("Accès au dossier .git interdit")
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
            return ToolOutcome(str(exc), ok=False)
        if not target.exists():
            return ToolOutcome(f"Dossier introuvable : {path}", ok=False)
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
                entries = sorted(directory.iterdir(), key=lambda item: (item.is_file(), item.name.lower()))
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
                else:
                    try:
                        size = entry.stat().st_size
                    except OSError:
                        size = 0
                    rows.append(f"{indent}{entry.name}  ({size} o)")
        walk(target)
        if not rows:
            return ToolOutcome(f"(vide) {self._relative(target)}")
        suffix = f"\n… {limit} entrées maximum atteintes" if len(rows) >= limit else ""
        return ToolOutcome(f"Arborescence de {self._relative(target)} :\n" + "\n".join(rows) + suffix)

    async def read_file(self, path: str, start: int = 1, end: int = 0) -> ToolOutcome:
        try:
            target = self._resolve(path)
        except ToolError as exc:
            return ToolOutcome(str(exc), ok=False)
        if not target.is_file():
            return ToolOutcome(f"Fichier introuvable : {path}", ok=False)
        try:
            raw = target.read_bytes()
        except OSError as exc:
            return ToolOutcome(f"Lecture impossible : {exc}", ok=False)
        if b"\x00" in raw[:2048]:
            return ToolOutcome(f"Fichier binaire non lisible : {path}", ok=False)
        if len(raw) > MAX_READ_BYTES:
            return ToolOutcome(
                f"Fichier trop volumineux ({len(raw)} octets, limite {MAX_READ_BYTES}). "
                "Utilisez start/end ou run_shell_command (head/tail).",
                ok=False,
            )
        text = raw.decode("utf-8", errors="replace")
        lines = text.splitlines()
        start = max(1, int(start or 1))
        end = int(end or 0)
        if end and end >= start:
            lines = lines[start - 1 : end]
            header = f"{path} (lignes {start}-{end} / {len(text.splitlines())})"
        else:
            header = f"{path} ({len(lines)} lignes)"
        body = "\n".join(f"{start + index:>4} | {line}" for index, line in enumerate(lines))
        return ToolOutcome(f"{header}\n{body}")

    async def write_file(self, path: str, content: str) -> ToolOutcome:
        try:
            target = self._resolve(path)
        except ToolError as exc:
            return ToolOutcome(str(exc), ok=False)
        payload = str(content)
        if len(payload.encode("utf-8")) > MAX_WRITE_BYTES:
            return ToolOutcome(f"Contenu trop volumineux (limite {MAX_WRITE_BYTES} octets)", ok=False)
        if target.is_dir():
            return ToolOutcome(f"{path} est un dossier", ok=False)
        existed = target.exists()
        try:
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_text(payload, encoding="utf-8")
        except OSError as exc:
            return ToolOutcome(f"Écriture impossible : {exc}", ok=False)
        rel = self._relative(target)
        if rel not in self.changed_files:
            self.changed_files.append(rel)
        action = "modifié" if existed else "créé"
        preview = payload if len(payload) <= 600 else payload[:600] + "\n…"
        return ToolOutcome(f"Fichier {action} : {rel} ({len(payload)} caractères)\n{preview}", changed_files=[rel])

    async def run_shell_command(self, command: str) -> ToolOutcome:
        if not self.allow_shell:
            return ToolOutcome("Exécution shell désactivée", ok=False)
        command = str(command or "").strip()
        if not command:
            return ToolOutcome("Commande vide", ok=False)
        for pattern in DANGEROUS_PATTERNS:
            if pattern.search(command):
                return ToolOutcome(f"Commande refusée par la politique de sécurité : {command}", ok=False)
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
                return ToolOutcome(f"Commande interrompue après {self.timeout}s : {command}", ok=False)
        except OSError as exc:
            return ToolOutcome(f"Impossible de lancer la commande : {exc}", ok=False)
        output = stdout.decode("utf-8", errors="replace") if stdout else ""
        if len(output) > MAX_OUTPUT_CHARS:
            output = output[:MAX_OUTPUT_CHARS] + f"\n… sortie tronquée ({len(output)} caractères)"
        code = process.returncode or 0
        return ToolOutcome(f"$ {command}\n[code {code}]\n{output or '(aucune sortie)'}", ok=code == 0)

    async def file_tree(self, max_entries: int = 120) -> str:
        outcome = await self.list_files(".", depth=3, limit=max_entries)
        return outcome.output

    async def dispatch(self, name: str, arguments: str | dict[str, Any]) -> ToolOutcome:
        if isinstance(arguments, str):
            try:
                parsed = json.loads(arguments or "{}")
            except json.JSONDecodeError:
                return ToolOutcome(f"Arguments JSON invalides : {arguments[:200]}", ok=False)
        else:
            parsed = arguments
        if not isinstance(parsed, dict):
            return ToolOutcome("Les arguments doivent être un objet JSON", ok=False)
        handlers = {
            "list_files": self.list_files,
            "read_file": self.read_file,
            "write_file": self.write_file,
            "run_shell_command": self.run_shell_command,
        }
        handler = handlers.get(name)
        if handler is None:
            return ToolOutcome(f"Outil inconnu : {name}", ok=False)
        try:
            return await handler(**parsed)
        except TypeError as exc:
            return ToolOutcome(f"Arguments invalides pour {name} : {exc}", ok=False)
        except ToolError as exc:
            return ToolOutcome(str(exc), ok=False)


TOOL_SCHEMAS: list[dict[str, Any]] = [
    {
        "type": "function",
        "function": {
            "name": "list_files",
            "description": "Liste l'arborescence du workspace (dossiers et fichiers, taille indicative).",
            "parameters": {
                "type": "object",
                "properties": {
                    "path": {"type": "string", "description": "Chemin relatif au workspace", "default": "."},
                    "depth": {"type": "integer", "description": "Profondeur maximale (1-6)", "default": 3},
                    "limit": {"type": "integer", "description": "Nombre maximum d'entrées", "default": 250},
                },
            },
        },
    },
    {
        "type": "function",
        "function": {
            "name": "read_file",
            "description": "Lit un fichier texte du workspace, avec numéros de ligne.",
            "parameters": {
                "type": "object",
                "properties": {
                    "path": {"type": "string", "description": "Chemin relatif du fichier"},
                    "start": {"type": "integer", "description": "Première ligne (1-indexée)", "default": 1},
                    "end": {"type": "integer", "description": "Dernière ligne (0 = fin du fichier)", "default": 0},
                },
                "required": ["path"],
            },
        },
    },
    {
        "type": "function",
        "function": {
            "name": "write_file",
            "description": "Crée ou remplace un fichier du workspace avec le contenu complet fourni.",
            "parameters": {
                "type": "object",
                "properties": {
                    "path": {"type": "string", "description": "Chemin relatif du fichier"},
                    "content": {"type": "string", "description": "Contenu complet du fichier"},
                },
                "required": ["path", "content"],
            },
        },
    },
    {
        "type": "function",
        "function": {
            "name": "run_shell_command",
            "description": "Exécute une commande shell dans le workspace (tests, build, grep…). Retourne la sortie.",
            "parameters": {
                "type": "object",
                "properties": {
                    "command": {"type": "string", "description": "Commande à exécuter"},
                },
                "required": ["command"],
            },
        },
    },
]
