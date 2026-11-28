//! Monster State Machine
//!
//! Generic state machine for enemy AI, replacing the hardcoded ZombieState.
//! Supports composable behaviors through configuration.

use bevy::prelude::*;
use bevy_fixed::fixed_math;
use serde::{Deserialize, Serialize};
use sim_core::damage::FriendlyFire;
use utils::net_id::GgrsNetId;

use super::navigation::NavProfile;
use super::obstacle::ObstacleType;
use behaviors::{Behavior, Perception, PerceptionConfig, Targeting};

/// Generic monster state - replaces ZombieState
#[derive(
    Component, Clone, Debug, Hash, PartialEq, Eq, Reflect, Serialize, Deserialize, Default,
)]
pub enum MonsterState {
    /// Waiting or wandering randomly
    #[default]
    Idle,
    /// Following the flow field toward target
    Chasing,
    /// Attacking a target (player or obstacle)
    Attacking {
        target: AttackTarget,
        last_attack_frame: u32,
    },
    // T1.4 : `Stunned`, `Breaching`, `Fleeing` retirés — jamais posés (code mort). Aucun
    // effet sur les traces : le `derive(Hash)` hache l'index de variante, et ni `Dead` (seule
    // variante dont l'index change) ni les variantes retirées ne sont jamais posés. La fuite
    // est le behavior `Flee`, l'étourdissement un statut (T1.3).
    /// Dead but not yet despawned
    Dead,
}

/// Target for attacks
#[derive(Clone, Debug, Hash, PartialEq, Eq, Reflect, Serialize, Deserialize)]
pub enum AttackTarget {
    /// Attacking a player
    Player { net_id: GgrsNetId },
    /// Attacking an obstacle (window, barricade, etc.)
    Obstacle { net_id: GgrsNetId },
    /// Attacking at a position (for area attacks)
    Position { x: i32, y: i32 },
    /// Suivi Q12 : un ennemi **charmé** (`combat::status::StatusDef::Charm`) frappe un autre ennemi.
    /// En fin d'enum (le `derive(Hash)` hache l'index : les trois d'avant gardent le leur).
    Enemy { net_id: GgrsNetId },
}

/// Movement type for enemies
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq, Default, Reflect, Serialize, Deserialize)]
pub enum MovementType {
    /// Standard ground movement
    #[default]
    Ground,
    /// Flying - ignores water, pits
    Flying,
    /// Phasing - passes through most obstacles
    Phasing,
}

impl From<MovementType> for NavProfile {
    fn from(movement: MovementType) -> Self {
        match movement {
            MovementType::Ground => NavProfile::Ground,
            MovementType::Flying => NavProfile::Flying,
            MovementType::Phasing => NavProfile::Phasing,
        }
    }
}

/// AI configuration for an enemy - loaded from RON
///
/// `Hash` manuel (voir l'impl plus bas) : exclut `stationary` (T2.9). Motif identique à
/// `CharacterAppearance` (`character/appearance.rs`).
#[derive(Component, Clone, Serialize, Deserialize)]
pub struct EnemyAiConfig {
    /// Movement type determines pathfinding behavior
    pub movement_type: MovementType,
    /// Range at which enemy becomes aggressive
    pub aggro_range: fixed_math::Fixed,
    /// Range at which enemy can attack
    pub attack_range: fixed_math::Fixed,
    /// Frames between attacks
    pub attack_cooldown_frames: u32,
    /// Obstacle types this enemy can break
    pub can_break: Vec<ObstacleType>,
    /// Obstacle types this enemy can attack through
    pub attack_through: Vec<ObstacleType>,
    /// Obstacle types this enemy ignores for pathfinding
    pub ignores: Vec<ObstacleType>,
    /// Whether to use GroundBreaker profile (path through breakables)
    pub path_through_breakables: bool,
    /// Optional flee threshold (0.0-1.0 health percentage)
    pub flee_threshold: Option<fixed_math::Fixed>,
    /// Damage dealt per attack
    pub attack_damage: fixed_math::Fixed,
    /// Politique de tir ami de l'attaque (T1.1, chantier B1). `Never` : un ennemi ne
    /// touche jamais un autre ennemi (même bord, voir `combat::team::team_allows_hit`).
    pub friendly_fire: FriendlyFire,
    /// Si vrai, ne bouge jamais (T2.9, testbed : `dummy`/`target`/`ally`/`civilian`) :
    /// `move_enemies` (`character::enemy::ai::pathing`) laisse cet ennemi immobile quelle
    /// que soit la flow field. `false` par défaut : aucun personnage zombie existant n'est
    /// stationnaire.
    pub stationary: bool,
    /// Tir à distance (T1.2, `docs/conventions.md` §20) : `None` (tout le contenu d'avant
    /// T1.2) = corps à corps seulement, comportement inchangé.
    #[serde(default)]
    pub ranged: Option<RangedAttack>,
    /// Portée de la vue directe (D66, `docs/conventions.md` §22) : un joueur **au-delà** de
    /// `aggro_range` mais à moins de `sight_range` est ciblé s'il est en ligne de vue
    /// (`FlowFieldCache::line_of_sight` : murs et portes fermées coupent le regard). `None`
    /// (tout le contenu d'avant D66) = `aggro_range` : aucun changement. Statique, comme
    /// `stationary` : exclu du `Hash`.
    #[serde(default)]
    pub sight_range: Option<fixed_math::Fixed>,
    /// Cycle d'un tireur posté (P-1, `docs/conventions.md` §110, [`super::cycle`]) : visée qui
    /// suit la cible, attente tirée, coup reçu, recul, retour au poste. `None` (tout le contenu
    /// d'avant P-1) : aucun effet. Statique, comme `stationary` : exclu du `Hash`.
    #[serde(default)]
    pub ranged_cycle: Option<super::cycle::RangedCycleConfig>,
    /// Riposte au coup (C-5, `docs/conventions.md` §133) : `Some(frames)` = un joueur qui blesse cet
    /// ennemi devient sa cible pendant `frames` frames, même hors `aggro_range`/`sight_range`, et
    /// prioritaire sur le plus proche. `None` (tout le contenu d'avant C-5) : aucun effet. Statique,
    /// comme `sight_range` : exclu du `Hash`.
    #[serde(default)]
    pub provocation: Option<u32>,
}

