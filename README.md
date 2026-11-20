# Cascade

Environnement de développement agentique local : un board Kanban (style Linear/Zed) où
des tickets sont spécifiés, liés en DAG, puis exécutés en cascade par des agents autonomes.
Cascade gère **plusieurs projets** (chacun un dépôt git) et **chaque ticket s'exécute dans son
propre worktree git**, sur sa propre branche `cascade/<ticket>`, pour que les agents parallèles
ne se marchent jamais dessus.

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
uv run pytest                        # 22 tests (DAG, projets, worktrees, i18n, dry-run)
uv run ruff check .                  # lint
```

Les données vivent dans `~/.cascade/` :

- `config.json` — langue, provider, modèle, clé API, projet actif, options (chmod 600)
- `cascade.db` — projets, tickets, dépendances, logs d'exécution
- `worktrees/<clé-projet>/<ticket>/` — un checkout git par ticket (hors du dépôt)

`CASCADE_HOME=/autre/dossier` permet d'isoler ces données (tests, profils).

Au premier lancement, un projet de démonstration (`~/.cascade/demo-project`, dépôt git créé
automatiquement) et quatre tickets liés sont créés pour tester le flot immédiatement.
Relancez avec `--no-seed` pour démarrer sans projet.

---

## Mode Dry-Run

**Activé par défaut** tant qu'aucune clé API n'est configurée (et forçable dans ⚙ Config).
Aucun appel réseau, aucune écriture dans le workspace : les agents Spec/Coder simulent leur
réflexion, lisent réellement l'arborescence du workspace, produisent des specs cohérentes et
des listes de fichiers modifiés, avec des délais asynchrones pour visualiser le flot.

Le bandeau de chaque exécution le rappelle dans la console de l'agent.

## Configurer un vrai modèle

⚙ **Config** → **Langue** (français ou anglais) → Provider (`OpenRouter`, `OpenAI`,
`Anthropic`, `Ollama`, custom) → modèle → clé API (vide pour Ollama local) → éventuellement
`API base` (proxy, vLLM, LM Studio). Désactivez ensuite **Dry-Run**.

Changer la langue enregistre la préférence et recharge l'interface ; logs et specs générées
suivent la langue sélectionnée. Le code est intégralement en anglais, les textes visibles
passent par `i18n.py`.

Les agents utilisent alors `litellm.acompletion` avec tool-calling :

- `list_files`, `read_file`, `write_file`, `run_shell_command`
- chemins confinés au workspace (pas d'évasion `..`, `.git` interdit)
- shell avec timeout et liste noire (`sudo`, `rm -rf`, `mkfs`, `dd if=`, `curl | sh`…)

---

## Workflow

0. **Sélecteur de projet** (header) — ajoutez un dépôt git (nom, préfixe des tickets, dossier,
   racine de worktrees optionnelle). Le board, le DAG et le flot sont toujours cadrés sur le
   projet actif ; le sélecteur permet de basculer instantanément entre projets. Les tickets
   créés dans un projet avant l'introduction du multi-projet sont rattachés automatiquement à
   l'ancien workspace au premier démarrage.
1. **+ Nouveau ticket** — titre, intention brute, agent cible (`Spec`, `Architect`, `Coder`, `Reviewer`).
   Le ticket appartient au projet actif ; son code prend le préfixe du projet (`API-1`, `WEB-2`…).
2. Ouvrir la carte → **✨ Générer la Spec (Agent)** : l'agent inspecte le dépôt du projet et rédige
   Contexte technique / Plan / Fichiers cibles / Critères d'acceptation.
3. Éditer la spec, choisir les **dépendances** du même projet (les cycles et les liens
   inter-projets sont refusés), puis **Valider & Passer à Prêt**.
4. **▶ Lancer le flot** : le moteur trie le DAG, lance en parallèle les tickets `Prêt` dont tous
   les parents sont `Terminé`, réévalue le graphe à chaque fin, et injecte aux enfants le résumé
   et les fichiers modifiés des parents.
5. À l'exécution, Cascade crée (ou réutilise) le **worktree du ticket** : branche `cascade/<code>`
   dans `~/.cascade/worktrees/<clé-projet>/<code>/` (ou la racine configurée sur le projet).
   La branche d'un ticket enfant est créée **depuis la branche de son parent**, donc il hérite
   du travail déjà livré en amont. L'agent travaille exclusivement dans ce checkout ; le chemin
   et la branche sont affichés dans l'onglet **Résultat**.
6. `Auto-validation` ON → `Terminé` ; OFF → `En revue` (le flot se met en pause jusqu'à
   validation humaine dans l'onglet **Résultat**).

Cascade ne fusionne pas automatiquement : le travail de chaque ticket reste sur sa branche
`cascade/<code>`, à relire puis merger (fast-forward possible dans l'ordre du DAG).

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
i18n.py                 Catalogues FR/EN + helper `t()` pour tous les textes visibles
core/
  models.py             ORM SQLAlchemy + DTOs Pydantic partagés (Projet, Ticket, worktree)
  database.py           SQLite async/aiosqlite, projets, CRUD, logs, migrations, seed
  dag_engine.py         Tri topologique, cycles, vagues, chemin critique, Mermaid
  worktrees.py          Cycle de vie git worktree : création/réutilisation/nettoyage
  orchestrator.py       Flot asyncio : parallélisme, réévaluation, contexte parents
agents/
  tools.py              Outils sandboxés + schémas de tool-calling
  base_agent.py         Boucle ReAct/LLM, streaming de logs vers l'UI
  spec_agent.py         Exploration du dépôt + rédaction de specs
  dev_agent.py          Coder / Architect / Reviewer
ui/
  theme.py              Design system sombre (tokens, CSS, composants)
  state.py              État partagé UI ↔ DB (projets, polling, mutations)
  header.py             Sélecteur/création de projet, switch Kanban/DAG, flot, réglages
  kanban_board.py       6 colonnes + drag & drop HTML5
  dag_view.py           Rendu Mermaid + vagues d'exécution
  ticket_drawer.py      Spec & liens, console live, résultat/worktree
tests/                  DAG, persistance, isolation multi-projets, worktrees, i18n, dry-run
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
Mermaid, CRUD SQLite, isolation multi-projets (codes, stats, dépendances inter-projets
refusées), création/réutilisation d'un worktree par ticket, exécution complète d'un flot
dry-run avec injection du contexte parent, génération de spec, adoption d'une base mono-
workspace existante, complétude et cohérence des catalogues de traduction.

## Dépannage

- **Fenêtre native absente** : `uv add pywebview` (déjà dans les dépendances) ; sur macOS la
  première ouverture peut demander l'autorisation d'automatisation.
- **Aucun agent ne démarre** : vérifiez qu'un projet est sélectionné et que son dossier existe
  (icône dossier du header), et que le flot n'est pas déjà en cours ; un ticket `En cours`
  résiduel est remis en `Prêt` au démarrage.
- **Worktree impossible** : le projet doit être un dépôt git avec au moins un commit. Créez-le
  via le dialogue projet (initialisation automatique) ou `git init && git commit --allow-empty`.
  En attendant, l'agent s'exécute dans le dépôt principal avec un avertissement dans la console.
- **Réinitialiser** : supprimer `~/.cascade/cascade.db` (projets et tickets) et éventuellement
  `~/.cascade/worktrees/` — la config est conservée.
