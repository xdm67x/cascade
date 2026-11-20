"""SQLAlchemy models and Pydantic DTOs shared by the whole application."""

from __future__ import annotations

from datetime import UTC, datetime
from typing import Literal

from pydantic import BaseModel, ConfigDict, Field
from sqlalchemy import DateTime, Float, ForeignKey, Index, Integer, String, Text
from sqlalchemy.orm import DeclarativeBase, Mapped, mapped_column
from sqlalchemy.types import JSON

# --------------------------------------------------------------------------- #
# Domain vocabulary
# --------------------------------------------------------------------------- #

Status = Literal["backlog", "spec", "ready", "running", "review", "done"]

STATUSES: tuple[Status, ...] = ("backlog", "spec", "ready", "running", "review", "done")

# Colours only: labels and hints come from the i18n catalogs.
STATUS_META: dict[str, dict[str, str]] = {
    "backlog": {"color": "#8B93A7", "dot": "#6B7280"},
    "spec": {"color": "#A78BFA", "dot": "#A78BFA"},
    "ready": {"color": "#60A5FA", "dot": "#3B82F6"},
    "running": {"color": "#FBBF24", "dot": "#F59E0B"},
    "review": {"color": "#F472B6", "dot": "#EC4899"},
    "done": {"color": "#34D399", "dot": "#10B981"},
}

Role = Literal["spec", "architect", "coder", "reviewer"]

ROLE_META: dict[str, dict[str, str]] = {
    "spec": {"label": "Spec", "icon": "auto_awesome", "color": "#A78BFA"},
    "architect": {"label": "Architect", "icon": "account_tree", "color": "#38BDF8"},
    "coder": {"label": "Coder", "icon": "terminal", "color": "#818CF8"},
    "reviewer": {"label": "Reviewer", "icon": "fact_check", "color": "#F472B6"},
}

LOG_LEVELS = ("info", "thinking", "step", "tool", "success", "error", "warn")


def utcnow() -> datetime:
    return datetime.now(UTC)


# --------------------------------------------------------------------------- #
# ORM
# --------------------------------------------------------------------------- #


class Base(DeclarativeBase):
    pass


class Project(Base):
    """A managed git project.  Tickets belong to exactly one project."""

    __tablename__ = "projects"

    id: Mapped[int] = mapped_column(Integer, primary_key=True, autoincrement=True)
    key: Mapped[str] = mapped_column(String(12), unique=True, index=True)
    name: Mapped[str] = mapped_column(String(120))
    path: Mapped[str] = mapped_column(Text)
    default_branch: Mapped[str] = mapped_column(String(120), default="")
    worktree_root: Mapped[str] = mapped_column(Text, default="")
    description: Mapped[str] = mapped_column(Text, default="")
    created_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), default=utcnow)
    updated_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), default=utcnow, onupdate=utcnow)


class Ticket(Base):
    __tablename__ = "tickets"

    id: Mapped[int] = mapped_column(Integer, primary_key=True, autoincrement=True)
    project_id: Mapped[int | None] = mapped_column(
        ForeignKey("projects.id", ondelete="CASCADE"), nullable=True, index=True
    )
    code: Mapped[str] = mapped_column(String(16), unique=True, index=True)
    title: Mapped[str] = mapped_column(String(240))
    intent: Mapped[str] = mapped_column(Text, default="")
    spec: Mapped[str] = mapped_column(Text, default="")
    status: Mapped[str] = mapped_column(String(16), default="backlog", index=True)
    agent_role: Mapped[str] = mapped_column(String(16), default="coder")
    summary: Mapped[str] = mapped_column(Text, default="")
    worktree_path: Mapped[str] = mapped_column(Text, default="")
    worktree_branch: Mapped[str] = mapped_column(String(160), default="")
    changed_files: Mapped[list[str]] = mapped_column(JSON, default=list)
    position: Mapped[float] = mapped_column(Float, default=0.0)
    created_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), default=utcnow)
    updated_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), default=utcnow, onupdate=utcnow)
    started_at: Mapped[datetime | None] = mapped_column(DateTime(timezone=True), nullable=True)
    finished_at: Mapped[datetime | None] = mapped_column(DateTime(timezone=True), nullable=True)