/// Tir à distance d'un ennemi (T1.2) : à moins de `range` de sa cible `Player` et
/// refroidissement écoulé, l'ennemi pose un `combat::emitter::Emitter` jouant `pattern`
/// (pattern nommé, kind `Pattern`) avec les projectiles de `weapon` (équipée par
/// `spawn_enemy`), ne bouge plus pendant le télégraphe et le tir, puis attend
/// `cooldown_frames` après la fin (ou l'interruption) de la séquence.
#[derive(Clone, Debug, Hash, PartialEq, Eq, Serialize, Deserialize)]
pub struct RangedAttack {
    pub weapon: String,
    pub pattern: String,
    pub range: fixed_math::Fixed,
    pub cooldown_frames: u32,
}

/// État rollback du tir à distance d'un ennemi (T1.2), posé par `spawn_enemy` sur les seuls
/// personnages à `ranged` (enregistré à checksum neutre : aucun ennemi existant n'en
/// porte). `target` : cible de la séquence en cours (`Some` tant qu'un émetteur tire pour
/// cet ennemi) ; `ready_at` : première frame où une nouvelle séquence peut partir.
#[derive(Component, Clone, Debug, Default, Hash, PartialEq, Eq)]
pub struct RangedAttackState {
    pub target: Option<GgrsNetId>,
    pub ready_at: u32,
}

/// Hash manuel : hache exactement les champs présents avant T2.9, dans le même ordre que
/// l'ancien `#[derive(Hash)]` — `stationary` en est exclu. Ajouter un champ à une struct
/// hachée par un `derive` change toujours le hash produit, même à valeur « neutre »
/// (`false`) : sur du contenu zombie existant (aucun ne pose `stationary`), ça déplacerait
/// le checksum GGRS agrégé de toute entité `Enemy` (`EnemyAiConfig` y est déjà enregistré
/// via `rollback_and_trace`, avec checksum) et casserait les traces de référence
/// (`tests/scenarios/*.trace`) sans aucun changement de gameplay. Vérifié empiriquement :
/// sans cet impl manuel, `idle.ron` diverge dès l'apparition du premier zombie (f181).
/// Même motif que `CharacterAppearance` (`character/appearance.rs`), qui exclut
/// `health_bar_color` pour une raison différente (pas de `Hash`).
impl std::hash::Hash for EnemyAiConfig {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.movement_type.hash(state);
        self.aggro_range.hash(state);
        self.attack_range.hash(state);
        self.attack_cooldown_frames.hash(state);
        self.can_break.hash(state);
        self.attack_through.hash(state);
        self.ignores.hash(state);
        self.path_through_breakables.hash(state);
        self.flee_threshold.hash(state);
        self.attack_damage.hash(state);
        self.friendly_fire.hash(state);
        // T1.2 : haché seulement s'il est présent — hacher un `None` ajouterait des octets
        // et déplacerait le checksum de tous les ennemis existants (aucun n'a `ranged`).
        if let Some(ranged) = &self.ranged {
            ranged.hash(state);
        }
    }
}

/// `Debug` manuel (dump détaillé de la preuve §5) : les champs d'avant D66 dans l'ordre du
/// `derive`, `sight_range` seulement s'il est posé : le dump `.full` d'un ennemi sans vue directe
/// reste identique à celui d'avant le champ.
impl std::fmt::Debug for EnemyAiConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut debug = f.debug_struct("EnemyAiConfig");
        debug
            .field("movement_type", &self.movement_type)
            .field("aggro_range", &self.aggro_range)
            .field("attack_range", &self.attack_range)
            .field("attack_cooldown_frames", &self.attack_cooldown_frames)
            .field("can_break", &self.can_break)
            .field("attack_through", &self.attack_through)
            .field("ignores", &self.ignores)
            .field("path_through_breakables", &self.path_through_breakables)
            .field("flee_threshold", &self.flee_threshold)
            .field("attack_damage", &self.attack_damage)
            .field("friendly_fire", &self.friendly_fire)
            .field("stationary", &self.stationary)
            .field("ranged", &self.ranged);
        if let Some(range) = &self.sight_range {
            debug.field("sight_range", range);
        }
        if let Some(cycle) = &self.ranged_cycle {
            debug.field("ranged_cycle", cycle);
        }
        if let Some(frames) = &self.provocation {
            debug.field("provocation", frames);
        }
        debug.finish()
    }
}

