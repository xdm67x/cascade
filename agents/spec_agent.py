"""Spec agent: explores the target workspace and writes a structured Markdown spec."""

from __future__ import annotations

import re
from pathlib import Path

from .base_agent import AgentResult, BaseAgent, DryRunMixin, shorten
from .tools import AgentContext

SPEC_SYSTEM_PROMPT = """Tu es l'agent **Spec** de Cascade, un ingénieur produit/technique senior.
Ta mission : transformer une intention brute en une spécification d'implémentation
précise, réaliste et directement actionnable par un agent développeur.

Méthode imposée :
1. Explore le workspace avec `list_files` (profondeur 3), puis lis les fichiers clés
   (`README.md`, `pyproject.toml`, `package.json`, fichier d'entrée principal) avec `read_file`.
2. Déduis la stack, les conventions de nommage et les points d'intégration réels.
3. Rédige la spec en Markdown **en français**, avec exactement ces sections :

# <Titre du ticket>
## Contexte technique
## Plan d'implémentation
## Fichiers cibles
| Fichier | Action | Détail |
## Critères d'acceptation
- [ ] ...

Contraintes :
- Ne modifie AUCUN fichier (tu n'as que list_files/read_file).
- Cite des chemins de fichiers réels du workspace quand ils existent.
- Sois concret : signatures, structures de données, cas limites, tests attendus.
- Termine par la spec complète, sans commentaire autour ni bloc de code englobant.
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
        return (
            context.prompt_block()
            + "\n\nExplore le workspace puis produis la spécification Markdown complète. "
            "Ne réponds rien d'autre que la spec."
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
        await self.emit("thinking", f"Mode Dry-Run — inspection de {root}")
        await self._beat(0.4)
        tree = await self.tools.file_tree(max_entries=90)
        await self.emit("tool", "→ list_files(\".\", depth=3)")
        await self.emit("tool", shorten(tree, 900))
        await self._beat(0.3)

        stack = self._detect_stack(root)
        await self.emit("thinking", f"Stack détectée : {stack}")
        for candidate in ("README.md", "pyproject.toml", "package.json"):
            path = root / candidate
            if path.is_file():
                await self.emit("tool", f"→ read_file(\"{candidate}\")")
                try:
                    head = path.read_text(encoding="utf-8", errors="replace")[:900]
                except OSError:
                    head = "(illisible)"
                await self.emit("tool", shorten(head, 700))
                await self._beat(0.2)
                break

        files = self._target_files(context, root)
        spec = self._compose_spec(context, stack, files, tree)
        await self.emit("step", "Rédaction de la spécification (4 sections)")
        for section in ("Contexte technique", "Plan d'implémentation", "Fichiers cibles", "Critères d'acceptation"):
            await self._beat(0.25)
            await self.emit("info", f"✓ {section}")
        await self.emit("success", f"Spécification générée ({len(spec)} caractères).")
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
            suffixes = {p.suffix for p in root.glob("*.*") if p.is_file()}
            guess = {
                ".py": "Python",
                ".ts": "TypeScript",
                ".tsx": "React/TypeScript",
                ".rs": "Rust",
                ".go": "Go",
                ".js": "JavaScript",
            }
            found = [label for suffix, label in guess.items() if suffix in suffixes]
        return " + ".join(found) or "stack non détectée (dépôt vide ou générique)"

    @staticmethod
    def _target_files(context: AgentContext, root: Path) -> list[tuple[str, str, str]]:
        text = f"{context.title} {context.intent}".lower()
        existing = {
            p.relative_to(root).as_posix()
            for p in root.rglob("*")
            if p.is_file() and ".git" not in p.parts and "node_modules" not in p.parts
        }
        if any(word in text for word in ("test", "qualité", "qualite", "couverture", "pytest")):
            candidates = [
                ("tests/test_integration.py", "créer", "Scénarios bout-en-bout et fixtures partagées"),
                ("tests/conftest.py", "modifier", "Fixtures de workspace temporaire"),
                ("pyproject.toml", "modifier", "Configuration pytest et couverture"),
            ]
        elif any(word in text for word in ("document", "doc", "readme", "documentation")):
            candidates = [
                ("docs/architecture.md", "créer", "Vue d'ensemble, flux de données, décisions"),
                ("README.md", "modifier", "Section usage et démarrage rapide"),
            ]
        elif any(word in text for word in ("métrique", "metrique", "prometheus", "observabilité", "observabilite", "endpoint /metrics")):
            candidates = [
                ("src/observability/metrics.py", "créer", "Compteurs, histogrammes, registre partagé"),
                ("src/observability/__init__.py", "créer", "Initialisation du registre"),
                ("main.py", "modifier", "Exposition de l'endpoint /metrics"),
            ]
        elif any(word in text for word in ("cache", "redis", "mémoire", "memoire")):
            candidates = [
                ("src/cache/redis_cache.py", "créer", "Client async, TTL configurable, invalidation par préfixe"),
                ("src/cache/__init__.py", "créer", "Expose `get_cache()` et les types publics"),
                ("tests/test_redis_cache.py", "créer", "Hit/miss, expiration TTL, invalidation"),
                ("config.py", "modifier", "Ajout de `cache_ttl_seconds` et `redis_url`"),
            ]
        else:
            slug = re.sub(r"[^a-z0-9]+", "_", context.title.lower()).strip("_")[:32] or "module"
            candidates = [
                (f"src/{slug}.py", "créer", "Implémentation principale du ticket"),
                (f"tests/test_{slug}.py", "créer", "Tests unitaires des cas nominaux et limites"),
            ]
        return [(path, "modifier" if path in existing else action, detail) for path, action, detail in candidates]

    def _compose_spec(
        self,
        context: AgentContext,
        stack: str,
        files: list[tuple[str, str, str]],
        tree: str,
    ) -> str:
        import datetime as dt

        intent = context.intent.strip() or context.title
        parents = context.parents
        parent_block = ""
        if parents:
            parent_block = "\n## Dépendances déjà livrées\n" + "\n".join(
                f"- **{p.get('code')}** — {p.get('title')} (fichiers : "
                f"{', '.join(p.get('changed_files') or []) or 'n/a'})"
                for p in parents
            )
        steps = [
            "Cartographier les points d'intégration dans le workspace et confirmer la stack.",
            f"Créer les modules cibles et y implémenter : {intent.lower()}.",
            "Câbler la configuration (valeurs par défaut sûres, surcharge par variables d'environnement).",
            "Ajouter les tests unitaires et d'intégration couvrant les cas limites.",
            "Mettre à jour la documentation et vérifier le build/tests.",
        ]
        acceptance = [
            f"Le comportement décrit par « {context.title} » est implémenté et accessible via l'API publique.",
            "Les nouveaux chemins d'exécution sont couverts par des tests automatisés qui passent.",
            "Aucune régression : la suite de tests existante reste verte.",
            "La configuration est documentée et dispose de valeurs par défaut sûres.",
            "Les erreurs sont gérées explicitement (timeouts, entrées invalides, indisponibilité).",
        ]
        files_table = "\n".join(f"| `{path}` | {action} | {detail} |" for path, action, detail in files)
        tree_excerpt = "\n".join(tree.splitlines()[:40])
        return f"""# {context.title}

## Contexte technique
- Workspace : `{context.workspace}`
- Stack détectée : {stack}
- Ticket : {context.ticket_code} · agent cible `{context.agent_role}`
- Intention : {intent}
{parent_block}

Extrait du dépôt au moment de la spécification :

```text
{tree_excerpt}
```

## Plan d'implémentation
""" + "\n".join(f"{index}. {step}" for index, step in enumerate(steps, start=1)) + f"""

## Fichiers cibles
| Fichier | Action | Détail |
| --- | --- | --- |
{files_table}

## Critères d'acceptation
""" + "\n".join(f"- [ ] {item}" for item in acceptance) + f"""

---
*Spec générée en mode Dry-Run le {dt.date.today().isoformat()} — modèle simulé, éditable dans Cascade.*
"""