class Dependency(Base):
    """``ticket_id`` depends on (is blocked by) ``depends_on_id``."""

    __tablename__ = "dependencies"

    ticket_id: Mapped[int] = mapped_column(
        ForeignKey("tickets.id", ondelete="CASCADE"), primary_key=True
    )
    depends_on_id: Mapped[int] = mapped_column(
        ForeignKey("tickets.id", ondelete="CASCADE"), primary_key=True
    )
    created_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), default=utcnow)

    __table_args__ = (Index("ix_dependencies_depends_on", "depends_on_id"),)


class RunLog(Base):
    __tablename__ = "run_logs"

    id: Mapped[int] = mapped_column(Integer, primary_key=True, autoincrement=True)
    ticket_id: Mapped[int] = mapped_column(
        ForeignKey("tickets.id", ondelete="CASCADE"), index=True
    )
    level: Mapped[str] = mapped_column(String(16), default="info")
    message: Mapped[str] = mapped_column(Text)
    run_id: Mapped[str] = mapped_column(String(36), default="")
    created_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), default=utcnow, index=True)


# --------------------------------------------------------------------------- #
# DTOs (detached, safe to hand to the UI)
# --------------------------------------------------------------------------- #


class ProjectDTO(BaseModel):
    model_config = ConfigDict(from_attributes=True)

    id: int
    key: str
    name: str
    path: str
    default_branch: str = ""
    worktree_root: str = ""
    description: str = ""
    ticket_count: int = 0
    created_at: datetime
    updated_at: datetime

    @property
    def label(self) -> str:
        return f"{self.key} · {self.name}"


class ProjectCreate(BaseModel):
    name: str = Field(min_length=1, max_length=120)
    path: str = Field(min_length=1)
    key: str | None = Field(default=None, max_length=12)
    worktree_root: str = ""
    description: str = ""
    init_git: bool = True


class ProjectPatch(BaseModel):
    name: str | None = Field(default=None, min_length=1, max_length=120)
    path: str | None = None
    worktree_root: str | None = None
    description: str | None = None
    default_branch: str | None = None


class TicketRef(BaseModel):
    model_config = ConfigDict(from_attributes=True)

    id: int
    code: str
    title: str
    status: str


class TicketDTO(BaseModel):
    model_config = ConfigDict(from_attributes=True)

    id: int
    project_id: int | None = None
    code: str
    title: str
    intent: str
    spec: str
    status: str
    agent_role: str
    summary: str
    worktree_path: str = ""
    worktree_branch: str = ""
    changed_files: list[str] = Field(default_factory=list)
    position: float = 0.0
    created_at: datetime
    updated_at: datetime
    started_at: datetime | None = None
    finished_at: datetime | None = None
    parents: list[TicketRef] = Field(default_factory=list)
    children: list[TicketRef] = Field(default_factory=list)

    @property
    def blocked(self) -> bool:
        return any(parent.status != "done" for parent in self.parents)

    @property
    def is_running(self) -> bool:
        return self.status == "running"


class LogDTO(BaseModel):
    model_config = ConfigDict(from_attributes=True)

    id: int
    ticket_id: int
    level: str
    message: str
    run_id: str = ""
    created_at: datetime


class TicketCreate(BaseModel):
    title: str = Field(min_length=1, max_length=240)
    intent: str = ""
    agent_role: Role = "coder"
    status: Status = "backlog"
    project_id: int | None = None


class TicketPatch(BaseModel):
    title: str | None = Field(default=None, min_length=1, max_length=240)
    intent: str | None = None
    spec: str | None = None
    status: Status | None = None
    agent_role: Role | None = None
    summary: str | None = None
    changed_files: list[str] | None = None
    position: float | None = None


class EdgeDTO(BaseModel):
    ticket_id: int
    depends_on_id: int


class FlowState(BaseModel):
    running: bool = False
    stopping: bool = False
    active: list[int] = Field(default_factory=list)
    message: str = ""