impl Default for EnemyAiConfig {
    fn default() -> Self {
        Self {
            movement_type: MovementType::Ground,
            aggro_range: fixed_math::new(300.0),
            attack_range: fixed_math::new(35.0),
            attack_cooldown_frames: 60,
            can_break: vec![ObstacleType::Window],
            attack_through: vec![ObstacleType::Window],
            ignores: vec![],
            path_through_breakables: false,
            flee_threshold: None,
            attack_damage: fixed_math::new(10.0),
            friendly_fire: FriendlyFire::Never,
            stationary: false,
            ranged: None,
            sight_range: None,
            ranged_cycle: None,
            provocation: None,
        }
    }
}

impl EnemyAiConfig {
    /// Portée de la vue directe effective : `sight_range`, jamais en dessous de `aggro_range`.
    pub fn effective_sight_range(&self) -> fixed_math::Fixed {
        self.sight_range
            .map_or(self.aggro_range, |range| range.max(self.aggro_range))
    }

    /// Get the navigation profile for this enemy
    pub fn nav_profile(&self) -> NavProfile {
        if self.path_through_breakables {
            NavProfile::GroundBreaker
        } else {
            self.movement_type.into()
        }
    }

    /// Check if this enemy can break a given obstacle type
    pub fn can_break_obstacle(&self, obstacle_type: ObstacleType) -> bool {
        self.can_break.contains(&obstacle_type)
    }

    /// Check if this enemy can attack through a given obstacle type
    pub fn can_attack_through_obstacle(&self, obstacle_type: ObstacleType) -> bool {
        self.attack_through.contains(&obstacle_type)
    }

    /// Check if this enemy ignores a given obstacle type
    pub fn ignores_obstacle(&self, obstacle_type: ObstacleType) -> bool {
        self.ignores.contains(&obstacle_type)
    }

    /// Create a standard zombie configuration
    pub fn zombie() -> Self {
        Self {
            movement_type: MovementType::Ground,
            aggro_range: fixed_math::new(500.0),
            attack_range: fixed_math::new(40.0),
            attack_cooldown_frames: 60,
            can_break: vec![ObstacleType::Window, ObstacleType::Barricade],
            attack_through: vec![ObstacleType::Window],
            ignores: vec![],
            path_through_breakables: true, // Zombies path through breakables (windows)
            flee_threshold: None,
            attack_damage: fixed_math::new(10.0),
            friendly_fire: FriendlyFire::Never,
            stationary: false,
            ranged: None,
            sight_range: None,
            ranged_cycle: None,
            provocation: None,
        }
    }

    /// Create a flying enemy configuration
    pub fn flying() -> Self {
        Self {
            movement_type: MovementType::Flying,
            aggro_range: fixed_math::new(400.0),
            attack_range: fixed_math::new(50.0),
            attack_cooldown_frames: 45,
            can_break: vec![],
            attack_through: vec![],
            ignores: vec![ObstacleType::Water, ObstacleType::Pit],
            path_through_breakables: false,
            flee_threshold: None,
            attack_damage: fixed_math::new(8.0),
            friendly_fire: FriendlyFire::Never,
            stationary: false,
            ranged: None,
            sight_range: None,
            ranged_cycle: None,
            provocation: None,
        }
    }

    /// Create a ghost configuration
    pub fn ghost() -> Self {
        Self {
            movement_type: MovementType::Phasing,
            aggro_range: fixed_math::new(350.0),
            attack_range: fixed_math::new(30.0),
            attack_cooldown_frames: 90,
            can_break: vec![],
            attack_through: vec![
                ObstacleType::Window,
                ObstacleType::Barricade,
                ObstacleType::LowCover,
            ],
            ignores: vec![
                ObstacleType::Window,
                ObstacleType::Barricade,
                ObstacleType::Water,
                ObstacleType::Pit,
                ObstacleType::LowCover,
            ],
            path_through_breakables: false,
            flee_threshold: None,
            attack_damage: fixed_math::new(15.0),
            friendly_fire: FriendlyFire::Never,
            stationary: false,
            ranged: None,
            sight_range: None,
            ranged_cycle: None,
            provocation: None,
        }
    }

    /// Create a tank zombie that smashes through obstacles
    pub fn tank() -> Self {
        Self {
            movement_type: MovementType::Ground,
            aggro_range: fixed_math::new(400.0),
            attack_range: fixed_math::new(50.0),
            attack_cooldown_frames: 90,
            can_break: vec![
                ObstacleType::Window,
                ObstacleType::Barricade,
                ObstacleType::LowCover,
            ],
            attack_through: vec![],
            ignores: vec![],
            path_through_breakables: true, // Uses GroundBreaker profile
            flee_threshold: None,
            attack_damage: fixed_math::new(25.0),
            friendly_fire: FriendlyFire::Never,
            stationary: false,
            ranged: None,
            sight_range: None,
            ranged_cycle: None,
            provocation: None,
        }
    }
}

