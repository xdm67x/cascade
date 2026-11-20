"""Persistent application configuration for Cascade.

Everything the user can tune from the "Config" modal lives here: LLM provider,
credentials, workspace path, dry-run and auto-validation behaviour.  The config
is stored as JSON under ``~/.cascade`` (override with ``CASCADE_HOME``) and is
written with ``0600`` permissions because it can hold an API key.
"""

from __future__ import annotations

import json
import os
import threading
from pathlib import Path
from typing import Literal

from pydantic import BaseModel, Field, field_validator

Provider = Literal["openrouter", "openai", "anthropic", "ollama", "custom"]

APP_HOME = Path(os.environ.get("CASCADE_HOME", Path.home() / ".cascade"))
CONFIG_PATH = APP_HOME / "config.json"
DB_PATH = APP_HOME / "cascade.db"

PROVIDER_LABELS: dict[str, str] = {
    "openrouter": "OpenRouter",
    "openai": "OpenAI",
    "anthropic": "Anthropic",
    "ollama": "Ollama (local)",
    "custom": "Compatible OpenAI (custom)",
}

DEFAULT_MODELS: dict[str, str] = {
    "openrouter": "anthropic/claude-sonnet-4.5",
    "openai": "gpt-5.1",
    "anthropic": "claude-sonnet-4-5",
    "ollama": "qwen3-coder:30b",
    "custom": "local-model",
}


class AppConfig(BaseModel):
    """User-editable runtime settings."""

    workspace_path: str = Field(default_factory=lambda: str(Path.home() / "dev"))
    provider: Provider = "openrouter"
    model: str = DEFAULT_MODELS["openrouter"]
    api_key: str = ""
    api_base: str = ""
    temperature: float = Field(default=0.2, ge=0.0, le=2.0)
    max_steps: int = Field(default=14, ge=1, le=60)
    max_parallel: int = Field(default=3, ge=1, le=10)
    shell_timeout: int = Field(default=120, ge=5, le=1800)
    dry_run: bool = True
    auto_validate: bool = True

    @field_validator("workspace_path")
    @classmethod
    def _expand(cls, value: str) -> str:
        return str(Path(value).expanduser()) if value.strip() else str(Path.home())

    @property
    def has_credentials(self) -> bool:
        if self.provider == "ollama":
            return True
        return bool(self.api_key.strip())

    @property
    def effective_dry_run(self) -> bool:
        """Dry-run is forced when no credentials are available."""
        return self.dry_run or not self.has_credentials

    def litellm_model(self) -> str:
        """Return a fully qualified litellm model id."""
        model = self.model.strip()
        if not model:
            model = DEFAULT_MODELS[self.provider]
        if "/" in model or self.provider == "custom":
            return model
        prefix = {"openrouter": "openrouter/", "openai": "openai/", "anthropic": "anthropic/"}.get(
            self.provider, ""
        )
        return f"{prefix}{model}"

    def workspace(self) -> Path:
        return Path(self.workspace_path).expanduser()


class ConfigManager:
    """Thread-safe JSON-backed config store with a cached instance."""

    def __init__(self, path: Path = CONFIG_PATH) -> None:
        self.path = path
        self._lock = threading.RLock()
        self._config: AppConfig | None = None

    def load(self) -> AppConfig:
        with self._lock:
            if self._config is not None:
                return self._config
            if self.path.exists():
                try:
                    raw = json.loads(self.path.read_text(encoding="utf-8"))
                    self._config = AppConfig.model_validate(raw)
                except (json.JSONDecodeError, ValueError, OSError):
                    self._config = AppConfig()
            else:
                self._config = AppConfig()
            return self._config

    def save(self, config: AppConfig) -> AppConfig:
        with self._lock:
            self._config = config
            self.path.parent.mkdir(parents=True, exist_ok=True)
            tmp = self.path.with_suffix(".json.tmp")
            tmp.write_text(
                json.dumps(config.model_dump(), indent=2, ensure_ascii=False), encoding="utf-8"
            )
            tmp.replace(self.path)
            try:
                os.chmod(self.path, 0o600)
            except OSError:
                pass
            return config

    def update(self, **changes: object) -> AppConfig:
        with self._lock:
            current = self.load()
            merged = current.model_dump() | changes
            return self.save(AppConfig.model_validate(merged))

    def reload(self) -> AppConfig:
        with self._lock:
            self._config = None
            return self.load()


config_manager = ConfigManager()


def get_config() -> AppConfig:
    return config_manager.load()
