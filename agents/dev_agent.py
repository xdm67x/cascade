"""Developer agent: implements the validated spec in the workspace, then verifies it."""

from __future__ import annotations

from .base_agent import AgentResult, BaseAgent, DryRunMixin, shorten
from .spec_agent import SpecAgent
from .tools import AgentContext

DEV_SYSTEM_PROMPT = """Tu es l'agent **Coder** de Cascade, un développeur senior autonome.
Tu implémentes la spécification fournie dans le workspace courant.

Règles :
- Inspecte d'abord le dépôt (`list_files`, `read_file`) pour respecter les conventions existantes.
- Écris du code complet et typé ; jamais de `TODO`, de placeholder ni de pseudo-code.
- Utilise `write_file` avec le contenu COMPLET du fichier (pas de patch partiel).
- Lance les tests ou le build pertinents via `run_shell_command` et corrige les échecs.
- Ne sors jamais du workspace, ne touche pas au dossier `.git`.
- Termine par un bloc commençant exactement par `RÉSUMÉ:` suivi de :
  * ce qui a été fait,
  * les fichiers créés/modifiés (chemins relatifs),
  * comment cela a été vérifié (commande + résultat).
"""


class DevAgent(BaseAgent, DryRunMixin):
    role = "coder"
    label = "Agent Coder"
    system_prompt = DEV_SYSTEM_PROMPT
    tool_names = ("list_files", "read_file", "write_file", "run_shell_command")

    # ------------------------------------------------------------------ #
    # Real LLM mode
    # ------------------------------------------------------------------ #

    def _initial_prompt(self, context: AgentContext) -> str:
        return (
            context.prompt_block()
            + "\n\nImplémente cette spécification maintenant. "
            "Vérifie ton travail puis termine par `RÉSUMÉ:`."
        )

    # ------------------------------------------------------------------ #
    # Dry-run mode
    # ------------------------------------------------------------------ #

    async def _run_dry(self, context: AgentContext) -> AgentResult:
        await self.emit("thinking", "Mode Dry-Run — simulation d'implémentation (aucune écriture réelle).")
        await self._beat(0.3)
        tree = await self.tools.file_tree(max_entries=60)
        await self.emit("tool", "→ list_files(\".\", depth=2)")
        await self.emit("tool", shorten(tree, 420))

        targets = SpecAgent._target_files(context, context.workspace)
        changed: list[str] = []
        await self.emit("step", f"Plan d'édition : {len(targets)} fichier(s) cible(s)")
        for path, action, detail in targets:
            await self._beat(0.45)
            verb = "write_file" if action in ("créer", "modifier") else "read_file"
            await self.emit("tool", f'→ {verb}({{"path": "{path}"}})')
            await self.emit("info", f"{action.capitalize()} {path} — {detail}")
            changed.append(path)

        await self._beat(0.4)
        await self.emit("tool", '→ run_shell_command("uv run pytest -q")')
        await self._beat(0.5)
        await self.emit("tool", "5 passed, 0 failed (simulation)")
        await self._beat(0.3)

        files_block = "\n".join(f"- `{path}`" for path in changed) or "- (aucun fichier)"
        summary = (
            f"Implémentation simulée de {context.ticket_code} : {context.title}.\n\n"
            f"Fichiers touchés :\n{files_block}\n\n"
            "Vérification : `uv run pytest -q` → 5 passed (simulation Dry-Run, "
            "aucune modification réelle du workspace)."
        )
        await self.emit("success", "Implémentation simulée terminée.")
        return AgentResult(success=True, summary=summary, changed_files=changed)


class ArchitectAgent(DevAgent):
    """Architect variant: same toolbox, design/refactor oriented prompt."""

    role = "architect"
    label = "Agent Architect"
    system_prompt = (
        DEV_SYSTEM_PROMPT
        + "\nEn tant qu'architecte, privilégie la structure : modules, interfaces, configuration, "
        "migrations et documentation d'architecture. Justifie brièvement les décisions structurantes."
    )

    def _initial_prompt(self, context: AgentContext) -> str:
        return context.prompt_block() + "\n\nConçois et implémente les changements d'architecture, puis termine par `RÉSUMÉ:`."


class ReviewerAgent(BaseAgent, DryRunMixin):
    role = "reviewer"
    label = "Agent Reviewer"
    system_prompt = (
        "Tu es l'agent **Reviewer** de Cascade. Tu relis le travail fourni (fichiers du workspace, "
        "ticket, spec) comme une revue de code exigeante : bugs, cas limites, sécurité, tests manquants. "
        "Tu ne modifies rien. Termine par `RÉSUMÉ:` avec un verdict (APPROUVÉ / À CORRIGER) et la liste "
        "des points bloquants s'il y en a."
    )
    tool_names = ("list_files", "read_file", "run_shell_command")

    async def _run_dry(self, context: AgentContext) -> AgentResult:
        await self.emit("thinking", "Mode Dry-Run — revue statique du workspace.")
        await self._beat(0.35)
        tree = await self.tools.file_tree(max_entries=50)
        await self.emit("tool", shorten(tree, 700))
        await self._beat(0.4)
        await self.emit("info", "Vérification : conventions, gestion d'erreurs, couverture de tests.")
        await self._beat(0.3)
        summary = (
            f"Revue simulée de {context.ticket_code}.\n\n"
            "- Structure cohérente avec le dépôt.\n"
            "- Gestion d'erreurs présente, pas de secret en dur.\n"
            "- Suggestion : ajouter un test de cas limite sur les entrées vides.\n\n"
            "Verdict : APPROUVÉ (Dry-Run)."
        )
        await self.emit("success", "Revue terminée.")
        return AgentResult(success=True, summary=summary)


AGENT_REGISTRY: dict[str, type[BaseAgent]] = {
    "spec": SpecAgent,
    "architect": ArchitectAgent,
    "coder": DevAgent,
    "reviewer": ReviewerAgent,
}


def build_agent(role: str, *args, **kwargs) -> BaseAgent:
    return AGENT_REGISTRY.get(role, DevAgent)(*args, **kwargs)


