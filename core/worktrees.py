"""Git worktree lifecycle: each ticket gets its own branch and checkout.

The Kanban board is multi-project; a project is a git repository and every
ticket is executed in an isolated ``git worktree`` so two agents never fight
over the same files.  Worktrees live outside the repository (under
``~/.cascade/worktrees``) unless the project defines its own ``worktree_root``.

All functions are async wrappers around the ``git`` CLI.  Failures raise
:class:`WorktreeError` with a message meant for the UI / agent console.
"""

from __future__ import annotations

import asyncio
import re
import shutil
import subprocess
from dataclasses import dataclass
from pathlib import Path

from config import APP_HOME
from i18n import t

GIT_TIMEOUT = 90

# ``git worktree add`` mutates shared repository metadata; serialise creation per
# repository so parallel ticket execution cannot race on the git locks.
_REPO_LOCKS: dict[str, asyncio.Lock] = {}


def _repo_lock(repo: Path) -> asyncio.Lock:
    key = str(repo.resolve())
    lock = _REPO_LOCKS.get(key)
    if lock is None:
        lock = _REPO_LOCKS[key] = asyncio.Lock()
    return lock


class WorktreeError(RuntimeError):
    """Raised when a worktree cannot be created, found or removed."""


@dataclass(frozen=True)
class WorktreeInfo:
    path: Path
    branch: str
    created: bool = False


def slugify_code(code: str) -> str:
    """``CASC-12`` -> ``casc-12`` (safe for branches and directories)."""
    cleaned = re.sub(r"[^a-zA-Z0-9._-]+", "-", str(code or "")).strip("-.")
    return cleaned.lower() or "ticket"


def branch_for(code: str) -> str:
    return f"cascade/{slugify_code(code)}"


def _git(args: list[str], cwd: Path, *, timeout: int = GIT_TIMEOUT) -> tuple[int, str]:
    try:
        completed = subprocess.run(
            ["git", *args],
            cwd=str(cwd),
            check=False,
            capture_output=True,
            text=True,
            timeout=timeout,
        )
    except (OSError, subprocess.TimeoutExpired) as exc:
        return 127, t("error.git_unavailable", error=exc)
    output = "\n".join(part.strip() for part in (completed.stdout, completed.stderr) if part.strip())
    return completed.returncode, output


async def _git_async(args: list[str], cwd: Path, *, timeout: int = GIT_TIMEOUT) -> tuple[int, str]:
    return await asyncio.to_thread(_git, args, cwd, timeout=timeout)


async def is_repository(path: Path | str) -> bool:
    """True when ``path`` is the *root* of a git worktree."""
    root = Path(path).expanduser()
    if not root.is_dir():
        return False
    code, output = await _git_async(["rev-parse", "--show-toplevel"], root)
    if code != 0:
        return False
    try:
        return Path(output.strip()).resolve() == root.resolve()
    except OSError:
        return False


async def has_commits(path: Path | str) -> bool:
    code, _ = await _git_async(["rev-parse", "--verify", "HEAD"], Path(path))
    return code == 0


async def init_repository(path: Path | str) -> tuple[bool, str]:
    """Initialise a repository (and an empty root commit when needed)."""
    root = Path(path).expanduser()
    try:
        root.mkdir(parents=True, exist_ok=True)
    except OSError as exc:
        return False, t("error.mkdir", path=root, error=exc)
    if not await is_repository(root):
        code, output = await _git_async(["init"], root)
        if code != 0:
            return False, output or t("error.git_init")
    if not await has_commits(root):
        code, output = await _git_async(
            [
                "-c",
                "user.name=Cascade",
                "-c",
                "user.email=cascade@localhost",
                "commit",
                "--allow-empty",
                "-m",
                "chore: initialise repository",
            ],
            root,
        )
        if code != 0:
            return False, output or t("error.initial_commit")
    return True, t("error.repo_ready")


async def default_branch(path: Path | str) -> str:
    root = Path(path)
    for args in (
        ["symbolic-ref", "--quiet", "--short", "HEAD"],
        ["rev-parse", "--abbrev-ref", "HEAD"],
    ):
        code, output = await _git_async(args, root)
        value = output.strip()
        if code == 0 and value and value != "HEAD":
            return value
    return "main"


async def _branch_exists(repo: Path, branch: str) -> bool:
    code, _ = await _git_async(["rev-parse", "--verify", f"refs/heads/{branch}"], repo)
    return code == 0


