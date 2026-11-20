"""Translation catalogs: completeness, consistency and language switching."""

from __future__ import annotations

import ast
from pathlib import Path
from string import Formatter

from config import config_manager
from i18n import CATALOGS, EN, FR, LANGUAGES, t

ROOT = Path(__file__).resolve().parents[1]


def _used_keys() -> set[str]:
    """Every literal key passed to ``t(...)`` in the application code."""
    keys: set[str] = set()
    for path in ROOT.rglob("*.py"):
        if any(part in {".venv", "tests", "__pycache__"} for part in path.parts):
            continue
        tree = ast.parse(path.read_text(encoding="utf-8"))
        for node in ast.walk(tree):
            if not isinstance(node, ast.Call) or not isinstance(node.func, ast.Name):
                continue
            if node.func.id != "t" or not node.args:
                continue
            first = node.args[0]
            if isinstance(first, ast.Constant) and isinstance(first.value, str):
                keys.add(first.value)
    return keys


def _placeholders(text: str) -> set[str]:
    return {name for _, name, _, _ in Formatter().parse(text) if name}


def test_catalogs_share_the_same_keys() -> None:
    assert set(EN) == set(FR)
    assert set(CATALOGS) == set(LANGUAGES)


def test_every_used_key_is_translated() -> None:
    missing = _used_keys() - set(EN)
    assert not missing, f"missing translation keys: {sorted(missing)}"


def test_placeholders_match_between_languages() -> None:
    mismatched = {
        key: (_placeholders(EN[key]), _placeholders(FR[key]))
        for key in EN
        if _placeholders(EN[key]) != _placeholders(FR[key])
    }
    assert not mismatched, mismatched


def test_language_switch_changes_rendering() -> None:
    config_manager.update(language="en")
    try:
        assert t("status.ready") == "Ready"
        assert t("flow.cycle", path="1 → 2") == "Cycle detected: 1 → 2"
        assert t("log.ticket_done", code="API-1", status="Done") == "API-1 done → Done"
    finally:
        config_manager.update(language="fr")

    assert t("status.ready") == "Prêt"
    assert t("flow.cycle", path="1 → 2") == "Cycle détecté : 1 → 2"