/// RON configuration for enemy AI (for data-driven setup)
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EnemyAiConfigRon {
    pub movement_type: Option<MovementType>,
    pub aggro_range: Option<String>, // Fixed as string "300.0"
    /// D66 : portée de la vue directe (chaîne `Fixed`), voir [`EnemyAiConfig::sight_range`].
    /// Absent : `aggro_range`.
    #[serde(default)]
    pub sight_range: Option<String>,
    pub attack_range: Option<String>,
    pub attack_cooldown_frames: Option<u32>,
    pub can_break: Option<Vec<ObstacleType>>,
    pub attack_through: Option<Vec<ObstacleType>>,
    pub ignores: Option<Vec<ObstacleType>>,
    pub path_through_breakables: Option<bool>,
    pub flee_threshold: Option<String>,
    pub attack_damage: Option<String>,
    /// Voir `EnemyAiConfig::stationary`. `None` = inchangé (`false`, comportement zombie
    /// existant).
    #[serde(default)]
    pub stationary: Option<bool>,
    /// T1.4 : règles de comportement, par priorité (ordre RON, `docs/conventions.md` §22).
    /// Absent : liste par défaut dérivée de la config ([`default_behaviors`]). Se compile
    /// vers l'état existant : `Shoot` remplit [`EnemyAiConfig::ranged`].
    #[serde(default)]
    pub behaviors: Option<Vec<Behavior>>,
    /// T1.4 : `Sight(r)` remplace `aggro_range` ; `Hearing(r)`, voir [`EnemyBehaviors`].
    #[serde(default)]
    pub perception: Option<PerceptionConfig>,
    /// T1.4 : repli `Nearest { ignore: [] }` (l'algorithme actuel).
    #[serde(default)]
    pub targeting: Option<Targeting>,
    /// M2-T8 (§49) : escouade du personnage (`Some((id, role))`), lue par la règle `Formation`.
    #[serde(default)]
    pub squad: Option<SquadRon>,
    /// P-1 (§110) : cycle d'un tireur posté, voir [`EnemyAiConfig::ranged_cycle`].
    #[serde(default)]
    pub ranged_cycle: Option<super::cycle::RangedCycleConfig>,
    /// C-5 (§133) : riposte au coup, voir [`EnemyAiConfig::provocation`].
    #[serde(default)]
    pub provocation: Option<u32>,
}

/// M2-T8 : appartenance à une escouade. Les membres vivants d'un même `id` forment l'escouade
/// (rangs par `GgrsNetId`) ; `role` est une étiquette de contenu (lue par la présentation).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct SquadRon(pub String, #[serde(default)] pub Option<String>);

impl From<&EnemyAiConfigRon> for EnemyAiConfig {
    fn from(ron: &EnemyAiConfigRon) -> Self {
        let mut config = EnemyAiConfig::default();

        if let Some(movement) = ron.movement_type {
            config.movement_type = movement;
        }
        if let Some(ref range) = ron.aggro_range {
            if let Ok(val) = range.parse::<f32>() {
                config.aggro_range = fixed_math::new(val);
            } else {
                warn!("Failed to parse aggro_range '{}' from RON config.", range);
            }
        }
        if let Some(range) = &ron.sight_range {
            if let Ok(val) = range.parse::<f32>() {
                config.sight_range = Some(fixed_math::new(val));
            } else {
                warn!("Failed to parse sight_range '{}' from RON config.", range);
            }
        }
        if let Some(ref range) = ron.attack_range {
            if let Ok(val) = range.parse::<f32>() {
                config.attack_range = fixed_math::new(val);
            } else {
                warn!("Failed to parse attack_range '{}' from RON config.", range);
            }
        }
        if let Some(cooldown) = ron.attack_cooldown_frames {
            config.attack_cooldown_frames = cooldown;
        }
        if let Some(ref can_break) = ron.can_break {
            config.can_break = can_break.clone();
        }
        if let Some(ref attack_through) = ron.attack_through {
            config.attack_through = attack_through.clone();
        }
        if let Some(ref ignores) = ron.ignores {
            config.ignores = ignores.clone();
        }
        if let Some(path_through) = ron.path_through_breakables {
            config.path_through_breakables = path_through;
        }
        if let Some(ref threshold) = ron.flee_threshold {
            if let Ok(val) = threshold.parse::<f32>() {
                config.flee_threshold = Some(fixed_math::new(val));
            } else {
                warn!(
                    "Failed to parse flee_threshold '{}' from RON config.",
                    threshold
                );
            }
        }
        if let Some(ref damage) = ron.attack_damage {
            if let Ok(val) = damage.parse::<f32>() {
                config.attack_damage = fixed_math::new(val);
            } else {
                warn!(
                    "Failed to parse attack_damage '{}' from RON config.",
                    damage
                );
            }
        }
        if let Some(stationary) = ron.stationary {
            config.stationary = stationary;
        }
        // T1.4 : `Shoot` se compile vers `ranged` (la première règle `Shoot`, une seule en v1),
        // `Sight` vers `aggro_range` : l'état et son hash restent ceux de T1.2.
        if let Some(behaviors) = &ron.behaviors {
            config.ranged = behaviors.iter().find_map(|behavior| match behavior {
                Behavior::Shoot {
                    weapon,
                    pattern,
                    range,
                    cooldown_frames,
                } => Some(RangedAttack {
                    weapon: weapon.clone(),
                    pattern: pattern.clone(),
                    range: *range,
                    cooldown_frames: *cooldown_frames,
                }),
                _ => None,
            });
        }
        if let Some(perception) = &ron.perception {
            for sense in &perception.senses {
                if let Perception::Sight(radius) = sense {
                    config.aggro_range = *radius;
                }
            }
        }

        config.ranged_cycle = ron.ranged_cycle.clone();
        config.provocation = ron.provocation;
        config
    }
}

