# C-8 — Clé au sol visible

**Prêt pour la partie de William** (pas livré avant son verdict). Code final `ceed43b2` (branche `wquintal/c-8-cle-visible`), contrôle rapide découpé **complet vert sur ce SHA** (ovh, cible froide `~/alacod-target-c8`, profil `headless`) ; captures faites.
- Jouer : `make play_scenario SCENARIO=cle_visible_deux_joueurs` (image ×2) puis `cle_visible_un_joueur` (marqueur de repli).
- Captures (VPS, rendu hors écran sous Xvfb `:99`, `play_scenario --capture --every 1`, `ffmpeg -framerate 8`, 25 s chacune) : `docs/taches/rapports/preuves/c-8/cle_visible_deux_joueurs.mp4` (la clé `cle_image` : image dorée à anneau ×2 entre les joueurs dès la mort du porteur, disparue à la prise, HUD « Clés : cle_image ») et `cle_visible_un_joueur.mp4` (marqueur de repli doré, disparu à la prise, « Clés : cle_test ») ; images relues aux frames 90 (clé au sol) et 160 (après prise).

- **Existait** : `spawn_key_pickup` (`crates/game/src/keys.rs`) ne posait aucun visuel ; aucun champ de contenu ne donnait une image à une clé au sol.
- **Manquait** : une référence visuelle en données par id de clé d'équipe, un repli lisible, un contrôle qui échoue si une clé vivante n'a pas de visuel, le lint.
- **Ajouté** : entrée `key/<id>` puis `key` de `sprites.ron` + `display_scale: Some(f)` (§ 134) ; `game::key_visuals` (décision hors rendu `KeyVisual`) ; `world_sprites::attach_key_visuals` (présentation) ; marqueur par défaut ; invariant `cle_visible` ; avertissement `KeyWithoutVisual` et erreur `display_scale` ; testbed `cle_image` + 2 scénarios ; 4 fixtures de lint.

## Conception

- **Fichier de données** : la table `SpriteSheet` existante (`sprites/sprites.ron`, déjà « comme les autres objets au sol », avec sa surcharge locale) plutôt qu'un nouveau kind. `alacod describe SpriteSheet` montre `display_scale` par le schéma (`SpriteSheetEntrySchema`), vérifié par `describe_sprite_sheet_shows_the_display_scale_field`. Le facteur multiplie l'échelle de la feuille, il ne la remplace pas.
- **Ce que prouve chaque contrôle** : l'invariant `cle_visible` du runner prouve la **décision** (`KeyVisual` présent sur toute `KeyPickup` vivante, vrai en headless, à un et deux joueurs, comme `animation_vivante`, § 122). Le **dessin** est prouvé par les tests `world_sprites::key_tests` (marqueur : taille × facteur, une seule fois ; image : feuille chargée → un enfant `Sprite` d'atlas à l'échelle `feuille × display_scale` ; feuille déclarée non chargée → rien tant qu'elle manque, puis l'image à son arrivée) et par la capture (à faire).
- **Disparition à la prise** : `despawn_rollback` marque le parent **et ses enfants** `RollbackDespawned` (bevy_ggrs 0.22, `insert_recursive`) : les sprites enfants sont désactivés avec la clé. Le système `hide_despawned_keys` du premier jet était donc sans effet (revue P3.1) : supprimé, pas de code mort. À constater à la capture.

## Preuves (ovh, `~/orca/runs/alacod/logs/`)

| Preuve | Résultat | Journal |
|---|---|---|
| Rouge sur `65b38aaa` (invariant + scénarios, sans décision) | `cle_visible_deux_joueurs` : « invariant cle_visible : frame 35 … net_id 28 n'a aucun visuel » à chaque frame de la clé | `c-8-rouge.log` |
| Vert sur `2a689bde` | `key_single_pickup`, `key_carrier_coop` (2 joueurs, repli, traces d'avant inchangées), `cle_visible_un_joueur` (1 joueur, repli), `cle_visible_deux_joueurs` (2 joueurs, image ×2) : 5 passés | `c-8-vert-1.log`, `c-8-bless.log`, `c-8-vert-2.log` |
| Familles touchées | 34 scénarios (`key_*`, `door_*`, `sortie_porte*`, `interieur_porte*`, `combat_cle*`, `combat_porte*`, `secret_wall*`, `grid_treasure_key`, `bot_isaac_key`, `cle_visible_*`) verts, aucune trace modifiée | `c-8-familles.log` |
| Traces | seules `cle_visible_un_joueur.trace` et `cle_visible_deux_joueurs.trace` sont neuves ; aucune `.trace` existante modifiée | `git status` |
| `make check_sim_boundary` | OK : 13 crates, 2 en dette D69 | `c-8-sim-boundary.log` |
| **Contrôle rapide découpé** sur `00dab1a8` (premier jet) | vert : `make format test_tools check_forbidden check_rollback_registration check_sim_boundary lint check_integration` code 0 (1519 s), `test_crates` découpé code 0 (1616 s), 62 binaires, 0 échec | `c-8-check-rapide-00dab1a8.log` |
| **Contrôle rapide découpé complet sur `ceed43b2`** (SHA final, après suppression de `hide_despawned_keys`) | vert : `make` sans `test_crates` code 0 (2456 s), `test_crates` découpé code 0 (1535 s), 62 binaires, 0 échec | `c-8-check-rapide-ceed43b2.log` |
| Capture | build `play_scenario --features render --profile headless` (36 min), deux captures, relues image par image | `c-8-capture.log`, `preuves/c-8/*.mp4` |
| Corrections de revue | voir le journal | `c-8-corrections-0f8093b7.log` |

**Disque** : premier contrôle (`00dab1a8`) : creux **40 Go libres**, 34 Go en fin de corrections ; contrôle complet `ceed43b2` à froid : départ 59 Go, creux **45–46 Go** (contrôle puis build rendu), 43 Go après les captures ; arrêt dur fixé à 32 Go, jamais atteint.

## Réserves

1. Captures en profil `headless` + `render` (pas `release`), à 8 images/s ralenties ; la couleur et la netteté du jeu en fenêtre réelle restent à voir par William.
2. `clippy` n'est pas installé sur le toolchain actif d'ovh (nightly) : `make format` et `alacod lint` (le `lint` du Makefile) ont tourné, pas `cargo clippy -D warnings`.
3. (P3.2) La décision du visuel est figée à la pose : un rechargement à chaud du `Registry` ne met pas à jour les clés déjà au sol (éditeur seulement).
4. (P3.3) Deux sources pour un même fichier : le `Registry` décide (`key_visuals`), `GlobalAsset.spritesheets` dessine ; cohérent tant que `sprites.local.ron` passe par les deux (S1-8, non vérifié). Une entrée sans calque `body` est dessinée par le marqueur sans avertissement de lint.
5. (P3.5) Le plan dit `Added<KeyPickup>` ; le code utilise `Without<KeyVisual>` (une clé recréée par un rollback est redécidée) : écart voulu, documenté § 134.
6. Collision de numéro : C-7 porte aussi un § 134 ; le second mergé renumérote en § 135 (rapport, `CLAUDE.md` et commentaires de code `§134`).
