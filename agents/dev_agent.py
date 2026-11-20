"""Developer agents: implement the validated spec, then verify it."""

from __future__ import annotations

from i18n import t

from .base_agent import AgentResult, BaseAgent, DryRunMixin, shorten
from .spec_agent import SpecAgent
from .tools import AgentContext

DEV_SYSTEM_PROMPT = """You are Cascade's **Coder** agent, a senior autonomous developer.
Implement the provided specification in the current workspace.

Rules:
- Inspect the repository first (`list_files`, `read_file`) to follow existing conventions.
- Write complete, typed code; never leave `TODO`, placeholders or pseudo-code.
- Use `write_file` with the COMPLETE content of the file (no partial patch).
- Run the relevant tests or build via `run_shell_command` and fix failures.
- Never leave the workspace and never touch the `.git` folder.
- End with a block starting exactly with `SUMMARY:` containing:
  * what was done,
  * the created/modified files (relative paths),
  * how it was verified (command + result).
"""


class DevAgent(BaseAgent, DryRunMixin):
    role = "coder"
    label = "Agent Coder"
    system_prompt = DEV_SYSTEM_PROMPT
    tool_names = ("list_files", "read_file", "write_file", "run_shell_command")

    def _initial_prompt(self, context: AgentContext) -> str:
        return (
            context.prompt_block()
            + "\n\nImplement this specification now. Verify your work, then finish with `SUMMARY:`."
        )

    async def _run_dry(self, context: AgentContext) -> AgentResult:
        await self.emit("thinking", t("dev.dry_thinking"))
        await self._beat(0.3)
        tree = await self.tools.file_tree(max_entries=60)
        await self.emit("tool", '→ list_files(".", depth=2)')
        await self.emit("tool", shorten(tree, 420))

        targets = SpecAgent.target_files(context, context.workspace)
        changed: list[str] = []
        await self.emit("step", t("dev.dry_plan", count=len(targets)))
        for path, action, detail in targets:
            await self._beat(0.45)
            verb = "write_file" if action in ("create", "modify") else "read_file"
            await self.emit("tool", f'→ {verb}({{"path": "{path}"}})')
            label = t(f"spec.action_{action}").capitalize()
            await self.emit("info", f"{label} {path} — {detail}")
            changed.append(path)

        await self._beat(0.4)
        await self.emit("tool", '→ run_shell_command("uv run pytest -q")')
        await self._beat(0.5)
        await self.emit("tool", "5 passed, 0 failed (simulation)")
        await self._beat(0.3)

        files_block = "\n".join(f"- `{path}`" for path in changed) or t("dev.dry_files_none")
        summary = t(
            "dev.dry_summary",
            code=context.ticket_code,
            title=context.title,
            files=files_block,
        )
        await self.emit("success", t("dev.dry_done"))
        return AgentResult(success=True, summary=summary, changed_files=changed)


class ArchitectAgent(DevAgent):
    """Architect variant: same toolbox, design/refactor oriented prompt."""

    role = "architect"
    label = "Agent Architect"
    system_prompt = (
        DEV_SYSTEM_PROMPT
        + "\nAs an architect, favour structure: modules, interfaces, configuration, migrations "
        "and architecture documentation. Briefly justify structural decisions."
    )

    def _initial_prompt(self, context: AgentContext) -> str:
        return (
            context.prompt_block()
            + "\n\nDesign and implement the architectural changes, then finish with `SUMMARY:`."
        )


class ReviewerAgent(BaseAgent, DryRunMixin):
    role = "reviewer"
    label = "Agent Reviewer"
    system_prompt = (
        "You are Cascade's **Reviewer** agent. Review the delivered work (workspace files, "
        "ticket, spec) as a demanding code review: bugs, edge cases, security, missing tests. "
        "You modify nothing. Finish with `SUMMARY:` containing a verdict (APPROVED / CHANGES "
        "REQUESTED) and the list of blocking points, if any."
    )
    tool_names = ("list_files", "read_file", "run_shell_command")

    async def _run_dry(self, context: AgentContext) -> AgentResult:
        await self.emit("thinking", t("review.dry_thinking"))
        await self._beat(0.35)
        tree = await self.tools.file_tree(max_entries=50)
        await self.emit("tool", shorten(tree, 700))
        await self._beat(0.4)
        await self.emit("info", t("review.dry_check"))
        await self._beat(0.3)
        await self.emit("success", t("review.dry_done"))
        return AgentResult(
            success=True, summary=t("review.dry_summary", code=context.ticket_code)
        )


AGENT_REGISTRY: dict[str, type[BaseAgent]] = {
    "spec": SpecAgent,
    "architect": ArchitectAgent,
    "coder": DevAgent,
    "reviewer": ReviewerAgent,
}


def build_agent(role: str, *args, **kwargs) -> BaseAgent:
    return AGENT_REGISTRY.get(role, DevAgent)(*args, **kwargs)