/// T1.4 : liste par défaut d'un personnage sans `behaviors:` (`docs/conventions.md` §22),
/// dérivée de sa config : `[Flee]` si `flee_threshold`, puis `Shoot` si `ranged`, puis
/// `Melee("zombie_claws")` si `attack_range > 0`, puis `Chase` (profil = `movement_type`)
/// sauf si `stationary`. Reproduit exactement le comportement d'avant T1.4.
pub fn default_behaviors(config: &EnemyAiConfig) -> Vec<Behavior> {
    let mut rules = Vec::new();
    if config.flee_threshold.is_some() {
        rules.push(Behavior::Flee);
    }
    if let Some(ranged) = &config.ranged {
        rules.push(Behavior::Shoot {
            weapon: ranged.weapon.clone(),
            pattern: ranged.pattern.clone(),
            range: ranged.range,
            cooldown_frames: ranged.cooldown_frames,
        });
    }
    if config.attack_range > fixed_math::FIXED_ZERO {
        rules.push(Behavior::Melee(DEFAULT_MELEE_WEAPON.to_string()));
    }
    if !config.stationary {
        rules.push(Behavior::Chase {
            profile: movement_profile_name(config.movement_type).to_string(),
        });
    }
    rules
}

/// Arme de mêlée de la liste par défaut (avant T1.4 : codée en dur dans `spawn_enemy`).
pub const DEFAULT_MELEE_WEAPON: &str = "zombie_claws";

/// Nom du profil de navigation d'un `movement_type` (profil de `Chase`).
pub fn movement_profile_name(movement: MovementType) -> &'static str {
    match movement {
        MovementType::Ground => "Ground",
        MovementType::Flying => "Flying",
        MovementType::Phasing => "Phasing",
    }
}

/// Profils de `Chase` connus (lint, `NavProfile`).
pub const CHASE_PROFILES: &[&str] = &["Ground", "Flying", "Phasing", "GroundBreaker"];

/// T1.4 : règles d'un ennemi, résolues au spawn (liste du RON, sinon [`default_behaviors`]).
/// Composant **statique, hors rollback** (comme `Team`) : jamais modifié après le spawn,
/// absent du checksum — les ennemis existants ne portent aucun nouvel état rollback.
#[derive(Component, Clone, Debug, Default)]
pub struct EnemyBehaviors {
    pub rules: Vec<Behavior>,
    /// `Perception::Hearing(r)` : un tir de joueur né à moins de `r` rend le tireur connu.
    pub hearing: Option<fixed_math::Fixed>,
    /// `Targeting::Nearest { ignore }` : joueurs portant un de ces tags ignorés.
    pub ignore: Vec<sim_core::tag::Tag>,
    /// M2-T0c : règles de chaque phase d'un boss (`behaviors::BossDef::phases`), vide hors
    /// boss ; une phase sans règle (liste vide) garde `rules`. Statique, hors rollback : la
    /// phase courante est `behaviors::BossState::phase` (rollback), voir [`Self::active`].
    pub phase_rules: Vec<Vec<Behavior>>,
    /// M2-T8 : id d'escouade (`ai.squad`), statique comme `rules`.
    pub squad: Option<String>,
}

impl EnemyBehaviors {
    pub fn from_config(ron: Option<&EnemyAiConfigRon>, config: &EnemyAiConfig) -> Self {
        let rules = ron
            .and_then(|ron| ron.behaviors.clone())
            .unwrap_or_else(|| default_behaviors(config));
        let hearing = ron
            .and_then(|ron| ron.perception.as_ref())
            .and_then(|perception| {
                perception.senses.iter().find_map(|sense| match sense {
                    Perception::Hearing(radius) => Some(*radius),
                    _ => None,
                })
            });
        let ignore = ron
            .and_then(|ron| ron.targeting.as_ref())
            .map(|Targeting::Nearest { ignore }| ignore.clone())
            .unwrap_or_default();
        Self {
            rules,
            hearing,
            ignore,
            phase_rules: Vec::new(),
            squad: ron
                .and_then(|ron| ron.squad.as_ref())
                .map(|squad| squad.0.clone()),
        }
    }

    /// Règles actives en phase `phase` d'un boss (`0` hors boss : toujours les règles de
    /// base).
    pub fn active(&self, phase: u32) -> &[Behavior] {
        self.phase_rules
            .get(phase as usize)
            .filter(|rules| !rules.is_empty())
            .map_or(self.rules.as_slice(), Vec::as_slice)
    }

    pub fn has(&self, name: &str) -> bool {
        self.rules.iter().any(|rule| rule.name() == name)
    }

    /// X-6b (§119) : une règle `ReturnHome` est listée (règles de base ou d'une phase de boss).
    pub fn has_return_home(&self) -> bool {
        self.rules
            .iter()
            .chain(self.phase_rules.iter().flatten())
            .any(|rule| matches!(rule, Behavior::ReturnHome { .. }))
    }

    /// M2-T7 (tir par phase) : table de tir de la première règle `Shoot` des règles **propres**
    /// à la phase `phase` d'un boss ; `None` si la phase n'a pas de règle (ou pas de `Shoot`) :
    /// l'appelant garde alors `EnemyAiConfig::ranged` (comportement d'avant).
    pub fn phase_shoot(&self, phase: u32) -> Option<RangedAttack> {
        self.phase_rules
            .get(phase as usize)?
            .iter()
            .find_map(|rule| match rule {
                Behavior::Shoot {
                    weapon,
                    pattern,
                    range,
                    cooldown_frames,
                } => Some(RangedAttack {
                    weapon: weapon.clone(),
                    pattern: pattern.clone(),
                    range: *range,
                    cooldown_frames: *cooldown_frames,
                }),
                _ => None,
            })
    }

