import os
import tempfile

# Isolate Cascade storage before any project module imports `config`.
os.environ.setdefault("CASCADE_HOME", tempfile.mkdtemp(prefix="cascade-tests-"))

from config import config_manager

# Pin the language so assertions on generated/logged text stay deterministic.
config_manager.update(language="fr")

pytest_plugins = ("pytest_asyncio",)
