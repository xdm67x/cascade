"""Spec agent: explores the target repository and writes a structured Markdown spec."""

from __future__ import annotations

import datetime as dt
import re
from pathlib import Path

from i18n import language_name, t

from .base_agent import AgentResult, BaseAgent, DryRunMixin, shorten
from .tools import AgentContext

SPEC_SYSTEM_PROMPT = """You are Cascade's **Spec** agent, a senior product/technical engineer.
Your mission: turn a raw intent into a precise, realistic implementation
specification that a developer agent can execute directly.

Required method:
1. Explore the workspace with `list_files` (depth 3), then read key files
   (`README.md`, `pyproject.toml`, `package.json`, main entry point) with `read_file`.
2. Infer the stack, naming conventions and real integration points.
3. Write the spec in Markdown using the exact section titles given in the user message.

Constraints:
- Modify NO file (you only have list_files/read_file).
- Reference real workspace file paths when they exist.
- Be concrete: signatures, data structures, edge cases, expected tests.
- End with the complete spec, no surrounding commentary and no wrapping code fence.
"""


class SpecAgent(BaseAgent, DryRunMixin):
    role = "spec"
    label = "Agent Spec"
    system_prompt = SPEC_SYSTEM_PROMPT
    tool_names = ("list_files", "read_file")

    # ------------------------------------------------------------------ #
    # Real LLM mode
    # ------------------------------------------------------------------ #

    def _initial_prompt(self, context: AgentContext) -> str:
        sections = "\n".join(
            [
                f"# {context.title}",
                f"## {t('spec.context')}",
                f"## {t('spec.plan')}",
                f"## {t('spec.targets')}",
                f"## {t('spec.acceptance')}",
                "- [ ] ...",
            ]
        )
        return (
            context.prompt_block()
            + f"\n\nExplore the workspace, then produce the complete Markdown specification "
            f"in {language_name()} with exactly these sections:\n{sections}\n\n"
            "Answer with the spec only."
        )

    def _extract_summary(self, content: str) -> str:
        text = (content or "").strip()
        if text.startswith("```"):
            text = re.sub(r"^```[a-zA-Z]*\n", "", text)
            text = re.sub(r"\n```$", "", text).strip()
        return text

    # ------------------------------------------------------------------ #
    # Dry-run mode
    # ------------------------------------------------------------------ #

    async def _run_dry(self, context: AgentContext) -> AgentResult:
        root = context.workspace
        await self.emit("thinking", t("spec.dry_thinking", path=root))
        await self._beat(0.4)
        tree = await self.tools.file_tree(max_entries=90)
        await self.emit("tool", '→ list_files(".", depth=3)')
        await self.emit("tool", shorten(tree, 900))
        await self._beat(0.3)

        stack = self._detect_stack(root)
        await self.emit("thinking", t("spec.dry_stack", stack=stack))
        for candidate in ("README.md", "pyproject.toml", "package.json"):
            path = root / candidate
            if path.is_file():
                await self.emit("tool", t("spec.dry_reading", path=candidate))
                try:
                    head = path.read_text(encoding="utf-8", errors="replace")[:900]
                except OSError:
                    head = t("common.unknown")
                await self.emit("tool", shorten(head, 700))
                await self._beat(0.2)
                break

        files = self.target_files(context, root)
        spec = self._compose_spec(context, stack, files, tree)
        await self.emit("step", t("spec.dry_writing"))
        for key in ("context", "plan", "targets", "acceptance"):
            await self._beat(0.25)
            await self.emit("info", t("spec.dry_section", section=t(f"spec.{key}")))
        await self.emit("success", t("spec.dry_generated", count=len(spec)))
        return AgentResult(success=True, summary=spec)

    @staticmethod
    def _detect_stack(root: Path) -> str:
        markers = {
            "pyproject.toml": "Python (pyproject/uv)",
            "requirements.txt": "Python (pip)",
            "package.json": "JavaScript/TypeScript (Node)",
            "Cargo.toml": "Rust (Cargo)",
            "go.mod": "Go modules",
            "pom.xml": "Java (Maven)",
            "Gemfile": "Ruby",
        }
        found = [label for marker, label in markers.items() if (root / marker).exists()]
        if not found:
            suffixes = {path.suffix for path in root.glob("*.*") if path.is_file()}
            guess = {
                ".py": "Python",
                ".ts": "TypeScript",
                ".tsx": "React/TypeScript",
                ".rs": "Rust",
                ".go": "Go",
                ".js": "JavaScript",
            }
            found = [label for suffix, label in guess.items() if suffix in suffixes]
        return " + ".join(found) or t("spec.stack_unknown")

    @staticmethod
    def target_files(context: AgentContext, root: Path) -> list[tuple[str, str, str]]:
        """Return ``(path, action code, localized detail)`` target files.

        Action codes are language-independent: ``create``, ``modify`` or ``read``.
        """
        text = f"{context.title} {context.intent}".lower()
        existing = {
            path.relative_to(root).as_posix()
            for path in root.rglob("*")
            if path.is_file() and ".git" not in path.parts and "node_modules" not in path.parts
        }
        if any(
            word in text
            for word in (
                "test",
                "quality",
                "qualité",
                "qualite",
                "coverage",
                "couverture",
                "pytest",
            )
        ):
            candidates = [
                ("tests/test_integration.py", "create", "spec.target_test"),
                ("tests/conftest.py", "modify", "spec.target_conftest"),
                ("pyproject.toml", "modify", "spec.target_pyproject"),
            ]
        elif any(word in text for word in ("document", "doc", "readme", "documentation")):
            candidates = [
                ("docs/architecture.md", "create", "spec.target_docs"),
                ("README.md", "modify", "spec.target_readme"),
            ]
        elif any(
            word in text
            for word in (
                "metric",
                "métrique",
                "metrique",
                "prometheus",
                "observability",
                "observabilité",
                "observabilite",
                "endpoint /metrics",
            )
        ):
            candidates = [
                ("src/observability/metrics.py", "create", "spec.target_metrics"),
                ("src/observability/__init__.py", "create", "spec.target_metrics_init"),
                ("main.py", "modify", "spec.target_main"),
            ]
        elif any(word in text for word in ("cache", "redis", "memory", "mémoire", "memoire")):
            candidates = [
                ("src/cache/redis_cache.py", "create", "spec.target_cache"),
                ("src/cache/__init__.py", "create", "spec.target_cache_init"),
                ("tests/test_redis_cache.py", "create", "spec.target_cache_tests"),
                ("config.py", "modify", "spec.target_config"),
            ]
        else:
            slug = re.sub(r"[^a-z0-9]+", "_", context.title.lower()).strip("_")[:32] or "module"
            candidates = [
                (f"src/{slug}.py", "create", "spec.target_generic"),
                (f"tests/test_{slug}.py", "create", "spec.target_generic_tests"),
            ]
        return [
            (path, "modify" if path in existing else action, t(detail_key))
            for path, action, detail_key in candidates
        ]

    def _compose_spec(
        self,
        context: AgentContext,
        stack: str,
        files: list[tuple[str, str, str]],
        tree: str,
    ) -> str:
        intent = context.intent.strip() or context.title
        parent_block = ""
        if context.parents:
            parent_block = f"\n## {t('spec.parents')}\n" + "\n".join(
                f"- **{parent.get('code')}** — {parent.get('title')} ("
                + t("tool.prompt_parent_files", files=", ".join(parent.get("changed_files") or []))
                + ")"
                for parent in context.parents
            )
        steps = [t(f"spec.plan_{index}", intent=intent.lower()) for index in range(1, 6)]
        acceptance = [
            t(f"spec.acceptance_{index}", title=context.title) for index in range(1, 6)
        ]
        files_table = "\n".join(
            f"| `{path}` | {t(f'spec.action_{action}')} | {detail} |"
            for path, action, detail in files
        )
        tree_excerpt = "\n".join(tree.splitlines()[:40])
        plan_block = "\n".join(f"{index}. {step}" for index, step in enumerate(steps, start=1))
        acceptance_block = "\n".join(f"- [ ] {item}" for item in acceptance)
        footer = t("spec.footer", date=dt.date.today().isoformat())
        return f"""# {context.title}

## {t('spec.context')}
- {t('spec.workspace')}: `{context.workspace}`
- {t('spec.stack')}: {stack}
- {t('spec.ticket')}: {context.ticket_code} · {t('spec.agent')} `{context.agent_role}`
- {t('spec.intent')}: {intent}
{parent_block}

{t('spec.excerpt')}

```text
{tree_excerpt}
```

## {t('spec.plan')}
{plan_block}

## {t('spec.targets')}
| {t('spec.table_file')} | {t('spec.table_action')} | {t('spec.table_detail')} |
| --- | --- | --- |
{files_table}

## {t('spec.acceptance')}
{acceptance_block}

---

{footer}
"""