    /// Arme de la première règle `Melee`.
    pub fn melee_weapon(&self) -> Option<&str> {
        self.rules.iter().find_map(|rule| match rule {
            Behavior::Melee(weapon) => Some(weapon.as_str()),
            _ => None,
        })
    }

    /// Un behavior nouveau (T1.4) à état est listé : l'ennemi porte [`BehaviorRuntime`].
    pub fn needs_runtime(&self) -> bool {
        self.rules
            .iter()
            .chain(self.phase_rules.iter().flatten())
            .any(|rule| {
                matches!(
                    rule,
                    Behavior::KeepDistance { .. }
                        | Behavior::Strafe
                        | Behavior::Charge { .. }
                        | Behavior::Flee
                        | Behavior::Wander
                        | Behavior::Formation { .. }
                        | Behavior::ReturnHome { .. }
                        | Behavior::TakeCover { .. }
                        | Behavior::ClearShot { .. }
                )
            })
    }
}

/// Phase d'une charge (`Behavior::Charge`).
#[derive(Clone, Debug, Default, Hash, PartialEq, Eq)]
pub enum ChargePhase {
    #[default]
    Idle,
    /// Immobile jusqu'à `until` (exclu), puis ruée vers `target` (position figée).
    Telegraph {
        until: u32,
        target: (fixed_math::Fixed, fixed_math::Fixed),
    },
    /// Ruée vers `target` jusqu'au contact ou `until`.
    Rush {
        until: u32,
        target: (fixed_math::Fixed, fixed_math::Fixed),
    },
}

/// Phase de [`Behavior::ReturnHome`] (X-6b, §119).
#[derive(Clone, Debug, Default, Hash, PartialEq, Eq)]
pub enum ReturnPhase {
    #[default]
    Idle,
    /// Recule vers le point de départ ; au plus jusqu'à la frame `until` (exclue).
    Retreat { until: u32 },
    /// Attend au point de départ jusqu'à `until` (exclue), puis la charge peut repartir.
    Wait { until: u32 },
}

/// Phase de [`Behavior::TakeCover`] (X-6c, §120).
#[derive(Clone, Debug, Default, Hash, PartialEq, Eq)]
pub enum CoverPhase {
    #[default]
    Idle,
    /// Va au point abrité `point` ; au plus jusqu'à la frame `until` (exclue).
    Moving {
        until: u32,
        point: (fixed_math::Fixed, fixed_math::Fixed),
    },
    /// À l'abri jusqu'à la frame `until` (exclue).
    Hold { until: u32 },
}

/// Phase de [`Behavior::ClearShot`] (C-9, §135).
#[derive(Clone, Debug, Default, Hash, PartialEq, Eq)]
pub enum ShotPhase {
    #[default]
    Idle,
    /// Va à la position `point` d'où la ligne de tir est dégagée ; au plus jusqu'à la frame `until` (exclue).
    Moving {
        until: u32,
        point: (fixed_math::Fixed, fixed_math::Fixed),
    },
    /// Aucune position trouvée (ou non atteinte à temps) : la règle se retire jusqu'à la frame `until`
    /// (exclue), le comportement d'avant reprend.
    Retry { until: u32 },
}

/// T1.4 : état rollback des behaviors nouveaux (`KeepDistance`, `Strafe`, `Charge`, `Flee`,
/// `Wander`, `ReturnHome`), posé **seulement** sur les ennemis qui en listent un
/// ([`EnemyBehaviors::needs_runtime`]) ; checksum neutre (aucun ennemi existant n'en porte).
///
/// X-6b (§119) : `home` et `returning` ne comptent dans `Hash` et dans `Debug` que s'ils sont
/// actifs (un ennemi sans `ReturnHome` garde exactement le hash et le dump d'avant).
#[derive(Component, Clone, Default, PartialEq, Eq)]
pub struct BehaviorRuntime {
    /// Règle retenue (index dans [`EnemyBehaviors::rules`]).
    pub selected: Option<u32>,
    /// Frame d'entrée dans la règle retenue.
    pub since_frame: u32,
    pub charge: ChargePhase,
    /// Première frame où une nouvelle charge peut partir.
    pub charge_ready_at: u32,
    /// Frame du contact d'une ruée (dégât émis la frame suivante, `CollisionDamage`).
    pub charge_hit: Option<(u32, GgrsNetId)>,
    /// Direction d'errance (unitaire) et prochaine frame de tirage (flux `behaviors`).
    pub wander_dir: (fixed_math::Fixed, fixed_math::Fixed),
    pub wander_next: u32,
    /// Tireur entendu (`Perception::Hearing`) et frame d'oubli.
    pub heard: Option<(GgrsNetId, u32)>,
    /// C-5 (§133) : joueur dont le dernier coup provoque l'ennemi (`ai.provocation`) et frame
    /// d'échéance (exclue). `None` : jamais touché, ou provocation finie.
    pub provoked: Option<(GgrsNetId, u32)>,
    /// X-6b : point d'apparition (posé au spawn par `spawn_enemy` quand l'ennemi liste
    /// `ReturnHome`), `None` sinon.
    pub home: Option<(fixed_math::Fixed, fixed_math::Fixed)>,
    /// X-6b : recul ou attente de `ReturnHome` en cours.
    pub returning: ReturnPhase,
    /// Suivi de X-6b : frame (exclue) à laquelle la **garde** (`ReturnHome { guard: true }`) renonce à
    /// rejoindre le point d'apparition (même limite que le recul, `max_frames`) ; posée quand elle
    /// s'en écarte sans règle retenue, retirée à l'arrivée ou dès qu'une règle est retenue. `None` :
    /// pas de retour de garde en cours.
    pub guard_until: Option<u32>,
    /// X-6c : repli derrière un couvert en cours (`TakeCover`).
    pub cover: CoverPhase,
    /// X-6c : une salve vient de finir (ou d'être interrompue) et le repli n'a pas encore eu lieu :
    /// reste levé pendant le rechargement tant qu'aucun point abrité n'est trouvé.
    pub cover_pending: bool,
    /// X-6c : une séquence de tir était en cours à la frame précédente (la fin réelle d'une salve se
    /// lit sur ce front descendant, jamais sur `ready_at` : `first_wait`, recul de coup et attente
    /// tirée de `ranged_cycle` le repoussent sans qu'aucune salve ne finisse).
    pub cover_shooting: bool,
    /// C-9 : repositionnement vers une ligne de tir dégagée (`ClearShot`).
    pub shot: ShotPhase,
}