async def _registered_worktrees(repo: Path) -> dict[Path, str]:
    """Map worktree path -> checked-out branch (porcelain output)."""
    code, output = await _git_async(["worktree", "list", "--porcelain"], repo)
    if code != 0:
        return {}
    entries: dict[Path, str] = {}
    current: Path | None = None
    for line in output.splitlines():
        if line.startswith("worktree "):
            current = Path(line[len("worktree ") :]).resolve()
            entries.setdefault(current, "")
        elif line.startswith("branch ") and current is not None:
            entries[current] = line[len("branch ") :].replace("refs/heads/", "", 1)
    return entries


def worktree_base(project) -> Path:
    """Directory holding this project's worktrees."""
    custom = str(getattr(project, "worktree_root", "") or "").strip()
    if custom:
        return Path(custom).expanduser()
    key = str(getattr(project, "key", "proj") or "proj").lower()
    return APP_HOME / "worktrees" / key


def worktree_path(project, code: str) -> Path:
    return worktree_base(project) / slugify_code(code)


async def ensure_worktree(project, code: str, *, base: str | None = None) -> WorktreeInfo:
    """Create (or reuse) the worktree dedicated to ``code`` in ``project``.

    ``base`` is the branch the ticket branch should start from (typically the
    parent ticket's branch, so a child inherits its parents' work); it falls
    back to the project default branch, then to ``HEAD``.
    """
    repo = Path(project.path).expanduser()
    async with _repo_lock(repo):
        return await _ensure_worktree_locked(project, code, base=base)


async def _ensure_worktree_locked(project, code: str, *, base: str | None = None) -> WorktreeInfo:
    repo = Path(project.path).expanduser()
    if not await is_repository(repo):
        raise WorktreeError(t("error.not_git", path=repo))
    if not await has_commits(repo):
        raise WorktreeError(t("error.no_commit", path=repo))
    await _git_async(["worktree", "prune"], repo)

    path = worktree_path(project, code).resolve()
    branch = branch_for(code)
    registered = await _registered_worktrees(repo)
    if path in registered:
        return WorktreeInfo(path=path, branch=registered[path] or branch, created=False)

    parent_dir = path.parent
    try:
        parent_dir.mkdir(parents=True, exist_ok=True)
    except OSError as exc:
        raise WorktreeError(t("error.mkdir", path=parent_dir, error=exc)) from exc
    if path.exists():
        # Leftover checkout from a previous installation/project: a real worktree
        # has a ``.git`` *file* at its root.  Remove only such managed leftovers,
        # never an arbitrary non-empty user directory.
        if path.is_dir() and (path / ".git").is_file():
            try:
                shutil.rmtree(path)
            except OSError as exc:
                raise WorktreeError(t("error.cleanup", path=path, error=exc)) from exc
        elif path.is_dir():
            try:
                path.rmdir()
            except OSError as exc:
                raise WorktreeError(t("error.leftover", path=path)) from exc
        else:
            raise WorktreeError(t("error.existing_file", path=path))

    if await _branch_exists(repo, branch):
        args = ["worktree", "add", str(path), branch]
    else:
        start = str(base or "").strip()
        if not start or not await _branch_exists(repo, start):
            start = str(getattr(project, "default_branch", "") or "").strip()
        if not start or not await _branch_exists(repo, start):
            start = "HEAD"
        args = ["worktree", "add", "-b", branch, str(path), start]
    code_result, output = await _git_async(args, repo)
    if code_result != 0:
        raise WorktreeError(output or t("error.worktree_add", path=path))
    return WorktreeInfo(path=path, branch=branch, created=True)


async def remove_worktree(project, path: Path | str) -> tuple[bool, str]:
    repo = Path(project.path).expanduser()
    target = Path(path).expanduser()
    if not await is_repository(repo):
        return False, t("error.not_git", path=repo)
    if not target.exists():
        await _git_async(["worktree", "prune"], repo)
        return True, t("error.worktree_missing")
    code, output = await _git_async(["worktree", "remove", "--force", str(target)], repo)
    if code != 0:
        return False, output or t("error.worktree_remove")
    await _git_async(["worktree", "prune"], repo)
    return True, t("error.worktree_removed", path=target)


async def list_worktrees(project) -> list[WorktreeInfo]:
    repo = Path(project.path).expanduser()
    registered = await _registered_worktrees(repo)
    return [
        WorktreeInfo(path=path, branch=branch)
        for path, branch in sorted(registered.items())
        if path != repo.resolve()
    ]
