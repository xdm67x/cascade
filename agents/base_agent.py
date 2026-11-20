"""Shared async agent runtime: LLM tool-calling loop, log emission, dry-run API."""

from __future__ import annotations

import asyncio
import json
import re
from collections.abc import Awaitable, Callable

from pydantic import BaseModel, Field

from config import AppConfig
from i18n import language_name, t

from .tools import TOOL_SCHEMAS, AgentContext, WorkspaceTools

EmitFn = Callable[[str, str], Awaitable[None]]


class AgentResult(BaseModel):
    success: bool = True
    summary: str = ""
    changed_files: list[str] = Field(default_factory=list)
    error: str | None = None


class AgentCancelled(Exception):
    """Raised inside an agent when the flow is stopped by the user."""


def shorten(text: str, limit: int = 700) -> str:
    text = str(text or "")
    return text if len(text) <= limit else text[:limit].rstrip() + " …"


def slugify(text: str, *, limit: int = 40) -> str:
    cleaned = re.sub(r"[^a-z0-9]+", "-", text.lower()).strip("-")
    return cleaned[:limit].strip("-") or "ticket"


class BaseAgent:
    """Base class for all Cascade agents.

    Subclasses set ``role``/``label``/``system_prompt`` and either use the generic
    tool-calling loop (:meth:`_run_llm`) or implement :meth:`_run_dry`.
    """

    role: str = "coder"
    label: str = "Agent"
    system_prompt: str = "You are a software development agent."
    tool_names: tuple[str, ...] = ("list_files", "read_file", "write_file", "run_shell_command")

    def __init__(self, config: AppConfig, emit: EmitFn, *, run_id: str = "") -> None:
        self.config = config
        self.emit = emit
        self.run_id = run_id
        self.context: AgentContext | None = None
        self.tools = WorkspaceTools(config.workspace(), timeout=config.shell_timeout)

    @property
    def dry_run(self) -> bool:
        return self.config.effective_dry_run

    async def run(self, context: AgentContext) -> AgentResult:
        self.context = context
        self.tools = WorkspaceTools(context.workspace, timeout=self.config.shell_timeout)
        if not context.workspace.exists():
            await self.emit("error", t("agent.workspace_missing", path=context.workspace))
            return AgentResult(success=False, error=t("agent.workspace_error"))
        try:
            result = await (self._run_dry(context) if self.dry_run else self._run_llm(context))
        except asyncio.CancelledError:
            raise
        except Exception as exc:  # noqa: BLE001 - surfaced to the UI
            message = f"{type(exc).__name__}: {exc}"
            await self.emit("error", message)
            return AgentResult(success=False, error=message)
        result.changed_files = sorted({*result.changed_files, *self.tools.changed_files})
        return result

    async def _run_dry(self, context: AgentContext) -> AgentResult:
        raise NotImplementedError

    # ------------------------------------------------------------------ #
    # LLM plumbing
    # ------------------------------------------------------------------ #

    async def _completion(self, messages: list[dict], *, tools: bool = True):
        import litellm

        kwargs: dict = {
            "model": self.config.litellm_model(),
            "messages": messages,
            "temperature": self.config.temperature,
            "timeout": 240,
            "drop_params": True,
        }
        if tools:
            kwargs["tools"] = [
                schema for schema in TOOL_SCHEMAS if schema["function"]["name"] in self.tool_names
            ]
            kwargs["tool_choice"] = "auto"
        if self.config.api_key.strip():
            kwargs["api_key"] = self.config.api_key.strip()
        if self.config.api_base.strip():
            kwargs["api_base"] = self.config.api_base.strip()
        return await litellm.acompletion(**kwargs)

    async def _run_llm(self, context: AgentContext) -> AgentResult:
        model = self.config.litellm_model()
        await self.emit("thinking", t("agent.connect", model=model))
        messages: list[dict] = [
            {
                "role": "system",
                "content": (
                    f"{self.system_prompt}\n\n"
                    f"{t('agent.output_language', language=language_name())}"
                ),
            },
            {"role": "user", "content": self._initial_prompt(context)},
        ]
        last_text = ""
        for step in range(1, self.config.max_steps + 1):
            await self.emit("step", t("agent.step", step=step, total=self.config.max_steps))
            response = await self._completion(messages)
            usage = getattr(response, "usage", None)
            if usage is not None:
                await self.emit(
                    "info",
                    t(
                        "agent.tokens",
                        input=getattr(usage, "prompt_tokens", "?"),
                        output=getattr(usage, "completion_tokens", "?"),
                    ),
                )
            message = response.choices[0].message
            content = (getattr(message, "content", None) or "").strip()
            tool_calls = list(getattr(message, "tool_calls", None) or [])
            if content:
                last_text = content
                await self.emit("thinking", shorten(content, 1800))
            if not tool_calls:
                await self.emit("success", t("agent.final"))
                return AgentResult(success=True, summary=self._extract_summary(content))

            messages.append(
                {
                    "role": "assistant",
                    "content": content,
                    "tool_calls": [
                        {
                            "id": call.id,
                            "type": "function",
                            "function": {
                                "name": call.function.name,
                                "arguments": call.function.arguments,
                            },
                        }
                        for call in tool_calls
                    ],
                }
            )
            for call in tool_calls:
                name = call.function.name
                arguments = call.function.arguments
                await self.emit("tool", f"→ {name}({shorten(arguments, 260)})")
                outcome = await self.tools.dispatch(name, arguments)
                await self.emit("tool" if outcome.ok else "error", shorten(outcome.output, 900))
                messages.append(
                    {
                        "role": "tool",
                        "tool_call_id": call.id,
                        "name": name,
                        "content": shorten(outcome.output, 6000),
                    }
                )
        await self.emit("warn", t("agent.limit", count=self.config.max_steps))
        return AgentResult(
            success=False,
            summary=last_text,
            error=t("agent.limit_error"),
        )

    # ------------------------------------------------------------------ #
    # Prompts
    # ------------------------------------------------------------------ #

    def _initial_prompt(self, context: AgentContext) -> str:
        return context.prompt_block()

    def _extract_summary(self, content: str) -> str:
        if not content:
            return ""
        match = re.search(
            r"(?:R[EÉ]SUM[EÉ]|SUMMARY)\s*:?\s*(.+)", content, re.IGNORECASE | re.DOTALL
        )
        return (match.group(1) if match else content).strip()


class DryRunMixin:
    """Helpers shared by the deterministic demo agents."""

    async def _beat(self, seconds: float = 0.35) -> None:
        await asyncio.sleep(seconds)

    @staticmethod
    def _json_preview(payload: object) -> str:
        return json.dumps(payload, ensure_ascii=False)[:400]