impl BehaviorRuntime {
    /// Champs de X-6b actifs : seuls eux entrent dans `Hash` et `Debug`.
    fn return_active(&self) -> bool {
        self.home.is_some() || self.returning != ReturnPhase::Idle
    }

    /// Champs de X-6c actifs : seuls eux entrent dans `Hash` et `Debug`.
    fn cover_active(&self) -> bool {
        self.cover != CoverPhase::Idle || self.cover_pending || self.cover_shooting
    }

    /// Champ de C-9 actif : seul lui entre dans `Hash` et `Debug`.
    fn shot_active(&self) -> bool {
        self.shot != ShotPhase::Idle
    }

    /// C-5 (§133) : le joueur dont le coup provoque encore l'ennemi à la frame `now` (échéance exclue).
    pub fn provoker(&self, now: u32) -> Option<&GgrsNetId> {
        self.provoked
            .as_ref()
            .filter(|(_, until)| now < *until)
            .map(|(id, _)| id)
    }
}

impl std::hash::Hash for BehaviorRuntime {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.selected.hash(state);
        self.since_frame.hash(state);
        self.charge.hash(state);
        self.charge_ready_at.hash(state);
        self.charge_hit.hash(state);
        self.wander_dir.hash(state);
        self.wander_next.hash(state);
        self.heard.hash(state);
        if self.return_active() {
            self.home.hash(state);
            self.returning.hash(state);
            // Haché seulement s'il est posé : un ennemi dont la garde n'a jamais été écartée garde
            // son hash d'avant le suivi.
            if let Some(until) = self.guard_until {
                until.hash(state);
            }
        }
        if self.cover_active() {
            self.cover.hash(state);
            self.cover_pending.hash(state);
            self.cover_shooting.hash(state);
        }
        if self.shot_active() {
            self.shot.hash(state);
        }
        // C-5 : haché seulement tant qu'une provocation est posée (un ennemi jamais touché garde son hash).
        if let Some(provoked) = &self.provoked {
            provoked.hash(state);
        }
    }
}

impl std::fmt::Debug for BehaviorRuntime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut dump = f.debug_struct("BehaviorRuntime");
        dump.field("selected", &self.selected)
            .field("since_frame", &self.since_frame)
            .field("charge", &self.charge)
            .field("charge_ready_at", &self.charge_ready_at)
            .field("charge_hit", &self.charge_hit)
            .field("wander_dir", &self.wander_dir)
            .field("wander_next", &self.wander_next)
            .field("heard", &self.heard);
        if self.return_active() {
            dump.field("home", &self.home)
                .field("returning", &self.returning);
            if self.guard_until.is_some() {
                dump.field("guard_until", &self.guard_until);
            }
        }
        if self.cover_active() {
            dump.field("cover", &self.cover)
                .field("cover_pending", &self.cover_pending)
                .field("cover_shooting", &self.cover_shooting);
        }
        if self.shot_active() {
            dump.field("shot", &self.shot);
        }
        if self.provoked.is_some() {
            dump.field("provoked", &self.provoked);
        }
        dump.finish()
    }
}

/// Current target information for an enemy
#[derive(Component, Clone, Debug, Hash, Default, Serialize, Deserialize)]
pub struct EnemyTarget {
    /// The current target entity (if any)
    pub target: Option<GgrsNetId>,
    /// Type of the current target
    pub target_type: TargetType,
    /// Last known position of target
    pub last_known_position: Option<fixed_math::FixedVec2>,
}

/// Type of target being pursued
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq, Default, Reflect, Serialize, Deserialize)]
pub enum TargetType {
    #[default]
    None,
    Player,
    Obstacle,
    /// Suivi Q12 : cible d'un ennemi charmé (l'ennemi hostile le plus proche). En fin d'enum.
    Enemy,
}

#[cfg(test)]
mod tests {
    /// M2-T0c : règles par phase d'un boss ; une phase sans règle garde celles de l'ennemi.
    #[test]
    fn regles_par_phase() {
        use behaviors::Behavior;
        let behaviors = EnemyBehaviors {
            rules: vec![Behavior::Wander],
            phase_rules: vec![vec![], vec![Behavior::Flee]],
            ..Default::default()
        };
        assert_eq!(behaviors.active(0), &[Behavior::Wander]);
        assert_eq!(behaviors.active(1), &[Behavior::Flee]);
        // phase hors liste (ou hors boss) : règles de base
        assert_eq!(behaviors.active(5), &[Behavior::Wander]);
        assert_eq!(EnemyBehaviors::default().active(3), &[] as &[Behavior]);
        // Flee n'est que dans la phase 1 : l'ennemi porte tout de même l'état à l'exécution
        assert!(behaviors.needs_runtime());
    }

