# CLAUDE.md - Alacod Engine Context

## Vision

Alacod est un **engine 2D modulaire** pour roguelikes/shooters inspiré de :
- Binding of Isaac
- Enter the Gungeon
- Nuclear Throne
- Call of Duty Zombies

L'objectif est de créer un moteur **data-driven** où les comportements sont définis en fichiers RON et assemblés à partir de modules codés dans l'engine.

Le plan de l'engine (écart avec les jeux de référence, architecture cible, jalons par clones, tests) est dans `docs/plan-engine.md` ; les tâches, les voies parallèles et l'ordre de merge dans `docs/taches.md`. Les conventions (LDtk, sprites, dossier de jeu, checklist d'un vocabulaire) sont dans `docs/conventions.md`.
L’état courant et les critères de sortie (run accessible, P2P intégré, performance, revue humaine)
sont synthétisés dans `docs/etat-engine.md` ; les matrices du plan décrivent l’écart initial.

## Architecture Data-Driven

### Philosophie
- **Code = Behaviors/Systems** : L'engine fournit des behaviors réutilisables
- **RON = Configuration/Assembly** : Les designers assemblent les behaviors sans coder
- **Plugins = Extensions** : Nouveaux behaviors peuvent être ajoutés via plugins
- **Jeux externes (1837 et les jeux créés par `alacod new`)** : leur contenu (personnages, ennemis, armes, sprites, cartes, réglages, noms)
  vit dans **leur** dépôt ; `alacod` ne reçoit que des blocs de logique génériques (verbes, behaviors, composants, outillage), testés avec le
  contenu générique du testbed et des noms neutres (William, 2026-10-26). Engine, contenu ou plugin de jeu : `docs/plan-engine.md` §4.8.

### Pattern Actuel (Armes)

```ron
// weapons.ron - Exemple de composition
"shotgun": (
    config: (
        firing_mode: Shotgun(pellet_count: 8, spread_angle: "0.4"),
        bullet_type: Piercing(damage: "10.0", penetration: 1),
        // ...
    )
)
```

Les enums `Shotgun`, `Piercing`, `Combo`, etc. sont des **behaviors** codés en Rust.

## Contraintes Techniques

### Déterminisme (GGRS Rollback) - RÈGLES CRITIQUES

Le rollback GGRS exige que **tous les clients produisent exactement les mêmes résultats** pour les mêmes inputs. Toute source de non-déterminisme cause des desyncs.

#### 1. Fixed-Point Math UNIQUEMENT
```rust
// ❌ INTERDIT - f32/f64 dans GgrsSchedule
let speed: f32 = 10.0;
let pos = pos + Vec2::new(speed, 0.0);

// ✅ CORRECT - Fixed point
let speed: Fixed = fixed_math::new(10.0);
let pos = pos + FixedVec2::new(speed, Fixed::ZERO);
```

#### 2. Itération Ordonnée par GgrsNetId - OBLIGATOIRE

**JAMAIS** itérer sur une Query sans ordonner si le résultat affecte le rollback.

```rust
// ❌ INTERDIT - Ordre non-déterministe
for (entity, component) in query.iter() { ... }
for item in query.iter().next() { ... }  // Sélection aléatoire!

// ✅ CORRECT - Utiliser les macros (GgrsNetId DOIT être en premier dans la Query)
use utils::{order_iter, order_mut_iter};

// Query avec GgrsNetId EN PREMIER
Query<(&GgrsNetId, Entity, &mut Transform, ...), With<Enemy>>

for (net_id, entity, transform, ..) in order_iter!(query) { ... }
for (net_id, entity, mut transform, ..) in order_mut_iter!(query) { ... }
```

#### 3. JAMAIS Entity.to_bits() pour Ordonner

```rust
// ❌ INTERDIT - Entity IDs diffèrent entre clients!
entities.sort_by_key(|e| e.to_bits());

// ✅ CORRECT - Utiliser GgrsNetId.0
entities.sort_by_key(|(net_id, _)| net_id.0);
```

#### 4. Sélection Déterministe (Plusieurs Candidats)

Quand on doit choisir UN élément parmi plusieurs (ex: joueur le plus proche):

```rust
// ❌ INTERDIT - Premier dans l'ordre arbitraire
let target = player_query.iter().next();

// ✅ CORRECT - Trier puis prendre le premier
let mut players: Vec<_> = player_query.iter().collect();
players.sort_by_key(|(net_id, _)| net_id.0);
let target = players.first();

// ✅ CORRECT - Tie-breaking déterministe pour "plus proche"
let should_update = match &closest {
    None => true,
    Some((closest_id, closest_dist)) => {
        distance < *closest_dist ||
        (distance == *closest_dist && net_id.0 < closest_id.0)  // Tie-break par net_id
    }
};
```

#### 5. Collections Déterministes

```rust
// ❌ INTERDIT - HashMap/HashSet ont un ordre d'itération aléatoire
use std::collections::{HashMap, HashSet};

// ✅ CORRECT - BTreeMap/BTreeSet garantissent l'ordre
use std::collections::{BTreeMap, BTreeSet};

// Note: Les types clés doivent implémenter Ord
#[derive(PartialOrd, Ord)]  // Ajouter ces derives
pub enum MyType { ... }
```

#### 6. RNG Déterministe

```rust
// ❌ INTERDIT - RNG système
use rand::random;

// ✅ CORRECT - RollbackRng (synchronisé par GGRS)
fn my_system(mut rng: ResMut<RollbackRng>) {
    let value = rng.next_fixed();  // Déterministe
}

// IMPORTANT: Consommer RNG dans un ordre déterministe (après tri par net_id)
```

#### 7. Pas de Conversion f32 dans la Simulation

```rust
// ❌ DANGER - Perte de précision, résultats peuvent varier
let fixed_val = Fixed::from_num(some_fixed_wide.to_num::<f32>());

// ✅ CORRECT - Rester en fixed-point
let fixed_val = Fixed::from_num(some_fixed_wide); // conversion fixe → fixe, sans f32
```

#### 8. Logging Déterministe (pour comparaison des traces)

Les logs GGRS doivent être comparables entre clients. **JAMAIS** logger des valeurs non-déterministes.

```rust
// ❌ INTERDIT - Entity IDs diffèrent entre clients, logs incomparables
info!("Enemy {:?} attacked at frame {}", entity, frame);
info!("Spawned hitbox for entity {:?}", entity);

// ✅ CORRECT - Utiliser GgrsNetId (identique sur tous les clients)
info!("Enemy {} attacked at frame {}", net_id, frame);
info!("Spawned hitbox for {}", net_id);

// ✅ CORRECT - Autres valeurs déterministes acceptées
info!("Player {} attacked", player.handle);  // Handle GGRS
info!("Frame {}: damage {} applied", frame.frame, damage);  // Valeurs de jeu
```

**Pourquoi?** On compare les logs entre clients avec `diff` pour détecter les desyncs.
Si les logs contiennent des Entity IDs, le diff montrera des différences même si la simulation est synchronisée.

#### 9. Despawn différé des entités rollback

Une entité rollback détruite par `despawn()` puis ramenée par un rollback (synctest, prédiction
p2p ratée) est **respawnée avec ses seuls composants rollback** : sans `Sprite`, sans
`CharacterConfigKey`, etc. Elle devient invisible aux systèmes qui exigent ces composants
(ex. `move_enemies`), ce qui change la séparation de ses voisins et fait diverger la simulation.

```rust
// ❌ INTERDIT dans GgrsSchedule - l'entité respawnée après rollback est incomplète
commands.entity(entity).despawn();

// ✅ CORRECT - désactivée tout de suite (invisible aux queries), détruite une fois la frame
// confirmée, ressuscitée intacte si un rollback remonte avant sa mort
use bevy_ggrs::RollbackDespawnCommandExtension;
commands.entity(entity).despawn_rollback();
```

`RollbackDespawnPlugin` est installé par `GgrsPlugin`. Les entités désactivées
(`RollbackDespawned`) sont exclues des queries, des snapshots, du checksum et de la trace :
la simulation se comporte exactement comme avec un despawn immédiat.

#### 10. Format GGRS Trace Logs (pour diff_log Makefile)

Les logs utilisés pour comparaison entre clients doivent suivre un format précis compatible avec `make diff_log`.

**Format obligatoire:**
```
ggrs{f=FRAME system_name key=value key=value...}
```

**Règles:**
1. Préfixe `ggrs{` - requis pour le grep filter du Makefile
2. `f=FRAME` - numéro de frame en premier (requis pour le filtre perl)
3. `system_name` - nom descriptif du système (sans `=`)
4. `key=value` - paires clé-valeur pour les données
5. Fermeture `}` - fin du log

**Exemples corrects:**
```rust
// État de jeu (info! pour événements importants)
info!(
    "ggrs{{f={} wave_system phase=GracePeriod wave={} enemies={}}}",
    frame.frame, wave_state.current_wave, enemy_count
);

// Mouvement IA (trace! pour logs haute fréquence)
trace!(
    "ggrs{{f={} ai_move net_id={} pos=({},{}) vel=({},{})}}",
    frame.frame, net_id.0, pos.x, pos.y, vel.x, vel.y
);

// Événement ponctuel
trace!(
    "ggrs{{f={} ai_attack net_id={} target=window dist={}}}",
    frame.frame, net_id.0, distance
);
```

**Note:** Double accolades `{{` `}}` dans le format string Rust pour produire `{` `}` littéraux.

**Utilisation:**
```bash
# Comparer les logs entre deux clients
make diff_log CID_1=alice CID_2=bob
```

### Checklist pour Nouveau Système GGRS

Le déroulé d'un nouveau vocabulaire (scénario → kind → composants → rollback → RNG → FrameEvents →
traces → vidéo → doc) est dans `docs/conventions.md` §4 ; la checklist ci-dessous (règles GGRS et
pièges) s'applique à chaque système et fait foi pour l'enregistrement rollback.

- [ ] Query a `&GgrsNetId` en PREMIER si itération affecte l'état
- [ ] Utilise `order_iter!` ou `order_mut_iter!` pour itérer
- [ ] Trie par `net_id.0` (pas `entity.to_bits()`) avant traitement
- [ ] Utilise `BTreeMap`/`BTreeSet` (pas `HashMap`/`HashSet`)
- [ ] Tie-breaking déterministe quand plusieurs candidats à distance égale
- [ ] Pas de `.iter().next()` sans tri préalable
- [ ] Pas de `f32`/`f64` - uniquement `Fixed`/`FixedWide`
- [ ] RNG via `RollbackRng` consommé dans ordre déterministe
- [ ] Destruction d'une entité rollback via `despawn_rollback()` (jamais `despawn()`)
- [ ] `rollback_and_trace_resource_no_checksum` (M3-T10, `RunHistory`) : **seulement** pour une donnée dérivée d'un état déjà sous
      checksum et **jamais lue par `GgrsSchedule`** (lecteur hors simulation) ; sinon un desync passerait inaperçu. À lister
      dans `docs/conventions.md` §10 « Exclusions assumées du checksum ».
