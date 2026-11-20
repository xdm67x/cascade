# Cascade

Environnement de développement agentique local : un board Kanban (style Linear/Zed) où
des tickets sont spécifiés, liés en DAG, puis exécutés en cascade par des agents autonomes
sur un dossier de votre machine.

Interface desktop native **NiceGUI + pywebview**, persistance **SQLite (SQLAlchemy async)**,
orchestration **asyncio**, LLM via **litellm** (OpenRouter, OpenAI, Anthropic, Ollama, tout
endpoint compatible OpenAI).

---

## Démarrage

Prérequis : [`uv`](https://docs.astral.sh/uv/) (Python est géré automatiquement par uv).

```bash
uv sync                 # installe l'environnement (.venv) et les dépendances
uv run main.py          # ouvre la fenêtre desktop native 1440×900
```

Modes utiles :

```bash
uv run main.py --web --port 8080     # interface dans le navigateur
uv run main.py --web --reload        # développement : rechargement à chaud
uv run main.py --no-seed             # démarre avec un board vide
uv run pytest                        # 13 tests (DAG, persistance, flot dry-run)
uv run ruff check .                  # lint
```

Les données vivent dans `~/.cascade/` :

- `config.json` — provider, modèle, clé API, workspace, options (chmod 600)
- `cascade.db` — tickets, dépendances, logs d'exécution

`CASCADE_HOME=/autre/dossier` permet d'isoler ces données (tests, profils).

Au premier lancement, quatre tickets de démonstration liés sont créés pour tester le flot
immédiatement. Supprimez-les ou relancez avec `--no-seed` pour un board vierge.

---

## Mode Dry-Run

**Activé par défaut** tant qu'aucune clé API n'est configurée (et forçable dans ⚙ Config).
Aucun appel réseau, aucune écriture dans le workspace : les agents Spec/Coder simulent leur
réflexion, lisent réellement l'arborescence du workspace, produisent des specs cohérentes et
des listes de fichiers modifiés, avec des délais asynchrones pour visualiser le flot.

Le bandeau de chaque exécution le rappelle dans la console de l'agent.

## Configurer un vrai modèle

⚙ **Config** → Provider (`OpenRouter`, `OpenAI`, `Anthropic`, `Ollama`, custom) → modèle →
clé API (vide pour Ollama local) → éventuellement `API base` (proxy, vLLM, LM Studio).
Désactivez ensuite **Dry-Run**.

Les agents utilisent alors `litellm.acompletion` avec tool-calling :

- `list_files`, `read_file`, `write_file`, `run_shell_command`
- chemins confinés au workspace (pas d'évasion `..`, `.git` interdit)
- shell avec timeout et liste noire (`sudo`, `rm -rf`, `mkfs`, `dd if=`, `curl | sh`…)

---

## Workflow

1. **+ Nouveau ticket** — titre, intention brute, agent cible (`Spec`, `Architect`, `Coder`, `Reviewer`).
2. Ouvrir la carte → **✨ Générer la Spec (Agent)** : l'agent inspecte le workspace et rédige
   Contexte technique / Plan / Fichiers cibles / Critères d'acceptation.
3. Éditer la spec, choisir les **dépendances** (les cycles sont refusés), puis
   **Valider & Passer à Prêt**.
4. **▶ Lancer le flot** : le moteur trie le DAG, lance en parallèle les tickets `Prêt` dont tous
   les parents sont `Terminé`, réévalue le graphe à chaque fin, et injecte aux enfants le résumé
   et les fichiers modifiés des parents.
5. `Auto-validation` ON → `Terminé` ; OFF → `En revue` (le flot se met en pause jusqu'à
   validation humaine dans l'onglet **Résultat**).

Le glisser-déposer entre colonnes met à jour le statut en base (la colonne *En cours* est
pilotée par le moteur). La vue **Graphe DAG** (Mermaid) affiche l'ordre d'exécution, les
goulots (2+ descendants) et signale les cycles. Le graphe se **déplace à la souris** (clic
maintenu), se **zoome à la molette** (ou via la barre − / % / +), et se recadre au double-clic
ou avec le bouton d'ajustement.

---

## Architecture

```text
main.py                 Point d'entrée NiceGUI (native / web, --reload)
config.py               Config JSON validée par Pydantic (~/.cascade/config.json)
core/
  models.py             ORM SQLAlchemy + DTOs Pydantic partagés
  database.py           SQLite async/aiosqlite, CRUD, logs, seed de démo
  dag_engine.py         Tri topologique, cycles, vagues, chemin critique, Mermaid
  orchestrator.py       Flot asyncio : parallélisme, réévaluation, contexte parents
agents/
  tools.py              Outils sandboxés + schémas de tool-calling
  base_agent.py         Boucle ReAct/LLM, streaming de logs vers l'UI
  spec_agent.py         Exploration du dépôt + rédaction de specs
  dev_agent.py          Coder / Architect / Reviewer
ui/
  theme.py              Design system sombre (tokens, CSS, composants)
  state.py              État partagé UI ↔ DB (polling, mutations)
  header.py             Workspace, switch Kanban/DAG, flot, modales Config/Ticket
  kanban_board.py       6 colonnes + drag & drop HTML5
  dag_view.py           Rendu Mermaid + vagues d'exécution
  ticket_drawer.py      Spec & liens, console live, résultat/fichiers
tests/                  DAG, persistance, orchestration dry-run
```

**Cycle de vie NiceGUI.** Aucune tâche de fond ne touche un élément UI : les agents écrivent
uniquement en base, et un `ui.timer` (0,6 s) détecte les changements (`db.signature()`), met à
jour l'état partagé puis rafraîchit les blocs `@ui.refreshable`. Les logs sont poussés
incrémentalement dans `ui.log`. Cela évite `RuntimeError: The client ... has been deleted`.

---

## Tests

```bash
uv run pytest
```

Couvrent : détection de cycles, ordre topologique, vagues, chemin critique, assainissement
Mermaid, CRUD SQLite, refus de cycle à l'écriture, exécution complète d'un flot dry-run avec
injection du contexte parent, génération de spec.

## Dépannage

- **Fenêtre native absente** : `uv add pywebview` (déjà dans les dépendances) ; sur macOS la
  première ouverture peut demander l'autorisation d'automatisation.
- **Aucun agent ne démarre** : vérifier que le workspace existe (icône ✓ dans le header) et que
  le flot n'est pas déjà en cours ; un ticket `En cours` résiduel est remis en `Prêt` au démarrage.
- **Réinitialiser** : supprimer `~/.cascade/cascade.db` (les tickets) — la config est conservée.
