# C-9 — Ligne de tir et repositionnement

**Prêt pour la partie de William** (pas livré avant son verdict). Branche `wquintal/c-9-ligne-de-tir`. Champ : règle de behavior **`ClearShot(radius, speed, max_frames)`**, à lister avant `Shoot` et `Chase` ; opt-in (absente : aucun bit ne change). État au 29 nov : scénarios rouges puis verts à un et à deux joueurs, suite de scénarios complète rejouée sans trace modifiée (voir « Preuves »). **Reste** : contrôle rapide découpé complet, capture (build avec rendu), relecteur.
- Jouer : `make play_scenario SCENARIO=ligne_tir_bouchee` (puis `ligne_tir_temoin` : même carte, sans la règle, le tireur tire dans la caisse). Un tireur de `1837` : le volontaire derrière le rocher de l'extérieur.
- Écart au plan § 6 (écrit au § 136 de `docs/conventions.md`) : déplacement en **trajet droit** vers la position choisie, **pas par le champ de flux**. Raison : le champ de flux mène au joueur le plus proche, donc droit dans la caisse qui bouche la ligne, et ne sait pas aller à un point choisi. Accepté par le coordinateur le 28 nov à deux conditions, tenues : un candidat dont le segment depuis le tireur n'est pas libre est **écarté** (murs : `line_of_sight` et `body_cells_free` ; couverts : `cutting_cover` sur le segment du centre et corps entier échantillonné tous les 4 unités contre couverts et décors solides) ; scénario `ligne_tir_mur` et test unitaire du candidat refusé par le terrain.

## Constat et conception

- **Existait** : `shoot_ready` (`rules.rs`) ne teste aucune ligne ; `FlowFieldCache::line_of_sight` ne voit que les murs ; `shelter::cutting_cover` (X-6c) teste un segment contre les couverts.
- **Ajouté** : `Behavior::ClearShot` (fin d'enum), `shelter::find_clear_point` / `clear_with_margin` (pures, `Fixed`), état `BehaviorRuntime::shot: ShotPhase { Idle, Moving, Retry }` (haché seulement posé : aucun hash existant ne bouge), miroir de contenu, lint, `describe`.
- **Règle** : se déclenche quand l'un des deux segments tireur → joueur ciblé (centre du corps, origine des balles = la position) est coupé par un `Cover`, à portée du `Shoot` de la liste, hors salve en cours ; tant qu'elle est retenue `Shoot` ne l'est pas. Candidats : 6 distances × 8 directions = 48 (`Fixed`, ordre fixe) ; retenu : à portée de tir, **deux lignes dégagées avec marge de 10 unités** (`CLEAR_MARGIN`), corps d'arrivée et trajet libres, terrain libre ; le plus proche, égalité (1/16) départagée par `x` puis `y`. Aucune position, ou non atteinte en `max_frames` : la règle se retire 30 frames, le comportement d'avant reprend.
- **Deux faits mesurés au premier lancement** (journaux `c-9-ligne-run*.log`) : (1) un `couvert_fragile` **non solide** ne bloque pas les corps (le témoin traversait la caisse) : les scénarios utilisent `decor_solide_fragile` (solide **et** couvert, le « rocher ») ; (2) une flèche qui rase le coin d'un couvert à 4,5 unités s'y arrête, et elle naît à la **position** du tireur, pas au centre de son corps : d'où les deux lignes et la marge de 10 (`CLEAR_MARGIN`, première version à 4 : une flèche encore perdue dans la caisse à un et deux joueurs).

## Tableau avant / après (même scénario, même carte, même tireur sauf la règle)

« Avant » = `tireur_ligne` **sans** `ClearShot` (journal rouge `c-9-rouge-*.log`), c'est-à-dire exactement les règles de `main` pour ce tireur : sur `main` la règle n'existe pas, et aucune trace existante ne bouge (suite complète) ; une mesure sur un build de `main` n'a pas été faite (build de 35 min et ≈ 12 Go de plus : disque). Cible `decor_solide_fragile` 24 PV, flèche 5 PV, un joueur immobile.

| Scénario | Mesure | Avant (sans `ClearShot`) | Après (`ClearShot`) |
|---|---|---|---|
| `ligne_tir_bouchee` (1 joueur) | santé de la caisse à f259 | 19 (une flèche perdue dedans) | **24** (aucune) |
| | `CoverSight` ligne dégagée | jamais (coupée à f25) | **dès f19** |
| | joueur touché | non (santé 100) | **oui** (`Health` < 100) |
| `ligne_tir_bouchee_deux` (2 joueurs, cible = joueur 1) | santé de la caisse à f259 | 19 | **24** |
| | `CoverSight` ligne dégagée | jamais (coupée à f25) | **dès f5** |
| | joueur 1 touché | non | **oui** |
| `ligne_tir_mur` (côté mur refusé) | ligne dégagée | jamais (coupée à f30) | dès f20 |
| | santé de la caisse à f259 | — | 24 |
| `ligne_tir_sans_point` (rayon 4) | caisse à f259 | 19 (comme le témoin) | 19 : la règle ne prend jamais la main, `Chase` dès f100 |

Précision : le tireur est en `ClearShot` jusqu'à ≈ f30-35 (marge de 10 comprise) puis `Shoot` (f40), contre f20 au duo.

## Preuves (ovh, journaux dans `~/orca/runs/alacod/logs/` du VPS)

| Preuve | Résultat | Journal |
|---|---|---|
| Rouge : `tireur_ligne` sans règle, moteur de la branche | 3 scénarios en échec (caisse touchée, ligne coupée, jamais `ClearShot`) | `c-9-rouge-9ece338f.log` |
| Vert : `ligne_tir_*` (6 scénarios) | attentes vertes, traces neuves écrites (`ligne_tir_*.trace` seulement) | `c-9-ligne-run*.log` |
| Suite de scénarios complète (4 tranches, 2 646 s) sans `BLESS`, engine `9ece338f` | **945 scénarios verts, aucune trace existante modifiée** (`git status` : seulement les 6 `ligne_tir_*.trace` neuves) ; les familles `repli_couvert_*`, `couvert_*`, `tireur_*`, `riposte_*`, `zigzag_*`, `decor_solide_*`, `cle_visible_*` y sont | `c-9-scenarios-complets-9ece338f.log` |
| `make check_sim_boundary` | OK : 13 crates SIM, 2 en dette D69 | `c-9-sim-boundary-9ece338f.log` |
| Tests unitaires `behaviors` | 19 verts, 1 rouge : `plugin_registers_kinds_and_rollback_state` (compte des behaviors 15 → 16) **corrigé après coup, non rejoué** | `c-9-tests-unitaires-9ece338f.log` |
| Tests unitaires `game` (`shelter`), lint `behavior_clear_shot`, `describe_lists_clear_shot` | **non lancés** (fin du créneau) | — |
| Contrôle rapide découpé complet, capture (build avec rendu, ≈ 12 Go de plus que la cible actuelle), relecteur | **à faire** | — |
