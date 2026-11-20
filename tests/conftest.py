import os
import tempfile

# Isolate Cascade storage before any project module imports `config`.
os.environ.setdefault("CASCADE_HOME", tempfile.mkdtemp(prefix="cascade-tests-"))


pytest_plugins = ("pytest_asyncio",)
