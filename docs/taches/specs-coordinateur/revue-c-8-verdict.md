# Revue C-8 « Clé au sol visible » — verdict

**MERGE APRÈS CORRECTIONS** (aucun P1 ; 2 P2 de preuve/rapport à lever avant merge)

Relu : `origin/wquintal/c-8-cle-visible` @ `00dab1a83383a391df8639889d4eaec8572c50a0`, base `origin/main` `2e24d77e`. Lecture seule, aucun cargo : tout ce qui suit est lu dans le diff et dans bevy_ggrs 0.22.0 (registre cargo), pas exécuté par moi.

## 1. Frontière et déterminisme — OK
- `decide_key_visuals` : `PreUpdate .after(RunGgrsSystems)` (`keys.rs` +6) ; `attach_key_visuals` / `hide_despawned_keys` : `Update` (`world_sprites.rs`, `WorldSpritePlugin`, installé dans `core.rs:323`, présentation). Rien dans `GgrsSchedule`, aucun enregistrement rollback, `KeyVisual`/`KeyDrawn` non rollback donc hors checksum/snapshot. `key_visuals` est dans `game` (pas `SIM`). L'invariant lit `KeyVisual` en lecture seule.
- Traces : seules 2 fichiers `A` (`cle_visible_un_joueur.trace`, `cle_visible_deux_joueurs.trace`) ; aucun `M`/`D` sur une `.trace`. `animation_invariant.rs` met `cle_visible: false` (littéral de struct), neutre.
- Pas de nouveau type sous checksum, donc pas de piège de parité.

## 2. Rollback / despawn différé — OK, avec une réserve (P3)
- bevy_ggrs 0.22.0 `snapshot/despawn.rs:56` : `register_disabling_component::<RollbackDespawned>()` ; `despawn_rollback` fait `insert_recursive::<Children>(RollbackDespawned)` (l. 136) : le **parent ET ses enfants** reçoivent le marqueur ; `resurrect_entities` (l. 66-88) le retire de toutes les entités marquées.
- `gone: Query<&KeyDrawn, With<RollbackDespawned>>` : une query qui nomme le composant désactivant échappe au filtre par défaut → atteint le parent désactivé [INFERENCE sur la règle exacte de bevy 0.19, non compilé ici ; à prouver par un test `World` : spawn clé + `KeyDrawn`, `insert(RollbackDespawned)`, `run_system_once`].
- Résurrection : la clé garde `KeyVisual` + `KeyDrawn` (composants non rollback, entité jamais détruite) → pas de redessin, donc **pas de doublon d'enfants**. Clé réellement détruite puis recréée par le snapshot (frame confirmée) : nouvelle entité sans `KeyVisual` → redécidée puis redessinée ; anciens enfants partis avec le parent. OK.

## P1
Aucun.

## P2
1. `docs/taches/rapports/c-8-cle-visible.md` l.3 : l'en-tête dit « code écrit, jamais compilé ni joué : aucun cargo cette nuit » alors que le tableau « Preuves » cite rouge/vert/familles/tests sur ovh (journaux `c-8-*.log`). Contradictoire ; corriger l'en-tête et dire exactement ce qui a tourné (SHA, commandes). Aussi « Reste à prouver » : contrôle rapide découpé et **capture de 20 à 60 s** exigés au § 6 (`plan-1837-cli.md:294`) ne sont pas faits ; à produire ou à acter explicitement en réserve avant merge (acceptation D2).
2. `crates/scenario/src/invariants.rs:130-143` (+ rapport « Conception ») : `cle_visible` prouve une **décision** (`KeyVisual` présent), pas un visuel **dessiné** (en headless pas de `Sprite`). Le rouge sur `65b38aaa` ne prouve que « sans `decide_key_visuals` ». Un `attach_key_visuals` jamais lancé, une entrée déclarée dont la feuille ne charge pas (`continue` silencieux, `world_sprites.rs` ~l.1060 : la clé reste sans dessin à jamais, invariant vert), ou `WorldSpritePlugin` absent d'un jeu passeraient. Le § 6 demande « contrôle de présentation qui échoue si une `KeyPickup` vivante n'a pas de visuel » : acceptable en lecture stricte, mais insuffisant pour « elle se voit ». Correction minimale : un test `game` avec `World` + `attach_key_visuals` couvrant le cas « entrée déclarée, feuille chargée » (image enfant à `scale × display_scale`) et « déclarée, non chargée → repli marqueur après un délai ou avertissement », plus la capture réelle. Les tests `key_tests` ne couvrent que le marqueur ; la branche image n'a aucun test (seul `scaled_sheet` pur).