- [ ] Resource enregistrée avec l'extension `RollbackTraceApp` (`rollback_and_trace_resource`
      / `_debug_resource` / `_copy_resource`), jamais `rollback_resource_with_*` directement
      (un script CI le bloque, voir `scripts/check-rollback-registration.sh`)
- [ ] **Parité des types vides** (mesuré le 2026-10-03, bevy_ggrs 0.22) : un type rollback
      enregistré sous checksum mais porté par **aucune** entité ajoute une `ChecksumPart`
      constante `hash(0u64)`, combinée par XOR → **un** nouveau type vide déplace toutes les
      traces dès la frame 0, **deux** les laissent intactes. Un composant qui n'est posé que sur
      de nouvelles entités (émetteur, statut, grille…) s'enregistre avec la variante **neutre**
      (`rollback_and_trace_resource_neutral`, T1.8 ; `rollback_and_trace_neutral::<C>` pour les
      composants, T1.2) : contribution 0 sans porteur, hash normal sinon. Ne jamais compenser par
      la parité, ne jamais passer en `no_checksum` pour « sauver » les traces.
      Corollaire (T1.3, 2026-10-04) : un type **déjà** enregistré sous checksum sans porteur (ex.
      `Statuses`/`BehaviorState` de T1.0a, en parité) ne doit **pas** passer en neutre quand on lui
      donne enfin des porteurs : la parité se briserait et toutes les traces bougeraient dès la frame 0.
      Le piège ne vaut que pour un type nouveau.
- [ ] **`#[derive(Hash)]` sur un enum à une seule variante n'écrit pas le discriminant**
      (constaté par T1.6, 2026-10-04) : ajouter une **deuxième** variante à un tel enum sous
      checksum (ex. `ExpireAction::Spawn` + `DestroyTerrain`) fait soudain hacher le discriminant
      et déplace les traces de tout porteur dès la frame 0. Remède : `impl Hash` manuel où la
      variante historique garde son hash d'avant (sans discriminant), la nouvelle en ajoute un ;
      le documenter au § conventions de la tâche.
- [ ] **Ajouter un champ à un composant rollback sous checksum** (constaté par M3-T1, `Projectile`) :
      le `derive(Hash)` hacherait le champ de **tous** les porteurs existants et déplacerait toutes les
      traces. `impl Hash` manuel : les champs d'avant dans leur ordre, les champs nouveaux **seulement
      s'ils sont actifs** (valeur non neutre) ; faire de même pour le `Debug` (dump détaillé, preuve §5).
- [ ] **Donnée dérivée non rollbackée** (ex. `CursorPosition`, lue la même frame par un système
      du `GgrsSchedule`) : réécrite **à chaque frame, avant tout `continue`/retour anticipé** du
      système qui l'écrit ; sinon c'est un état caché qu'une frame resimulée lit avec la valeur
      d'une frame plus récente (desync du dash, scénario `dash_aim_change`, 2026-10-03). Les
      scénarios à visée constante ne le voient pas : `fuzz_inputs` (`ALACOD_FUZZ=0:8`) oui ; `ALACOD_FUZZ_BOMBS=1` y joue un
      personnage à bombes (M3-T4, §69).
- [ ] Logs utilisent `GgrsNetId`/`player.handle` (pas `Entity`) pour comparaison
- [ ] Trace logs suivent format `ggrs{{f={} system_name key=value...}}` pour diff_log

### Schedules
- `GgrsSchedule` : Simulation rollback (tout le gameplay)
- `PostUpdate` : Sync visual (`FixedTransform3D` -> `Transform`)

#### Événements dans la simulation
**Jamais de `Message` bevy (`MessageReader`/`MessageWriter`) dans `GgrsSchedule`** : ils ne sont pas
dans les snapshots et leurs curseurs ne sont pas rollbackés. Utiliser `FrameEvents<T>`
(`crates/sim_core/src/frame_events.rs`, réexporté par `game::frame_events` ; `app.add_frame_events::<T>()`) : file vidée au début de chaque
frame (`RollbackSystemSet::FrameStart`), lue par les systèmes ordonnés après l'émetteur.

Les visuels (portes, barres de vie, game over) se **dérivent de l'état** dans `Update`, jamais
d'un événement émis par la simulation : ils restent justes après un rollback.

#### Simulation et présentation
La simulation ne dépend jamais du rendu. Tout ce qui sert à afficher (caméra, lumière, audio,
UI de debug) va dans `PresentationPlugin` (`core.rs`), absent en headless.