    use super::*;

    fn chase(profile: &str) -> Behavior {
        Behavior::Chase {
            profile: profile.into(),
        }
    }

    fn claws() -> Behavior {
        Behavior::Melee(DEFAULT_MELEE_WEAPON.into())
    }

    /// Liste par défaut dérivée de chaque préréglage (T1.4) : griffe si `attack_range > 0`,
    /// poursuite au profil du `movement_type`.
    #[test]
    fn liste_par_defaut_des_prereglages() {
        assert_eq!(
            default_behaviors(&EnemyAiConfig::zombie()),
            vec![claws(), chase("Ground")]
        );
        assert_eq!(
            default_behaviors(&EnemyAiConfig::flying()),
            vec![claws(), chase("Flying")]
        );
        assert_eq!(
            default_behaviors(&EnemyAiConfig::ghost()),
            vec![claws(), chase("Phasing")]
        );
        assert_eq!(
            default_behaviors(&EnemyAiConfig::tank()),
            vec![claws(), chase("Ground")]
        );
    }

    /// `Flee` en tête si `flee_threshold`, `Shoot` si `ranged`, rien sans portée de mêlée,
    /// pas de `Chase` si immobile.
    #[test]
    fn liste_par_defaut_selon_les_champs() {
        let config = EnemyAiConfig {
            flee_threshold: Some(fixed_math::new(0.5)),
            ranged: Some(RangedAttack {
                weapon: "gun".into(),
                pattern: "ring".into(),
                range: fixed_math::new(200.0),
                cooldown_frames: 60,
            }),
            attack_range: fixed_math::FIXED_ZERO,
            stationary: true,
            ..EnemyAiConfig::default()
        };
        assert_eq!(
            default_behaviors(&config),
            vec![
                Behavior::Flee,
                Behavior::Shoot {
                    weapon: "gun".into(),
                    pattern: "ring".into(),
                    range: fixed_math::new(200.0),
                    cooldown_frames: 60,
                },
            ]
        );
    }

    /// `Shoot` du RON se compile vers `ranged` (hash de T1.2 inchangé), `Sight` vers
    /// `aggro_range` ; l'arme de mêlée vient de la règle `Melee`.
    #[test]
    fn compilation_vers_l_etat_existant() {
        let ron: EnemyAiConfigRon = ron::from_str(
            r#"(
                movement_type: None, aggro_range: None, attack_range: Some("0.0"),
                attack_cooldown_frames: None, can_break: None, attack_through: None,
                ignores: None, path_through_breakables: None, flee_threshold: None,
                attack_damage: None,
                behaviors: Some([
                    Shoot(weapon: "gun", pattern: "ring", range: "260.0", cooldown_frames: 90),
                    Melee("claws"),
                ]),
                perception: Some((senses: [Sight("150.0"), Hearing("300.0")])),
                targeting: Some(Nearest(ignore: ["ghost"])),
            )"#,
        )
        .unwrap();
        let config = EnemyAiConfig::from(&ron);
        assert_eq!(
            config.ranged,
            Some(RangedAttack {
                weapon: "gun".into(),
                pattern: "ring".into(),
                range: fixed_math::new(260.0),
                cooldown_frames: 90,
            })
        );
        assert_eq!(config.aggro_range, fixed_math::new(150.0));
        let behaviors = EnemyBehaviors::from_config(Some(&ron), &config);
        assert_eq!(behaviors.melee_weapon(), Some("claws"));
        assert_eq!(behaviors.hearing, Some(fixed_math::new(300.0)));
        assert_eq!(behaviors.ignore, vec![sim_core::tag::Tag::new("ghost")]);
        assert!(!behaviors.needs_runtime());
    }

    /// C-5 (§133) : `provoked` n'entre dans `Hash` et `Debug` que posé ; un ennemi jamais touché garde le
    /// hash et le dump d'avant le champ ; l'échéance est exclue.
    #[test]
    fn provocation_is_hashed_only_when_set_and_expires() {
        use std::hash::{Hash, Hasher};
        fn digest(runtime: &BehaviorRuntime) -> u64 {
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            runtime.hash(&mut hasher);
            hasher.finish()
        }
        let idle = BehaviorRuntime::default();
        // Valeurs relevées sur origin/main (rev 725e4767, avant C-5) : le dump et le hash d'un
        // ennemi jamais touché ne bougent pas.
        assert_eq!(
            format!("{idle:?}"),
            "BehaviorRuntime { selected: None, since_frame: 0, charge: Idle, charge_ready_at: 0, charge_hit: None, wander_dir: (0, 0), wander_next: 0, heard: None }"
        );
        assert_eq!(digest(&idle), 12140863795936750328);
        let mut provoked = BehaviorRuntime::default();
        provoked.provoked = Some((GgrsNetId(3, String::new()), 100));
        assert_ne!(digest(&idle), digest(&provoked));
        assert!(!format!("{idle:?}").contains("provoked"));
        assert!(format!("{provoked:?}").contains("provoked"));
        provoked.provoked = None;
        assert_eq!(digest(&idle), digest(&provoked));

        provoked.provoked = Some((GgrsNetId(3, String::new()), 100));
        assert_eq!(provoked.provoker(99), Some(&GgrsNetId(3, String::new())));
        assert_eq!(provoked.provoker(100), None);
    }
}