## P3
1. `world_sprites.rs` (`hide_despawned_keys`, ~l.1068-1090) : les enfants reçoivent aussi `RollbackDespawned` (insert_recursive) donc sont désactivés (non extraits) ; `visibilities.get_mut` sur un enfant désactivé échoue (filtre par défaut, `Allow` absent) → la boucle `gone` est vraisemblablement un no-op et la justification (« sprites resteraient affichés ») fausse [INFERENCE]. Soit supprimer (code mort), soit prouver par test avec `Allow<RollbackDespawned>`. Aucun test ne couvre ce système.
2. `key_visuals.rs` : décision figée à la pose ; un rechargement à chaud du `Registry` (`content_hot_reload.rs`) ne met pas à jour les clés déjà au sol. Mineur (éditeur seulement).
3. `world_sprites.rs` `attach_key_visuals` : le registre (`Registry.sprite_sheets`) décide, la table `GlobalAsset.spritesheets` dessine ; deux sources pour le même fichier. Cohérent tant que `sprites.local.ron` (S1-8) passe par les deux ; à vérifier. Entrée sans calque `body` → `declared` faux → marqueur, bien que `KeyVisual.sheet` soit `Some` (invariant vert, rendu repli) : sans gravité, mais pas d'avertissement lint.
4. `describe` : `display_scale` n'est montré que par le schéma `SpriteSheetEntrySchema` (`registry.rs` +4) ; aucun test ne vérifie la sortie de `alacod describe SpriteSheet`. Ajouter une assertion si le § 6 l'exige strictement (« `alacod describe` montre le champ » est cité dans le plan).
5. Le plan dit `Added<KeyPickup>` ; le worker utilise `Without<KeyVisual>` (plus robuste au rollback) : écart justifié, déjà documenté § 134.

## 3. Justesse — OK
- Ordre `key/<id>` puis `key` identique pour décision (`key_candidates`) et lint (`reach.rs`). Registre absent → marqueur ; clé sans `carries_key` (posée par scénario/script) → `resolve` ne dépend pas du porteur, marqueur si rien. Feuille déclarée non chargée → attend (cf. P2.2).
- Échelle : `scaled_sheet` multiplie `sheet.scale`, test `the_display_scale_multiplies_…` échoue si le facteur est oublié (1,5 × 2 = 3 ; marqueur 12×6 × 2). Prouve la fonction pure, pas son appel dans `attach_key_visuals` (branche image non testée, cf. P2.2).

## 5. Lint — OK
`display_scale` ≤ 0 / non fini : `OutOfRange` (`lint.rs`) ; `KeyWithoutVisual` avertissement (`reach.rs`) ; 4 fixtures + `c_8_cle_visible_fixtures.rs` (manquant, spécifique, général, mauvaise échelle). `display_scale` NaN/inf non testé (sans gravité).

## 6. Docs — OK
`docs/conventions.md` § 134 (+12 l.) et 1 ligne `CLAUDE.md` (limite respectée). Contenu : testbed neutre (`cle_test`, `cle_image`, `porteur_cle_image`), rien de 1837.
**Collision de numéro** : la branche non mergée `origin/wquintal/c-7-manette-diagnostic` porte aussi `## 134` (`docs/conventions.md:9389`) ; C-8 aussi (l.9389). Le second mergé renumérotera en § 135 (réfs dans le rapport, le CLAUDE.md et les commentaires de code `§134` à mettre à jour).