`CoreSetupPlugin` (`core.rs`, le point d'entrée de tous les jeux) ajoute deux plugins dans cet ordre
(D69 étape 2, E7) : `CoreSimPlugin` (`core_sim.rs` : plugins de simulation, ressources de session,
**tous les enregistrements rollback**, ordre de `GgrsSchedule`, états, systèmes de session sans socket) puis
`CoreAppPlugin` (`core.rs` : assets, réseau, fenêtre, `PresentationPlugin`, UI de lobby). Un enregistrement
rollback nouveau va **dans `CoreSimPlugin`, avant les cinq de clôture** (`GgrsNetIdFactory`, `FrameCount`,
`FixedTransform3D`, `GgrsNetId`, `RngStreams`, qui ferment la liste) ; `CoreAppPlugin` n'en pose jamais. Un
système de simulation qui doit suivre ou précéder un système d'application se déclare **depuis l'application**
(`app_system.before(sim_system)`), jamais l'inverse. Preuve d'ordre : `make schedule_order_diff` (rollback,
headless) ; `ALACOD_SCHEDULE_ALL=1` ajoute tous les schedules et les paires de systèmes non ordonnés en conflit,
avec et sans `PresentationPlugin` (le tri topologique de bevy ne suit pas l'ordre d'insertion : un plugin déplacé
retourne aussi des paires qu'il ne touche pas, à juger une à une).

Cette frontière est aussi la **frontière de portage console** (décision du 2026-10-03,
`docs/plan-engine.md` §7) : une cible console future (Switch 1/2, PS4/PS5 en officiel) remplacera
ce qui est derrière `PresentationPlugin` — rendu, fenêtre, input, audio, UI — jamais la
simulation. Les crates de simulation (`sim_core`, `combat`, `stats`, `effects`, `behaviors`,
`map`…) ne doivent jamais importer `bevy_render`, `bevy_winit`, `bevy_asset`, `bevy_audio`,
`bevy_ui` ni `winit` : elles ne dépendent de `bevy` qu'en `default-features = false` (ECS seul).

**Contenu lu par la simulation** (D69 étape 2, en cours) : la cible est zéro `Res<Assets<T>>` et zéro `Handle<T>` dans un système de
`GgrsSchedule` ou un créateur de personnage ; atteinte pour les configurations de personnages (E3a), les armes (E3b), l'économie/les power-ups/les vagues (E3c)
et `GlobalAsset` (E3d : ressource d'application, handles de présentation et sources de synchro des enveloppes, lue par aucun fichier de simulation ni par les
lecteurs externes `bots`, `scenario`, `map_ldtk`, `examples` ; `loading_asset_system` ne quitte `Loading` qu'une fois `CharacterConfigs` et `WeaponRegistry` publiés).
La simulation lit une **ressource de donnée** (`BTreeMap`) remplie par
l'application : `CharacterConfigs` (E3a, `character/config.rs`) à partir de l'enveloppe `CharacterConfigAsset`
(`character/config_asset.rs`), `WeaponRegistry` (E3b, `weapons.rs` : `weapons` et `melee`) à partir des enveloppes `WeaponsConfig` /
`MeleeWeaponsConfig` (`weapon_assets.rs`), chacune par un système `PreUpdate.before(bevy_ggrs::RunGgrsSystems)` qui copie ce qui manque
(`WeaponRegistry` : une table vide) et recopie sur `AssetEvent::Modified` (rechargement à chaud). Un personnage porte
`CharacterConfigKey(String)` (non rollback), pas un handle. Une surcharge de scénario se pose **sur la ressource**, après la synchro
(`apply_weapon_overrides` écrit dans `WeaponRegistry`). Les replis des lecteurs (`continue`,
vitesse de repli, défauts de santé, arme inconnue ignorée par un `warn!`) masquent un registre vide : tester la ressource elle-même
(`crates/scenario/tests/character_configs.rs`, `crates/scenario/tests/weapon_registry.rs`).

Économie, power-ups, vagues et équilibrage (E3c) : `EconomyConfig`, `PerksConfig`, `PowerUpsConfig` et `WaveConfig` ne sont plus des `Asset` (enveloppes
`economy_assets.rs`, `powerups_assets.rs`, `waves/assets.rs`, application). La simulation lit `ResolvedBalance` (dont `waves_enabled`, `economy.shells_drop`,
`economy.shop_prices`) et `PowerUpsTable(Option<PowerUpsConfig>)`, remplies à `OnEnter(GameLoading)` par `balance_assets::resolve_balance_system` puis
`powerups_assets::resolve_powerups_table_system` ; le nombre de joueurs vient de `SessionPlayers(u32)` (écrit par l'application, `publish_session_players`),
plus d'`OnlineState` ni de `GggrsSessionConfiguration` dans la simulation. Une surcharge de scénario vise l'**enveloppe** (avant la résolution), jamais `ResolvedBalance`.
Une table vide est masquée par les replis des lecteurs (`let Some(..) else return`) : tester les ressources (`crates/scenario/tests/balance_tables.rs`).

## Headless, trace d'état et déterminisme

Variables d'environnement (natif) :
- `ALACOD_HEADLESS=1` : sans fenêtre ni GPU, une frame GGRS par update. Compiler sans le rendu des
  tilemaps : `--no-default-features` (et `--profile headless` pour la vitesse).
- `ALACOD_INPUT=neutral` : ignore clavier et souris (sinon la position du curseur entre dans l'input) ;
  `ALACOD_INPUT=script:<scénario.ron>` (natif) : chaque joueur local rejoue le `PlayerScript` de son
  handle (preuve p2p avec rollback réel : `tests/scenarios/p2p_smoke.ron`, inputs qui changent sans
  arrêt ; avec `neutral`, les prédictions sont toujours justes et rien n'est resimulé).
- `ALACOD_EDITOR=1` (natif, `make editor`, K5-1, `docs/editeur-vocal.md`, `docs/conventions.md` §84) : mode éditeur ; implique `ALACOD_REMOTE=1`,
  la partie **n'est pas en pause**, le clavier reste la source d'input (un `alacod/input` prend la main par handle, un `input` vide la rend) et
  `check_distance` vaut **0** (même avec `ALACOD_STATE_TRACE` ; un `ALACOD_CHECK_DISTANCE` explicite reste prioritaire). Les commandes qui écrivent
  hors `GgrsSchedule` (`alacod/restart`, `set_modifier`, `clear_modifiers`, `reload_content`) sont refusées en ligne ou à `check_distance > 0`.
- `--sandbox [profil]` (natif, tout jeu, `docs/conventions.md` §87 et §90, `alacod sandbox <jeu> [--profile P] [--detach]`, alias `make sandbox GAME=<jeu> [PROFIL=]`) : bac à sable, l'**arène vide** du jeu (`sandbox.arena` du manifeste : murs et joueur, rien d'autre, écrite par `alacod new-arena` ; repli `generate_template.map`), `RunMode::Sandbox`,
  sans vagues, profil `sandbox/<profil>.ron` (`arene` par défaut) posé par `map_ldtk::game::profile` à chaque entrée en `GameLoading` (donc rejoué par `restart`), mode éditeur et remote allumés, `check_distance` 0 ;
  méthodes `alacod/sandbox_profile` et `alacod/give`. Remplace `character_tester` (retiré). **La commande `alacod` est le point d'entrée unique** (§90) : `alacod sandbox|editor <jeu>` lancent le jeu, `alacod remote …` le pilote
  (`brief`, `give`, `spawn`, `restart`, `reload`, `modifier`, `screenshot`…), `alacod new-arena` écrit l'arène vide, `alacod lint|describe|new-content|test|new` ; `alacod build --web [--serve]` construit la version web d'un jeu (M-1, `docs/conventions.md` §108) ; aucun `make` ni script requis.
  Un jeu créé par `alacod new` l'a **sans code** (`templates/starter` : profil `arene`, `main.rs` inchangé) ; preuve de bout en bout
  `make test_alacod_cli` (`new_game_opens_its_sandbox_without_any_added_code`, §88). `ALACOD_EXIT_AT_FRAME` exige `ALACOD_STATE_TRACE`.
- `ALACOD_INPUT_DEBUG=1` (natif, C-7, `docs/conventions.md` §135) : journalise la manette (nom, mapping) et ses axes/boutons bruts ; avertit une manette muette (Parsec, Steam Input). Présentation seule.
- `ALACOD_MUTE=1` : aucun son de feedback n'est joué (captures, `play_scenario`, suite jouée sur un poste
  de travail) ; le journal `feedback … sound` et les moments clés restent intacts. Présentation seule.
- `ALACOD_INPUT_DELAY=<frames>` (P-1e, `docs/conventions.md` § 125) : délai d'entrée de la session GGRS, prioritaire sur tout défaut ; défauts : **0** hors ligne
  (partie locale : l'appui agit à la frame suivante, comme le banc du labo), 5 en ligne (`args::ONLINE_INPUT_DELAY`), 5 dans les scénarios
  (`Scenario::input_delay` absent : celui de leurs traces ; un enregistrement du client porte le sien).
- `ALACOD_DISCONNECT_TIMEOUT_MS=<ms>` et `ALACOD_P2P_CHANNEL=unreliable` (natif, mesures D87) : remplacent le délai de
  déconnexion GGRS (`p2p::DISCONNECT_TIMEOUT` = 5 s, 2 s avant D87) et ouvrent le canal non fiable (le jeu utilise le canal fiable ;
  les deux pairs doivent avoir le même réglage). Matrice : `scripts/p2p-d87.sh`, silences : `scripts/p2p-silences.py`.
- `ALACOD_STATE_TRACE=<fichier>` + `ALACOD_EXIT_AT_FRAME=<n>` : hash de l'état rollback à chaque frame,
  puis arrêt. `ALACOD_STATE_TRACE_FULL=1` ajoute l'état détaillé pour trouver une divergence. Le log
  final donne le nombre de frames resimulées après rollback (zéro en p2p = run sans valeur).
- En ligne, un `DesyncDetected` GGRS affiche un écran « DESYNC » (plus de partie commune) et, en
  headless, arrête le processus avec le code `SESSION_LOST_EXIT_CODE` (3) : un test p2p qui
  diverge ne peut pas passer pour un succès.

Avant/après un refactoring de la simulation, comparer les traces : elles doivent être identiques.

### Coût du rollback (mesure, jamais dans la simulation)

`utils::snapshot_profile` chronomètre les schedules bevy_ggrs : `SaveWorld` (checksum + clone des
snapshots), `LoadWorld` (restauration) et `AdvanceWorld` (une frame de simulation), et inventorie
les types rollback (porteurs × `size_of`, sans le tas). Toujours actif dans le runner de
scénarios : métriques `save_ms_avg`, `load_ms_avg`, `advance_ms_avg` (et `_max`),
`snapshot_bytes_max`, `snapshot_heaviest`, et `rollback_ms_worst` = restauration + 12 frames
resimulées (`jjrs::p2p::MAX_PREDICTION_WINDOW`), à comparer aux 16,7 ms d'un tick à 60 Hz.
`tests/budgets.ron` accepte `max_rollback_ms` par scénario (même régime que `min_sim_fps`) ;
`make perf_review` échoue sur une hausse de plus de 10 % d'un coût par frame
(`PERF_MAX_ROLLBACK_MS` : plafond absolu). Dans le jeu : `ALACOD_SNAPSHOT_PROFILE=1` (résumé et
types les plus lourds dans le journal à la sortie, repris par le résumé du nightly pour le p2p
réel) ; `ALACOD_SYSTEM_PROFILE=1` ajoute le temps par `RollbackSystemSet` (plus une tranche
`FlowField`), pour savoir où passe la frame. Mesures du 2026-10-15 et dette D70 (champ de flux
reconstruit à chaque changement de case d'un joueur : 9 ms par frame avec quatre joueurs qui
bougent) dans `docs/etat-engine.md`. Dans le runner de scénarios, `ALACOD_SYSTEM_PROFILE=1 ALACOD_SCENARIO=<nom>` imprime
aussi `profil sets : …` (M3-T15, §80). Mesures du poste VPS (2026-10-17/18, M3-T15 ; `bench_tears` : 432 balles, pire rollback
56 ms) et budgets recalibrés au calme (D84 fermée le 2026-10-18, moitié/double de la pire de trois relevés) : `docs/taches/rapports/m3-t15-bench-larmes.md`. Dette D97 : −54 % sur le
pire rollback de `bench_tears` (Mac, relatif ; grille `CollisionGrids::targets`, guidage sans tri, `length*` en entiers au bit près),
à confirmer sur le VPS : `docs/conventions.md` §80, `docs/taches/rapports/dette-d97-cout-larmes.md`.

### Frontière simulation/présentation (prouvée par la compilation)

`make check_sim_boundary` (`scripts/check-sim-boundary.sh`, dans `make check` et la CI) vérifie
que chaque crate de simulation listé `SIM` n'a aucun crate de présentation dans son graphe
(`cargo tree` du crate seul) et que ces crates compilent ensemble en `--no-default-features`
(bevy ECS seul). 13 crates sont `SIM` (dont `combat` et `map`, étape 1 de D69 fermée le 2026-10-18) ;
les crates `PENDING` (`map_ldtk`, `game`) sont la dette D69 (étape 2 : `game_sim`/`game_app`), affichée
sans bloquer ; un crate nouveau doit être classé (échec sinon). Un module qui a besoin de `Sprite`,
`Window`, `KeyCode`, `Visibility`, des assets (`Asset`, `Assets<T>`, chargeurs RON) ou du réseau (socket)
va dans `game` (ou un crate `APP`), jamais dans un crate `SIM` : `combat` ne voit que les types
désérialisés (`WeaponAsset`, `MeleeWeaponAsset` ; leurs enveloppes `Asset` sont dans `game::weapons`),
le sprite d'une balle est posé par `game::world_sprites::attach_bullet_visuals` (`Added<Bullet>`, à partir
de `Bullet` et de `BulletLook`), `FacingDirection`/`AnimationState` sont dans `sim_core::animation_state`.

Étape 2 de D69 (plan `docs/taches/rapports/dette-d69-plan-etape2.md`, fiche `docs/taches/dette-d69-etape2.md`) :
`make probe_game_sim` compile `game` en ECS seul dans une copie jetable et range les fuites par fichier (mesure de
la dette tant que `game` est un crate) ; `make schedule_order_diff BASE=<réf>` prouve que l'ordre des systèmes du
rollback (`ReadInputs`, `GgrsSchedule`, `AdvanceWorld`, `SaveWorld`, `LoadWorld`) et des types rollback n'a pas bougé
(`crates/scenario/tests/schedule_order.rs`). À lancer à chaque refactoring qui déplace de la simulation d'un module
ou d'un crate à l'autre, avec les traces de scénario.

## Scénarios (tests de comportement et de régression)

`crates/scenario` joue des parties scriptées en headless, dans le processus de test :
- `tests/scenarios/<nom>.ron` : map, seed, un script d'inputs par joueur (segments de frames avec
  boutons et visée), nombre de frames, attentes à une frame donnée :
  - Attentes (une seule liste, par tâche ; « continue » = vérifiée à chaque frame ; forme RON
    dans le § de `docs/conventions.md` indiqué, liste à jour et auditée par T1.15) :
    - M0 et M2 (avant M1) : `PlayerAlive`, `PlayerDead`, `WaveAtLeast`, `KillsAtLeast`,
      `WindowsBrokenAtLeast`, `WindowHealth`, `DoorsOpenAtLeast`, `ActiveWeapon`, `Ammo`,
      `AmmoReserve`, `WeaponPickups`, `PowerUpPickups` (T2.5, §14), `PlayerPosition`,
      `BulletsInside`, `Health`, `EntityHealth`, `EntityHits`, `EntityCount`, `Currency`, `Stat`,
      `PlayerDowned`, `PlayerRevived`, `Defeat`, `RunState`, `RunSummary`, `Event` ;
      continue : `NoDamageBetween` (santé du joueur ne diminue pas dans l'intervalle).
    - T1.1 projectiles composables (§16) : `BulletCount`, `HitsAtLeast`.
    - T1.3 statuts (§19) : `HasStatus`, `StatusStacks`.
    - T1.4 behaviors (§22) : `EnemyState`, `EnemyDistance` ; continues : `EnemyContactBefore`,
      `EnemyNeverInWall`.
    - T1.5 variantes (§25) : `EnemyVariant`.
    - T1.6 cavernes (§21) : `CellState` (champ `surface` : T1.7, §26).
    - T1.8 mode `Floors` (§17) : `FloorIndex`.
    - T1.9 horloges (§23) : `Clock`.
    - T1.10 progression et mutations (§27) : `Gauge`, `Level`, `Mutations`.
    - M2-E1 salles (§35) : `RoomState` ; M2-T0b objets (§36) : `HasItem`, `ItemCharge`, `Consumable` ; M2-T5 (§48) : `ItemCount`.
    - M3-T0b contrats objets/santé (§61) : `ItemCount` (existe, §48) ; `Invulnerable(handle, at_frame)` pour les i-frames si un scénario l'expose.
    - M2-T0c boss (§37) : `BossPhase` ; profil (§38) : `ProfileHas`.
    - M3-T0c contrats du monde (§62) : `DoorLocked` ; `EntityCount(kind: Rock)`.
    - M3-T0d familiers et champions (§63) : `FamiliarCount` ; `EnemyVariant` (existe, §25).
    - M3-T7 champions (§72) : aucune attente nouvelle (`EnemyVariant`, `EnemyState`, `EnemyDistance`, `EntityCount`,
      `EntityHealth`, `HasItem`, `BulletCount`, `FamiliarCount` couvrent les onze scénarios).
    - M3-T4 bombes, rochers, piques, mur secret (§69) : aucune attente nouvelle (`Consumable`, `EntityCount(kind: Rock |
      Barrel)`, `EntityHealth`, `Health`, `PlayerPosition`, `DoorLocked`, `EnemyDistance`, `Event(kind: "explosion")` couvrent
      les seize scénarios `bomb_*`, `rock_*`, `secret_wall_*`, `explode_effect`, `spikes_damage`) ; champ de scénario `PlayerScript::bomb`
      (la `BombDef` du joueur, le stock par `items: ["bomb", ...]`, bouton `Bomb` = bit 18, front montant).
    - M3-T5 grille (§70) : `RoomLayout(kind, nth, size: Some((l, h)), touches: [types], apart: [types])` (géométrie
      d'une salle typée relue sur ses bornes : taille en pixels, voisinage par un bord commun ; à employer sur un
      étage unique, les mondes des étages se superposent) ; `DoorLocked` lit désormais `door_lock_at` (étage courant,
      `RoomKindDef::lock_from_floor`) ; aucune autre attente nouvelle (`RoomState`, `BossPhase`, `Consumable`, `Event`,
      `EntityCount` couvrent les scénarios `grid_*` et `key_door_*`).
    - M3-T6 familiers (§71) : `FamiliarDistance` (distance d'un familier à son porteur ou à un autre familier
      du même porteur) ; `FamiliarCount` (§63) compte maintenant de vrais familiers.
    - Suivis Q13, Q17, Q12 et Q10 (`m3-suivis-q10-q12-q13-q17`, §71, §66, §19, §44) : aucune attente nouvelle ; champ de
      scénario `PlayerScript::aim` (`Some(FourWay)` pose la visée à quatre directions, `Some(Free)` retire celle du
      personnage : les scénarios générés d'un jeu à visée `FourWay` l'épinglent) ; `EntityHits`, `EntityHealth`,
      `EnemyDistance`, `HasStatus`, `NoDamageBetween`, `Stat` et `Event(kind: "feedback")` couvrent `familiar_mirror_items*`,
      `aim_four_way*`, `status_charm*` et `transformation_three`/`transformation_two`.
    - M3-T3 cœurs, sous, bombes et clés au sol (§68) : `ExtraHealth` (points de vie d'âme du joueur : `ExtraHealth(handle: 0,
      n: 4.0, at_frame: 110)`, égalité exacte, 0 sans le composant) ; `Consumable`, `Currency`, `Health`, `HudText`
      (source `bombs`) et `ShellPiles` couvrent les autres scénarios (`soul_heart_absorbs`, `heart_full_stays`, `coin_pickup`,
      `bomb_pickup_cap`, `coop_pickups_per_player`, `hit_iframes_isaac`).
    - M3-T1 larmes v3 (§66) : aucune attente nouvelle (`BulletCount` avec filtre `projectile`, `HitsAtLeast`,
      `HasStatus`, `StatusStacks`, `EnemyDistance`, `EntityHealth` couvrent les douze scénarios) ; `Stat`
      résout `Luck` avec la base 0 (`sim_core::stats::default_base`).
    - M3-T0e curses et pools (§64) : `Curse(floor, id: Some("…") | None, at_frame)` (curse de l'étage,
      `run::RunCurses`), `PoolSeen(pool, item, seen, at_frame)` (objet sorti d'un pool à épuisement,
      `items::PoolState`) ; M3-T8 (§73) les remplit (assignation à la génération de l'étage).
    - M3-T9 curses en jeu (§74) : `RoomCount(min, max: Some(n), at_frame)` (nombre de `RoomBounds` du monde, tous
      étages confondus : à employer sur un étage unique) ; `HudText` gagne `empty: true` (le texte de la source est **vide** : une
      source masquée) et la source `curses` ; `Curse` lit maintenant les tirages réels de `game::curses` ;
      moment clé `curse` (curse tirée à l'entrée d'un étage).
    - M3-T10 accomplissements (§75) : `ProfileHas` gagne `achievement: Some("id")` (accomplissement obtenu, `Profile::achievements`),
      `lacks_unlocks` et `lacks_achievements` (absents du profil) ; `HudText(source: "achievements", contains | empty)` (liste des
      accomplissements obtenus à la fin de la run) ; scénarios `achievement_unlocks` et `achievement_not_met` (`profile: true`) ;
      deux runs enchaînées : test `crates/scenario/tests/achievements.rs`.
    - M3-T16 HUD `isaac` (§81) : aucune attente nouvelle ; `HudText` lit les sources `hearts` (« 2,5 / 3 · âme 1 »,
      cœurs en demi-PV), `coins`, `keys`, `bombs`, `item_banner` (nom de l'objet ramassé depuis moins de 3 s, « ??? » sous
      `HideItemNames`), `active_item`/`active_charge`, `minimap` et `curses` (scénarios `isaac_hud_items`,
      `isaac_banner_blind`, `isaac_reliquaire`) ; `ammo` est **vide** pour une arme `Infinite`.
    - M3-T8 pools par type de salle et marché du diable (§73) : `PoolCount(pool, count, at_frame)` (objets **distincts**
      sortis du pool, `items::PoolState`), `ItemsOnFloor(id, count, at_frame)` (objets `id` au sol : le butin d'un boss) ;
      `Shelf` gagne `cost: Some(MaxHealth("2"))` (prix propre du présentoir) ; `Scenario::shop.shelves[].cost` pose un
      présentoir à vie maximale ou à consommable ; `Health`, `Stat(MaxHealth)` et `ExtraHealth` lisent le paiement.
    - M3-T11d1 gabarits, boutique, curses, bombe de départ (§76.4) : aucune attente nouvelle (`EntityCount(kind: Rock)`, `Shelf`, `ShelfCount`,
      `PoolCount`, `Curse`, `Consumable`, `ItemsOnFloor`, `Health`, `Event(kind: "explosion")` couvrent `isaac_shop_buy`, `isaac_bomb_rock`,
      `isaac_spikes`) ; diagnostic ignoré `floor_probe` (`ALACOD_FLOOR_PROBE=<séquence>:<de>-<à>`, plan d'un étage par graine).
    - M3-T11d2 volume de Q1 (§76.5) : aucune attente nouvelle (`HasStatus`, `StatusStacks`, `Stat`, `EntityHits`, `EntityCount`, `FamiliarCount`, `FamiliarDistance`, `ExtraHealth`, `Health`, `BulletCount`,
      `Event(kind: "boss_phase")` couvrent les 91 `item_*`, les `tears_*`, `familiar_*`, `enemy_*` et `boss_colosse`) ; pas d'attente `Shield` (D114).
    - M3-T14 bot `explorateur` v3 pour `isaac` (§79) : aucune attente nouvelle (`DoorLocked`, `Consumable`, `Health`,
      `ExtraHealth`, `Currency`, `Shelf`, `EntityCount(kind: Rock)`, `FloorIndex`, `Event` couvrent les dix scénarios
      `bot_isaac_*`) ; moments clés `door_lock` (mur secret ou porte à clé ouverte), `bomb`, `shelf` ; champ de scénario
      `Scenario::explorer` (politique du bot, `bot.ron` du jeu) ; `PlayerScript::bomb` et `items` donnent la bombe d'essai.
    - M3-T18 intégration (rapport `m3-t18-integration-sortie.md`) : aucune attente nouvelle ; moment clé `variant_death`
      (variante qui disparaît sans changement d'étage : champion tué) ; `alacod-sim --events <dossier>` (moments clés par
      graine) et décomptes `champion_tue`, `rocher`, `curse`, `portail` de `mechanics` ; scénarios `isaac_full_run`,
      `isaac_devil_run`, `isaac_curse_run`, `isaac_duo`, `isaac_quad`.
    - M2-T11 surfaces v2 (§46) : `EntityCount(kind: Barrel | Table)`.
    - M-5 cœur à deux (§113) : aucune attente nouvelle (`PlayerDowned`, `PlayerRevived`, `PlayerAlive`, `PlayerDead`, `PlayerPosition`, `Defeat`, `EnemyDistance`, `Health`
      et `HudText` couvrent les huit scénarios `wisp_*`) ; `HudText(source: "wisp")` lit « FEU FOLLET » / « Reprise 40 % » / « Feu follet allié » ; champ de scénario
      un personnage à `respawn_range` (balise `respawn_beacon`, posée par `characters`) est un point de reprise du feu follet, `character: "wisp_*"` par joueur ; la mort en solo reste la mort.
    - X-6a1 portes à états et clé d'équipe (§117) : `MapDoor(nth, state: Closed | Locked | Open)` (porte de **carte**, triée par `GgrsNetId`),
      `TeamKeys(key, count)` (`run::TeamKeys`), `KeyPiles(count)` (clés au sol, `items::KeyPickup`) ; moments clés `key_pickup`, `key_door`
      (clé consommée), `key_door_open` (clé gardée) et `key_refused` ; `HudText(source: "team_keys")` lit les clés tenues ; personnage `carries_key`.
    - X-6a2 couverts (§118) : `EntityCount(kind: Cover, min, max, at_frame)` (couverts non détruits, `sim_core::cover::Cover`) ; `Health`, `EntityHealth`, `BulletCount`
      (filtre `projectile: Some("arrow")`, `team`) couvrent les neuf scénarios `couvert_*` (témoins `couvert_temoin_prop`, `couvert_arrete_*_temoin`).
    - X-6b charge en zigzag et retour au point de départ (§119) : `EnemyPosition(entity, x_min, x_max, y_min, y_max, at_frame)` (position de l'ennemi, bornes
      inclusives par axe : écart latéral d'un zigzag, retour au point d'apparition) ; `EnemyState` (règle `ReturnHome`), `Health` couvrent les quatre scénarios
      `zigzag_charge_retour`, `zigzag_temoin_droit`, `zigzag_deux_joueurs`, `retour_apres_morsure`.
    - X-6c repli derrière un couvert (§120) : `CoverSight(entity, handle, blocked, at_frame)` (ligne de vue joueur → ennemi coupée par un `Cover`, `blocked: true`, ou dégagée ;
      même test de segment que le behavior `TakeCover`) ; `EnemyState` (règle `TakeCover`), `EnemyPosition` couvrent les six scénarios `repli_couvert_*` (témoin `repli_couvert_temoin`).
    - C-3 décor solide (§132) : aucune attente nouvelle (`PlayerPosition`, `EnemyPosition`, `EnemyDistance`, `EntityCount(kind: Cover)` couvrent les scénarios `decor_solide_*`) ; champ de personnage `solid: true` (avec `prop: true`).
    - C-5 riposte au coup (§133) : aucune attente nouvelle (`EnemyState`, `EnemyDistance`, `EnemyPosition` couvrent les scénarios `riposte_*`) ; champ d'IA `provocation: Some(frames)` (`BehaviorRuntime::provoked`, haché seulement posé).
    - C-8 clé au sol visible (§134) : aucune attente nouvelle (`KeyPiles`, `TeamKeys`, `Event(kind: "key_pickup")` couvrent `cle_visible_*`) ; invariant par défaut `cle_visible` (toute `KeyPickup` vivante a un `KeyVisual`) ; entrée `key/<id>` puis `key` de `sprites.ron`, champ `display_scale`.
    - C-9 ligne de tir dégagée (§136) : aucune attente nouvelle (`EnemyState(behavior: "ClearShot")`, `CoverSight`, `EnemyPosition`, `EntityHealth`, `Health` couvrent `ligne_tir_*`) ; règle de behavior `ClearShot(radius, speed, max_frames)` (`BehaviorRuntime::shot`, haché seulement posé).
    - X-6f changement de niveau par une porte de sortie (§128) : aucune attente nouvelle (`FloorIndex`, `MapDoor`, `TeamKeys`, `KeyPiles`, `PlayerPosition`, `PlayerDowned`, `Health`, `Ammo`, `ActiveWeapon`,
      `EntityCount`, `Event(kind: "floor" | "key_door")`, `HudText(source: "wisp")` couvrent les sept scénarios `sortie_porte_*`) ; champ de porte LDtk `exit_next_level`, champ de séquence `Floors` `exit_by_door` ;
      la relance est le test `crates/scenario/tests/floors.rs` (`la_relance_apres_la_porte_…`).
    - T-3b suites d'intégration (§123) : attentes fines sur `ModelPlayback` (P-1d) : `Clip(who, clip, once, at_frame)`, `ClipProgress(who, min, max, at_frame)`,
      `ClipSpeed(who, min, max, at_frame)` (clip par seconde de jeu, de `at_frame - 1` à `at_frame`), `ModelYaw(who, toward: Direction(..) | Player(n), tolerance_deg, at_frame)` ;
      `TelegraphAim(entity, handle, max_deg, at_frame)` (le cône d'un `Telegraph` suit le joueur) ; `who` : `Player(n)` ou `Entity(Placed(n))`. Champ `Scenario::tags`
      (`["rapide"]` : jeu court de `make check_integration`, dans `check_rapide`, et d'`alacod test --tag rapide`) ; scénarios `tireur_pantin_*` ; gestes depuis l'entrée réelle :
      `crates/scenario/tests/gestes_entree_reelle.rs`.
    - M2-T13 hub (§57) : `HubExit`, `HubVisit` ; `RunUnlocks` (M2-T12, §51).
    - m2-full-run (§57, « Run complète de M2 ») : `EventAfter` (moment clé survenu après une frame) ; moments
      clés `chest`, `arena`, `unlock`, `hub` ; `Scenario::shopping` ; `hub: Some((stay: false, inputs: …))` :
      le runner suit la relance du hub (frames de la run repartent de 0).
    - T1.18 HUD throne (§32) : `HudText` (texte d'une source du HUD, présentation, hors trace).
    - M2-T18 écrans (§56) : `ScreenText` (texte d'une section de l'écran de pause ou de l'inventaire, présentation, hors trace) ; le script `ui:` du scénario joue les actions d'UI (`Toggle(Pause)`, `Down`, `Confirm`…), jamais dans l'input rollback.
    - Réenregistrement : le scénario rejoué depuis son enregistrement garde ses réglages
      (`floors`, `clocks`, `difficulty`, `characters`, `mode`, `progression`, et chaque
      `PlayerScript` sans ses inputs) ; ses attentes y restent vertes
      (`m1_expectations_survive_rerecording`).
  - `weapon_overrides` modifie la taille et le nombre de chargeurs d'une arme pour un scénario ;
    `wave_overrides` la config de vagues ; `powerups` (T2.5) place un power-up à une position et
    une frame exactes (coordonnées en chaînes `Fixed`) ; `powerup_drop_chance_override` (T2.5) force la chance de drop de la table
    `items/powerups.ron` pour un scénario (preuve du chemin « drop à la mort ») ; `characters`
    (T1.13) place un personnage à une position et une frame exactes (variante et équipe
    optionnelles, `docs/conventions.md` §28), désigné ensuite par `EntityRef::Placed(n)`.
  - T1.10 (§27) : `progression` impose une progression du jeu (opt-in, aucune sinon) ;
    `PlayerScript::mutations` impose des mutations avant la première frame. Boutons de choix de
    mutation `ChoiceA`/`ChoiceB`/`ChoiceC` = bits d'input 13/14/15 (`INPUT_CHOICE_A/B/C`,
    touches 1/2/3) ; bits 0–12 : déplacement, recharge, mode, sprint, dash, modificateur,
    interaction, mêlée, crash de debug, lâcher d'arme ; bits 16/17 (M2-T0b, input `u32`) :
    `UseActive` (objet actif) et `Blank` ; bit 18 (M3-T0c, §62) : `Bomb` (touche E), sans effet
    tant que le personnage n'a pas de `bomb`.
  - Format documenté dans `crates/game/src/replay.rs`.
- `tests/scenarios/<nom>.trace` : trace d'état de référence. Toute différence fait échouer le test.
- `tests/budgets.ron` : planchers de non-régression en frames simulées par seconde (défaut et
  surcharges par scénario) et plafonds `max_rollback_ms` (pire rollback, voir « Coût du
  rollback »). Hors budget, `make test_scenarios` avertit ; `make bench` (`ALACOD_BENCH_STRICT=1`)
  échoue.
- `ALACOD_SCENARIO=a,b` (liste ; nom court unique ou id `generated/<jeu>/<nom>`, sans extension ;
  un nom inconnu ou ambigu est une erreur, les métriques utilisent les ids uniques) et `ALACOD_SCENARIO_SLICE=k/n` (tranche k de n, pour jouer la suite par
  lots quand une commande est limitée en durée) ;
- `make test_tools` : contrôles Python sans compilation ; `make test_crates` : tout le workspace
  en headless sans features par défaut (la suite `scenarios` est jouée séparément).
- `scripts/check-forbidden.sh` est strict : exceptions exactes et justifiées dans
  `scripts/determinism-allowlist.json`, aucune nouvelle occurrence implicite.
- `make test_scenarios` (profil `headless`, sans rendu) ; `SCENARIO=<nom>` pour un seul ;
  `BLESS=1` pour réécrire les traces après un **changement de gameplay voulu** (le dire dans le commit).
- `make bench` : lance `test_scenarios`, puis affiche un tableau des métriques (fps, entités, balles, ennemis).
- `make play_scenario SCENARIO=<nom>` : affiche le scénario avec rendu, mêmes inputs.
- Métriques écrites dans `target/metrics/<commit>/metrics.json` et `target/metrics/latest.json` ; 
  visibles sur la page de revue (`make review_videos`, section Performance).

### Invariants vérifiés à chaque frame (sans écrire dans le scénario)

Le runner vérifie automatiquement des invariants de la simulation à chaque frame, sans qu'il faille
les spécifier dans le scénario. Une violation produit une failure « invariant <nom> : frame N : détail ».
Invariants par défaut :
- `sante_bornee` : pour toute entité rollback avec `Health`, `0 ≤ current ≤ max`.
- `net_ids_uniques` : deux entités rollback n'ont jamais le même `GgrsNetId`.
- `joueur_hors_mur` : aucun joueur ne chevauche un collider `Wall`.

Un scénario peut désactiver un invariant par un champ optionnel dans le scénario RON (exemple) :
```ron
Scenario(
    ...
    // Désactiver un invariant pour ce scénario seulement (ex. comportement volontaire pour tester)
    invariants: (joueur_hors_mur: false),
)
```

### Scénarios à quatre joueurs

Deux scénarios de validation à quatre joueurs locaux en synctest (session multi-joueur sur la même machine) :

- **`four_players_idle.ron`** (600 frames) : quatre joueurs immobiles ; les quatre sont vivants aux
  frames 60 et 300, les zombies vont chacun vers le joueur le plus proche par le chemin.

- **`four_players_shooting.ron`** (300 frames) : quatre joueurs tirent chacun dans une direction ;
  chacun consomme ses munitions au même rythme (`Ammo` à la frame 100), les quatre rechargent
  ensemble (frame 285), et les balles restent dans la salle (`BulletsInside`).

Rejouer avec `make play_scenario SCENARIO=<nom>` (avec rendu). Pour regénérer les traces après un changement intentionnel de gameplay : `BLESS=1 SCENARIO=<nom> make test_scenarios`.

### Jouer et enregistrer
- **Contrôle remote** (`game::remote`, `ALACOD_REMOTE=1`) : `make remote` (ou `make remote HEADLESS=1`)
  lance la partie en pause ; `alacod remote` la pilote : `brief`/`state` (joueurs, ennemis
  avec dx/dy, vague, fenêtres, portes), `input Fire --pan 100,0`, `step 30` (avance puis affiche),
  `screenshot`, `save <fichier.ron>`, `pause`/`resume`.
  Mode éditeur (`ALACOD_EDITOR=1`, `make editor`) : partie en marche, clavier conservé ; méthodes `alacod/restart`
  (`--kind`, `--seed`), `alacod/set_modifier` / `clear_modifiers` (modificateur vivant : `modifier --handle 0 MoveSpeed Mul 0.9`,
  `unmodify`), `alacod/reload_content` (`reload`), `alacod/spawn_character`, `alacod/spawn_powerup` et `alacod/spawn_item` (`spawn … --at X,Y | --ahead`)
  (commandes indexées par frame, rejouables et visibles dans `brief`) ; `Registry` rechargé hors lobby (événements d'assets et scrutation des fichiers, 1 s),
  tables dérivées recalculées au `restart`.
- **Enregistrement** (`game::recording`) : les inputs réellement envoyés à GGRS sont capturés à chaque
  frame ; `save` (remote) ou `ALACOD_RECORD=<fichier>` (écrit à la fermeture, ex.
  `make record_session NAME=x`) produit un scénario rejouable. Ajouter des `expect`, puis
  `make test_scenarios SCENARIO=<nom> BLESS=1`.

### Multiplayer (tests P2P par matchbox)

**Test à N joueurs via matchbox** (serveur de signaling allumette) :
```bash
make test_multiplayer TARGET=ldtk_map_explorer N=4
```

`TARGET` (sans défaut) choisit le binaire lancé en `$(TARGET)_matchbox`. La cible généralise le nombre de joueurs : `make test_multiplayer N=2` (défaut) lance 2 instances (alice et bob), `N=4` en lance 4 (alice, bob, charlie, diana), etc. Toutes les instances :
- rejoignent le **même** lobby (`LOBBY`, `test` par défaut) : c'est là que les pairs se trouvent ;
- reçoivent `NUMBER_PLAYER=N` et `PLAYERS="localhost remote…"` (un `remote` par pair) ;
- se lancent à `TIMEOUT` secondes d'intervalle (défaut 10 s), le temps des connexions.
Les cibles `*_matchbox` ouvrent une fenêtre : ce test demande un affichage.

Après que tous les clients terminent :
- Les logs GGRS de chaque client sont filtrés et comparés à `diff_log`
- Chaque joueur doit produire la même trace (desyncs détectés par différences de logs)

Pour utiliser un serveur allumette local (si disponible dans `docker-compose.yaml`) :
```bash
docker compose up -d  # lance le serveur de signaling
make test_multiplayer TARGET=ldtk_map_explorer N=4 MATCHBOX_URL=http://localhost:3536  # URL personnalisée
```

Défaut : `MATCHBOX_URL=wss://allumette.estran.studio` (serveur cloud, `Makefile:22`).

**Sans affichage (VPS, CI)** : les cibles `*_matchbox` ouvrent une fenêtre ; les scripts headless
(`scripts/p2p-lib.sh` en commun) lancent le binaire `--profile headless` : `p2p-stress.sh` (N clients,
rollbacks réels par SIGSTOP, `NETEM=…` pour un réseau dégradé sans root, `EXPECT_FLOORS` pour une
transition d'étage), `p2p-restart.sh` (restart, lobby, hub), `p2p-disconnect.sh` (pair tué en cours
de partie), `p2p-machine.sh` (un client par machine ; `STRESS=1` suspend le client, `MIN_RESIMULATED`), `p2p-d87.sh` (matrice netem des silences),
`p2p-gungeon-inputs.sh` (inputs de bots
`explorateur` figés pour les rejouer en p2p : `ALACOD_SKIP_HUB=1`, `--seed`). Détail, commandes et
résultats : `docs/taches/rapports/m2-p2p-run-complete.md`, `docs/taches/rapports/m2-p2p-deux-machines.md` (x86-64 contre arm64 :
traces identiques ; D87) et `docs/conventions.md` §57. L'ancien nom `allumette.bascanada.org` ne résout plus (2026-10-18) ;
un `matchbox_server 0.0.0.0:<port>` sur l'une des deux machines (`MATCHBOX_URL=ws://<ip>:<port>`) reste une option sans dépendre du serveur public.

### Vidéos (validation visuelle)
`scripts/scenario-video` rejoue les scénarios avec rendu et capture chaque frame (image n = frame n,
960×540 hors écran, indépendant de la fenêtre), puis encode avec ffmpeg :
- `make videos [SCENARIO=<nom>]` (plusieurs : `SCENARIO=a,b` ou `SCENARIO="a b"` ; `DRY_RUN=1` liste
  sans compiler) : une vidéo par scénario + `montage.mp4` (grille), dans
  `target/videos/<commit>/` ;
- `make views SCENARIO=<nom>` : la même partie vue par chacun de ses joueurs (caméra `--follow`),
  côte à côte dans `<nom>.vues.mp4` (toutes les vues ont la même durée ; le `montage.mp4` de
  scénarios différents, lui, prolonge les courts sur leur dernière image) ;
- `make compare_video SCENARIO=<nom> BASE=<réf> [HEAD=<réf>]` : avant/après côte à côte, le même
  scénario joué par le code des deux références (worktree git, target partagé). La référence doit
  contenir `play_scenario --capture`.
- Moments clés : pendant la capture, `crates/scenario/src/events.rs` détecte vague, kills, coups reçus,
  morts, rechargements, changements d'arme, fenêtres cassées/réparées, portes ouvertes, armes lâchées
  et ramassées (pas les armes murales), power-ups (`powerup` : au sol, expiré ; `powerup_pickup` :
  ramassé, avec le joueur) et fin de partie (`victory`, `defeat`, `abandon`, D21) ; écrits dans
  `<scénario>.events.json`, affichés en pastilles cliquables sous chaque vidéo. En test :
  `ALACOD_EVENTS=1 make test_scenarios` les affiche.
- Chaque scénario commence par un commentaire `// À regarder : ...` (ce qu'on doit voir, avec les frames),
  affiché en tête de sa vidéo. Le mettre à jour quand le comportement change.
- `make review_videos [TAILSCALE=1]` : page de revue (`target/videos/index.html`, regénérée après chaque rendu) sur
  http://localhost:8766 : commits et comparaisons, lecture synchronisée image par image, notes par
  vidéo. Servie par `scripts/scenario-review.py --serve` (requêtes Range, requises pour se
  positionner dans les vidéos).

La partie jouée est celle de `games/zombies` (`cargo run -p zombies`, plugin partagé `map_ldtk::game::local::LdtkLocalGamePlugin`).
Tout changement de simulation doit garder les scénarios verts, ou justifier le `BLESS`.

### Caméra : suivi par joueur en ligne
La caméra est configurable dans `games/zombies/assets/camera.ron` via `CameraSettings`. En particulier, le réglage
`online_follow` (deux valeurs : `LocalPlayer` par défaut, ou `AllPlayers`) n'affecte que quand
on est en mode Online (p2p) :
- `LocalPlayer` : la caméra suit le joueur local du client (défaut en ligne, chaque client ne voit que son joueur).
- `AllPlayers` : la caméra cadre tous les joueurs sur le client (local + distants), comme en local.

En Offline (local multi-joueurs ou synctest), c'est `CameraMode` qui décide (PlayerLock/PlayersLock/Unlock).

Dans `play_scenario`, l'option `--follow <handle>` force la caméra à suivre le joueur avec ce handle GGRS
(utile pour les vidéos de validation quand tous les joueurs du scénario sont locaux) :
```bash
cargo run -p scenario --features render --bin play_scenario -- tests/scenarios/two_players_shooting.ron \
  --follow 1 --capture /tmp/out --every 2
```
L'override s'applique avant le réglage `online_follow`.

`room_frame: true` (`camera.ron`, défaut non ; `isaac`, m3-salles-murs-isaac, `docs/conventions.md` §40) cadre la vue sur la salle où se tient la cible : une salle plus petite que la vue (480×288 contre 576×324 à `min_zoom` 0,6) est cadrée au centre, une plus grande suit la cible sans montrer au-delà de ses murs. X-6h (§130) : `room_fit: true` ajuste le zoom pour que la salle tienne à l'écran (caméra fixe par pièce), `room_slide_seconds` règle le glissement d'une salle à l'autre (défauts : rien ne change) ; portes de combat : une porte à serrure déjà ouverte se referme avec la salle, `RoomKindDef::no_rally` désactive le rappel de l'équipe à l'entrée.
Présentation seule : `CameraRooms` est publiée par `map_ldtk::game::rooms::publish_camera_rooms`, `frame_in_room` est pure.

### HUD (Affichage tête haute)

Le HUD est décrit dans un fichier RON (`games/zombies/assets/ui/hud.ron`) et construit automatiquement en UI Bevy.
Il est lié aux données de la simulation par **noms de sources**, sans dépendre du code ou de la simulation.
Absent en headless (la PresentationPlugin n'est chargée que si !headless).

#### Format du fichier de configuration

```ron
(
    widgets: [
        (
            kind: Bar(source: "health"),
            anchor: BottomLeft,
            offset: (16.0, 16.0),
            size: Some((200.0, 12.0)),
            color: Some("#c0392b"),
            font_size: None,
        ),
        (
            kind: Text(source: "wave", prefix: Some("Vague ")),
            anchor: TopCenter,
            offset: (0.0, 12.0),
            size: None,
            color: Some("#ffffff"),
            font_size: Some(20.0),
        ),
        // Plus de widgets...
    ],
)
```

#### Ancrages disponibles

`TopLeft`, `TopCenter`, `TopRight`, `BottomLeft`, `BottomCenter`, `BottomRight`, `Center` (T2.12,
centre de l'écran : l'offset décale depuis le centre). Les offsets (x, y) sont en pixels. Pour
`TopCenter`/`BottomCenter`, l'offset x n'est pas utilisé. Le texte est centré pour les ancrages
centrés, aligné à droite pour les ancrages de droite.

Racine du fichier (T2.12, optionnels) : `font` (police de tous les textes, ex.
`Some("fonts/FiraMono-Medium.ttf")` : la police par défaut n'a pas d'accents), `icons` (icône
par perk) et `names` (nom affiché par arme). Par widget : `background` (`#rrggbbaa`, fond
masqué quand le texte est vide). Format détaillé : `docs/conventions.md` §15.

#### Types de widgets

- `Bar(source)` : barre (`health`, dégradé rouge → vert ; `rads`, T1.18, couleur du RON).
- `Text(source, prefix)` : texte, `prefix` devant la valeur. Pour les sources T2.12 (`perks`,
  `downed`, `powerups`, `prompt`), une valeur vide n'affiche rien, pas même le préfixe.
- `Icons(source)` (T2.12) : rangée de carrés de côté `size.1`, un par entrée de la source
  (`perks`), couleur et étiquette lues dans `icons` (voir `docs/conventions.md` §15).

#### Sources de données

Chaque widget est lié à une source de la liste fermée `content::ui::HUD_SOURCES` : une source
inconnue est une erreur de lint (`UnknownKind`, T1.18) et un `warn!` au chargement.
Les sources du joueur sont calculées par `game::ui::hud_model` (`hud_values`, pure) dans
`HudSnapshot`, aussi en headless (attente `HudText`).

- `health` : ratio et texte du joueur local (`current/max`). Les barres utilisent la ratio pour la largeur et interpolent rouge→vert. Les textes affichent la valeur.
- `wave` : numéro de la vague actuelle (WaveState::current_wave).
- `health`, `wave`, `ammo`, `weapon`, `currency` : lus sur le joueur du HUD (voir plus bas).
  D22 : sans valeur (joueur mort, dont l'entité est détruite ; pas d'arme), `health`, `ammo`,
  `weapon` et `currency` n'affichent **rien**, pas même leur préfixe (avant : « $ » et « ? | ? »).
- `ammo` : munitions du mode actif de l'arme active (`mag_ammo | réserve`, T2.2 : la réserve
  du type de munition de l'arme, `combat::inventory::AmmoReserves`, remplace l'ancien
  `mag_quantity` par arme).
- `weapon` : nom de l'arme active.
- `enemies` : nombre d'entités `Enemy` vivantes.
- `players` : nombre d'entités `Player` vivantes.
- `currency` : solde de points du joueur.
- `perks` (T2.12) : perks possédés (`run::perks::Perks`), une icône par perk avec `Icons`, ou
  les étiquettes séparées par des espaces (« J S ») avec `Text`.
- `downed` (T2.12) : « À TERRE 12 s » (secondes avant la mort par saignement, arrondies
  au-dessus) et « Réanimation 40 % » pendant une réanimation ; le réanimateur voit aussi sa
  progression ; vide sinon.
- `powerups` (T2.12) : une ligne par power-up actif (« Insta-Kill 24 s »), lue dans les
  modificateurs `powerup:<id>` du joueur et nommée par `items/powerups.ron` ; vide sinon.
- `prompt` (T2.12) : interactable que l'appui sur Interaction toucherait (même règle que
  `interaction_detection_system` : surface du collider, portée, ordre `GgrsNetId`) :
  « Ouvrir — $750 », « Acheter fusil à pompe — $1000 », « Munitions … — $500 » (arme déjà
  possédée), « Ramasser … », « Juggernog — $2500 » / « — possédé », « Réanimer »,
  « Réparer » (fenêtre abîmée) ; vide sinon, et vide pour un joueur à terre.
- `rads` (T1.18, §32) : jauge de la progression active, « 5 / 8 rads » (valeur / seuil du
  prochain niveau ; « 12 rads » au dernier) ; en barre, fraction depuis le seuil du niveau
  courant ; vide sans progression.
- `level` (T1.18) : « Niv. 2 » ; vide sans progression.
- `ammo_by_type` (T1.18) : réserve de chaque munition `Custom`, une ligne par type
  (« balles 120 »).
- `statuses` (T1.18) : statuts posés, une ligne chacun (« brulure ×2 · 3 s »).
- `floor` (T1.18) : « Étage 3 » (index + 1), en mode `Floors` seulement.
- `curses` (M3-T9, §74) : id de la curse de l'étage courant (« darkness »), vide sans curse. Les curses
  de présentation masquent des sources : `HideMinimap` vide `minimap`, `HideHealth` vide `health` (texte et
  barre), `HideItemNames` remplace par « ??? » le nom des objets et armes du prompt (`prompt`, hors snapshot).
- `achievements` (M3-T10, §75) : accomplissements obtenus **à cette fin de run** par le joueur affiché (nom du contenu, une ligne
  chacun) ; vide en cours de partie. L'écran de fin les liste sous le résumé. Évalués hors simulation à `Ended`, une fois la fin
  confirmée (`game::profile`), jamais dans `GgrsSchedule` ; la simulation n'écrit que `RunHistory` (rollback sans checksum).
- `wisp` (M-5, §113) : état « feu follet » du joueur affiché : « FEU FOLLET » + « Relève 40 % » (par un coéquipier) + « Reprise 40 % » (à un point de reprise) quand il est
  tombé en feu follet ; « Feu follet allié » (+ « Relève 40 % » qu'il mène) pour son coéquipier debout ; vide sinon. Mode en données du personnage (`wisp: Some(..)`),
  jamais un nombre de l'engine.
- `team_keys` (X-6a1, §117) : clés tenues par **l'équipe** (`run::TeamKeys`, ramassées par n'importe quel joueur), une ligne par id (« cle_a », « cle_a ×2 ») ;
  vide sans clé. Distincte de `keys` (consommable `key` du joueur affiché, salles d'`isaac`). Prompt d'une porte de carte à serrure : « Fermé — clé » sans la clé, « Ouvrir » avec.
- `hearts` (M3-T16, §81) : `Health` + `ExtraHealth` en demi-cœurs (1 PV = ½ cœur, `items::HEART_POINTS`), texte
  « 2,5 / 3 · âme 1 » ; widget `Hearts(source)` (rangée de carrés, demi-cœur à moitié rempli, passe à la ligne,
  couleurs `icons.heart` / `soul_heart` / `heart_empty`) ; vide sous `HideHealth`.
- `coins` (M3-T16) : sous du joueur (comme `shells`, jeux à objets seulement) ; widget `Counter(source)` : carré
  `icons[source]` (`coins`, `keys`, `bombs`) suivi du nombre.
- `item_banner` (M3-T16) : nom du dernier objet ramassé pendant 3 s (`ITEM_BANNER_FRAMES`), dérivé de l'inventaire
  du joueur affiché (`hud_model::ItemBannerState`, présentation seule) ; « ??? » sous `HideItemNames` ; les objets de
  départ ne l'annoncent pas. Le prompt d'un objet au sol (« Ramasser … ») et celui d'une porte à clé
  (« Ouvrir — clé (2) » / « Fermé — clé (0) ») complètent la source `prompt`. `Icons(source: "active_item")` dessine
  l'icône de l'actif ; `room_icons` (racine de `hud.ron`) pose une lettre et une bordure par type de salle sur `minimap`.

#### Écrans : pause et inventaire (M2-T18, test comparatif)

`game::ui::screens` : menu de pause (Échap / Start) et inventaire gungeon (I / Select), navigation
↑ ↓ / D-pad, Entrée / A, Retour / B. Modèle pur commun (`screens::model`), deux rendus au choix par
`ALACOD_SCREENS=custom|hui` (défaut `custom` : fichiers `ui/*_screen.ron` ; `hui` : gabarits
`ui/*_screen.html`, feature `ui_hui`). Présentation seule, la simulation continue pendant qu'un écran
est ouvert. Détail et mesures : `docs/conventions.md` §56.

Le joueur affiché est celui que la caméra suit de force (`--follow <handle>` de
`play_scenario`), sinon le joueur local de plus petit handle. Les cercles de portée restent
dessinés par `interaction_view::display_interaction_prompts` ; le texte du prompt est dans le HUD.

L'écran de fin (`ui/game_over.rs`) affiche le résumé de la run et deux boutons : « Rejouer (R) »
(`RunRequest::Restart`) et « Lobby » (`RunRequest::ToLobby`, T2.12).

#### Surcharge locale du HUD (S1-8)

`games/<jeu>/assets/ui/hud.local.ron` (gitignoré, `docs/conventions.md` §92) remplace `wall_art` et ajoute des `icons` (avec `image`) sur `hud.ron`, pour un pack d'images non redistribuable ; sans lui, le HUD public est lu tel quel.

#### Rechargement à chaud

Quand le fichier `games/zombies/assets/ui/hud.ron` est modifié (feature `native`, file_watcher bevy activé),
l'arbre UI est automatiquement reconstruit. Utile pour l'itération en développement.

### Numérotation des entités (`GgrsNetId`)
Les ids doivent être attribués dans un ordre indépendant du timing et de l'allocation des `Entity` :
trier par une clé de contenu (type, position, level iid) avant `id_factory.next`, et ordonner tout
système qui crée des entités rollback sur `LdtkMapLoadingEvent` `.after(MapNetIdAssignment)`.

## Système IA (En Refonte)

### Problème Actuel
- `ZombieState` hardcode les comportements spécifiques (Window, Player)
- Pathfinding individuel par ennemi (coûteux pour hordes)

### Nouvelle Architecture

#### Flow Field Navigation
```rust
// Shared pathfinding - O(1) lookup per enemy
// GGRS: Utilise BTreeMap pour itération déterministe
#[derive(Resource, Clone)]  // Clone requis pour rollback
pub struct FlowFieldCache {
    pub layers: BTreeMap<NavProfile, FlowField>,
    pub blocked_cells: BTreeMap<ObstacleType, BTreeSet<GridPos>>,
    pub wall_cells: BTreeSet<GridPos>,
    // ...
}

// GGRS: Ord requis pour BTreeMap
#[derive(Hash, PartialEq, Eq, PartialOrd, Ord)]
pub enum NavProfile {
    Ground,        // Respecte tous obstacles
    GroundBreaker, // Ignore obstacles cassables
    Flying,        // Ignore Water/Pit
    Phasing,       // Ignore tout sauf Wall
}
```

#### Obstacles Génériques
```rust
#[derive(Component)]
pub struct Obstacle {
    pub obstacle_type: ObstacleType,
    pub blocks_movement: bool,
    pub allows_attack_through: bool,
    pub breakable: bool,
}

pub enum ObstacleType {
    Wall,      // Jamais cassable
    Window,    // Cassable, permet attaque through
    Barricade, // Cassable, bloque attaque
    Water,     // Bloque Ground, pas Flying
    Pit,       // Bloque tout sauf Flying
}
```

#### Configuration Ennemi (RON)
```ron
// enemies/zombie_runner.ron
(
    movement: (...),
    collider: (...),

    // NEW: AI Configuration
    ai: (
        movement_type: Ground,
        aggro_range: "300.0",
        attack_range: "35.0",

        // Obstacles que cet ennemi peut casser
        can_break: [Window, Barricade],

        // Peut attaquer à travers ces obstacles
        attack_through: [Window],

        // Ignore ces obstacles pour le pathfinding
        ignores: [],
    ),

    // Behaviors additionnels (composables)
    behaviors: [
        ChasePlayer,
        AttackMelee(weapon: "zombie_claws"),
        BreakObstacles,
    ],
)

// enemies/ghost.ron
(
    ai: (
        movement_type: Phasing,  // Passe à travers tout sauf Wall
        ignores: [Window, Barricade, Water, Pit],
        can_break: [],
        attack_through: [Window, Barricade],
    ),
    behaviors: [
        ChasePlayer,
        AttackMelee(weapon: "ghost_touch"),
    ],
)

// enemies/flying_demon.ron
(
    ai: (
        movement_type: Flying,
        ignores: [Water, Pit],
        can_break: [],
        attack_through: [],
    ),
    behaviors: [
        ChasePlayer,
        AttackRanged(projectile: "fireball"),
        KeepDistance(min: "100.0", max: "200.0"),
    ],
)
```

#### State Machine Générique
```rust
#[derive(Component)]
pub enum MonsterState {
    Idle,
    Chasing,
    Attacking { target: AttackTarget, last_attack_frame: u32 },
    Stunned { recover_at: u32 },
    // Extensible via plugin
}
```

### Behaviors Engine (Futur)

Liste des behaviors planifiés :
- `ChasePlayer` - Suit le joueur via FlowField
- `ChaseClosest` - Suit l'entité la plus proche (player ou autre)
- `Wander` - Errance aléatoire
- `Patrol(waypoints)` - Patrouille entre points
- `AttackMelee(weapon)` - Attaque corps à corps
- `AttackRanged(projectile)` - Attaque à distance
- `KeepDistance(min, max)` - Maintient une distance
- `BreakObstacles` - Casse les obstacles sur son chemin
- `FleeWhenLowHealth(threshold)` - Fuit si HP bas
- `CallReinforcements` - Appelle d'autres ennemis
- `Explode(on_death, radius, damage)` - Explose à la mort

## Debug Systems

### Flow Field Visualization
```rust
#[derive(Resource)]
pub struct FlowFieldDebug {
    pub enabled: bool,
    pub show_grid: bool,
    pub show_arrows: bool,
    pub show_costs: bool,
}
```
- Toggle via touche (ex: F3)
- Flèches colorées par distance au target
- Affiche les cellules bloquées en rouge

### Enemy State Debug
- Affiche l'état actuel au-dessus de l'ennemi
- Montre la cible actuelle
- Visualise l'aggro range

## Structure des Fichiers

```
crates/game/src/character/enemy/
├── mod.rs
├── create.rs              # Spawn enemies from RON config
├── spawning.rs            # Spawner logic
└── ai/
    ├── mod.rs             # Re-exports + legacy modules
    ├── pathing.rs         # Cibles et déplacement des ennemis (move_enemies)
    ├── navigation.rs      # [NEW] FlowField, GridPos, NavProfile
    ├── obstacle.rs        # [NEW] Generic Obstacle component
    ├── state.rs           # [NEW] MonsterState, EnemyAiConfig
    ├── behavior.rs        # [NEW] Behavior systems
    └── debug.rs           # [NEW] Debug visualization (F3/F4/F5)
```

## Debug Keys

- **F3** : Toggle Flow Field visualization
- **F4** : Cycle NavProfile (Ground → GroundBreaker → Flying → Phasing)
- **F5** : Toggle Enemy State visualization
- **F6** : étiquettes au-dessus des entités (nom, prix, état ; `ALACOD_LABELS=1` au départ, allumées d'office
  dans `play_scenario --capture` et les vidéos) — langage visuel de `docs/conventions.md` §83
  (avec le flow field actif (F3), F6 bascule aussi sa source IntGrid)
- **F7** : légende des silhouettes et couleurs (widget `Legend` de `hud.ron`)
- **F8** : surcouche du compteur FPS d'affichage et de simulation (S1-5, `crates/game/src/fps_counter.rs`, `docs/conventions.md` § 97) ;
  n'existe que si le compteur est demandé (`?perf=1` dans l'URL du chargeur web, `ALACOD_FPS=1|console` en natif)

## Collision Layers

```
Layer 1: Enemy
Layer 2: Environment
Layer 3: Player
Layer 4: Wall
Layer 5: Window
Layer 6: Bullet
```

Matrix définit qui collide avec qui. Les obstacles ont leur propre layer selon type.

## Notes Importantes

### GGRS - Règles de Base (MÉMORISER)
1. **Jamais de f32 dans GgrsSchedule** - Utiliser `Fixed` partout
2. **Jamais `.iter().next()`** - Trier par `net_id.0` puis `.first()`
3. **Jamais `entity.to_bits()` pour trier** - Utiliser `net_id.0`
4. **Jamais `HashMap`/`HashSet`** - Utiliser `BTreeMap`/`BTreeSet`
5. **Toujours `order_iter!`/`order_mut_iter!`** - Pour queries qui affectent l'état
6. **Query: `&GgrsNetId` EN PREMIER** - Requis pour les macros
7. **Jamais logger `Entity`** - Utiliser `GgrsNetId` pour logs comparables

### Autres
8. **RON strings pour Fixed** - ex: `"100.0"` pas `100.0`
9. **Behaviors sont composables** - Un ennemi peut avoir plusieurs behaviors
10. **FlowField par NavProfile** - Pas par ennemi individuel
11. **Clone + Hash + `app.rollback_and_trace_resource::<T>()`** - Pour Resources mutables
    dans GgrsSchedule (extension `RollbackTraceApp`, `crates/utils/src/rollback.rs` : rollback
    + checksum GGRS + trace, en un seul appel ; jamais `rollback_resource_with_*` directement)

## Flow Field - Implémentation Actuelle

Le système utilise **Dijkstra multi-source** depuis tous les joueurs (triés par `net_id`),
déterministe (tas trié par coût puis case) : chaque case mène au joueur **le plus proche par le
chemin** (`FlowField::owners`), et un zombie cible ce joueur (`FlowFieldCache::nearest_target`) :

- **Cellules** : 16 unités, 1:1 avec les tuiles LDtk (`GRID_CELL_SIZE`)
- **Couverture** : toute la map (boîte englobante des murs + marge), pas un rayon autour du joueur :
  chaque spawner doit être couvert
- **Cases bloquées** : murs IntGrid, **portes fermées** (une porte bloque tant qu'elle a un collider ;
  une porte non interactive ne s'ouvre jamais), obstacles selon le profil (fenêtres intactes pour `Ground`)
- **Cases trop étroites** : bloquées des deux côtés opposés (couloir d'une case) → infranchissables,
  les zombies font 20 px de large pour des cases de 16
- **Diagonales** : interdites si elles coupent un coin (les deux cases orthogonales doivent être libres)
- **Coûts** : 10 orthogonal, 14 diagonal, + pénalité près des murs (`wall_penalty` : +30 à 1 case,
  +10 à 2 cases) : les chemins passent au large quand il y a de la place (les sprites, 32×32, sont plus
  grands que les colliders, 20×20 aux pieds) et serrent les murs seulement dans les ouvertures
- **Mise à jour** : quand un joueur change de case **ou** quand les cases bloquées changent
  (porte ouverte, fenêtre cassée/réparée)
- **Suivi** : un ennemi vise le `steering_point` de la case suivante — son centre écarté d'au moins
  une demi-case de chaque mur voisin (plus si son collider dépasse, `AgentBody`, offset compris), et
  d'une demi-case en diagonale d'un coin : dans une ouverture de 2 cases il vise le milieu du passage,
  et il se centre devant une porte/fenêtre avant de s'y engager

Outils de diagnostic (`crates/scenario/tests/scenarios.rs`, tests ignorés) :
`nav_map` (grille ASCII avec directions, `ALACOD_NAV=idle:700 ALACOD_NAV_ARROWS=1`),
`nav_stats` (par zombie : apparition, contact, blocages, sprite qui entre dans un mur et où),
`nav_probe` (un zombie à une frame).
Aussi `weapon_probe` (état des armes frame par frame) et `map_probe` (positions et état des
joueurs, portes et fenêtres).

### GGRS Compliance
- `FlowFieldCache` est `Clone` + `Hash` et enregistré avec `rollback_and_trace_resource`
- Player target sélectionné par tri `net_id.0` (pas `.iter().next()`)
- `GridPos` et `NavProfile` implémentent `Ord` pour `BTreeMap`

Note: `pathing.rs` fournit encore `update_enemy_targets` et `move_enemies` ; il utilise aussi les macros `order_iter!`/`order_mut_iter!`.

**Fenêtres** : une fenêtre intacte (`Obstacle::blocks_movement`) bloque les zombies (collision dans
`move_enemies`). Quand elle est sur leur chemin (case actuelle ou 3 suivantes) et à portée, elle
devient leur cible (`enemy_target_selection`) : ils la frappent avec le cooldown d'attaque
(`enemy_attack_system`) puis reprennent la poursuite une fois cassée. Une fenêtre cassée garde son
collider : elle bloque toujours les joueurs, plus les zombies ; la réparer la rend bloquante à nouveau.
Dans le flow field, une fenêtre intacte coûte `breakable_penalty` (le temps de la casser) : les
zombies prennent un passage ouvert s'il n'est pas beaucoup plus long.

**Perception et vue directe** (D66, `docs/conventions.md` §22) : `move_enemies` suit le champ de flux
vers le joueur le plus proche **quel que soit l'état** (`Idle` ou `Chasing`) : `aggro_range` ne
décide que de la **cible** (donc des attaques, des tirs et des règles à cible comme `Chase` d'un
`Wander`). Un ennemi à `Wander` (`throne/rodeur`) hors de son rayon errait donc dans son coin, même
avec le joueur en face. `ai.sight_range` (donnée, défaut `aggro_range` : rien ne bouge) cible un
joueur en **ligne de vue dégagée** (`FlowFieldCache::line_of_sight`, `wall_cells`, `FixedWide`,
tie-break par `net_id` comme le reste de `enemy_target_selection`) jusqu'à cette portée, et le garde
tant qu'il est à portée même derrière un coin (mémoire = `EnemyTarget`, déjà rollback). Champ statique,
hors `Hash` et hors `Debug` quand il est absent : un jeu qui ne le pose pas ne voit aucune trace bouger.
Diagnostic : test ignoré `sight_probe` (`crates/scenario/tests/scenarios.rs`).
