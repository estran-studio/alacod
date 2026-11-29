//! Behaviors composables (T1.4, chantier D1, `docs/conventions.md` §22) : sélection par
//! priorité et exécution des behaviors **nouveaux** (`KeepDistance`, `Strafe`, `Charge`,
//! `Flee`, `Wander`).
//!
//! Un seul chemin de code : chaque ennemi porte sa liste de règles ([`EnemyBehaviors`],
//! statique), la première applicable gagne ([`behaviors::select`]). Les règles qui existaient
//! avant T1.4 s'exécutent par les systèmes d'origine, inchangés : `Chase` (`move_enemies`),
//! `Melee` (`enemy_attack_system`, l'ennemi continue de suivre son chemin comme avant),
//! `Shoot` (`ranged_attack`, T1.2). Un ennemi qui ne liste que ces règles — tout le contenu
//! d'avant T1.4 — ne porte aucun état nouveau : sa règle retenue est **dérivée** de son état
//! ([`current_rule`]). Les behaviors nouveaux gardent leur état dans [`BehaviorRuntime`]
//! (checksum neutre), mis à jour par [`behavior_select_system`] ; leur déplacement est
//! appliqué par `move_enemies` via [`behavior_motion`].

use behaviors::{select, Behavior, BossState, SelectionContext, RETURN_MAX_FRAMES};
use bevy::prelude::*;
use bevy_fixed::{fixed_math, rng::RngStreams};
use combat::{
    actors::Health, collider::Collider, collision_grid::collider_aabb, downed::Downed,
    emitter::Emitter,
};
use sim_core::{
    cover::Cover,
    damage::{DamageEvent, DamageKind},
    tag::{Tag, Tags},
    team::Team,
};
use utils::{frame::FrameCount, net_id::GgrsNetId, order_iter, order_mut_iter};

use super::{
    navigation::{AgentBody, FlowFieldCache, NavKey},
    shelter::{clear_with_margin, cutting_cover, find_clear_point, find_shelter, Body, CoverBox},
    state::{
        BehaviorRuntime, ChargePhase, CoverPhase, EnemyAiConfig, EnemyBehaviors, EnemyTarget,
        MonsterState, RangedAttackState, ReturnPhase, ShotPhase, TargetType,
    },
};
use crate::{
    character::{enemy::Enemy, health::Death, player::Player},
    frame_events::FrameEvents,
    weapons::Bullet,
};

/// D38 : pose `combat::weapons::melee::MeleeHold` sur un ennemi tant que sa règle retenue est
/// `Flee` (il ne lance plus d'attaque au corps à corps en fuyant), le retire ensuite. Lu par
/// `enemy_melee_attack_system` à la frame suivante (set `Weapon`, avant `EnemyAI`).
/// M3-T1 : un ennemi sous `Fear` fuit aussi (`Flee` imposé) : même retenue, qu'il liste `Flee` ou
/// non. `RollbackSystemSet::EnemyAI`, en dernier (après `enemy_attack_system`).
#[allow(clippy::type_complexity)]
pub fn melee_hold_system(
    mut commands: Commands,
    enemies: Query<
        (
            &GgrsNetId,
            Entity,
            Option<&EnemyBehaviors>,
            Option<&BehaviorRuntime>,
            Has<combat::weapons::melee::MeleeHold>,
            Option<&BossState>,
            Option<&combat::status::Statuses>,
        ),
        (
            With<Enemy>,
            // D90 : `MeleeHold` aussi. `Statuses` est retiré dès qu'il est vide (`combat::projectile`) :
            // sans cette branche, un ennemi sans `BehaviorRuntime` dont la peur finit n'était plus vu et
            // gardait `MeleeHold` pour toujours.
            Or<(
                With<BehaviorRuntime>,
                With<combat::status::Statuses>,
                With<combat::weapons::melee::MeleeHold>,
            )>,
        ),
    >,
) {
    for (_, entity, rules, runtime, held, boss, statuses) in order_iter!(enemies) {
        let fleeing = combat::status::feared(statuses)
            || rules.zip(runtime).is_some_and(|(rules, runtime)| {
                runtime
                    .selected
                    .and_then(|index| {
                        rules
                            .active(boss.map_or(0, |b| b.phase))
                            .get(index as usize)
                    })
                    .is_some_and(|rule| matches!(rule, Behavior::Flee))
            });
        if fleeing && !held {
            commands
                .entity(entity)
                .insert(combat::weapons::melee::MeleeHold);
        } else if !fleeing && held {
            commands
                .entity(entity)
                .remove::<combat::weapons::melee::MeleeHold>();
        }
    }
}

/// Nom du flux RNG de `Wander` : aucun autre système ne le consomme.
pub const BEHAVIORS_RNG_STREAM: &str = "behaviors";
/// `Wander` : nouvelle direction toutes les `WANDER_PERIOD` frames.
pub const WANDER_PERIOD: u32 = 60;
/// `Strafe` : sens alterné toutes les `STRAFE_PERIOD` frames.
pub const STRAFE_PERIOD: u32 = 45;
/// `Charge` : durée maximale de la ruée, et multiplicateur de vitesse.
pub const CHARGE_RUSH_FRAMES: u32 = 60;
pub const CHARGE_SPEED_MULT: i32 = 3;
/// `ReturnHome` : distance au point de départ en deçà de laquelle l'ennemi est arrivé (X-6b, §119 ;
/// moins d'une case de 16).
pub const RETURN_ARRIVE: i32 = 4;
/// `Perception::Hearing` : un tireur entendu reste connu `HEARING_FRAMES` frames.
pub const HEARING_FRAMES: u32 = 120;
/// `ClearShot` (C-9, §136) : frames pendant lesquelles la règle se retire quand aucune position dégagée n'est
/// trouvée ou atteinte (le comportement d'avant reprend, puis la recherche recommence).
pub const CLEAR_SHOT_RETRY: u32 = 30;

/// Corps d'un ennemi : demi-étendues et décalage de son collider (par défaut 20 × 20).
fn shooter_body(collider: Option<&Collider>) -> Body {
    collider.map_or(
        Body {
            half: fixed_math::FixedVec2::new(fixed_math::new(10.0), fixed_math::new(10.0)),
            offset: fixed_math::FixedVec2::ZERO,
        },
        |collider| {
            let aabb = collider_aabb(&fixed_math::FixedVec3::ZERO, collider);
            Body {
                half: fixed_math::FixedVec2::new(
                    (aabb.max.x - aabb.min.x) * fixed_math::FIXED_HALF,
                    (aabb.max.y - aabb.min.y) * fixed_math::FIXED_HALF,
                ),
                offset: fixed_math::FixedVec2::new(
                    (aabb.max.x + aabb.min.x) * fixed_math::FIXED_HALF,
                    (aabb.max.y + aabb.min.y) * fixed_math::FIXED_HALF,
                ),
            }
        },
    )
}

/// Règle retenue d'un ennemi, nom de variante (attente `EnemyState`) : celle de
/// [`BehaviorRuntime`] s'il en porte une, sinon dérivée de l'état des règles d'origine
/// (séquence de tir en cours : `Shoot` ; `Attacking` : `Melee` ; cible connue : `Chase`).
pub fn current_rule(
    rules: &EnemyBehaviors,
    runtime: Option<&BehaviorRuntime>,
    state: &MonsterState,
    target: &EnemyTarget,
    shooting: bool,
    phase: u32,
) -> Option<&'static str> {
    if let Some(runtime) = runtime {
        return runtime
            .selected
            .and_then(|index| rules.active(phase).get(index as usize))
            .map(Behavior::name);
    }
    if shooting && rules.has("Shoot") {
        return Some("Shoot");
    }
    if matches!(state, MonsterState::Attacking { .. }) && rules.has("Melee") {
        return Some("Melee");
    }
    if target.target.is_some() && rules.has("Chase") {
        return Some("Chase");
    }
    None
}

/// Sélection des ennemis à [`BehaviorRuntime`] (behaviors nouveaux), par `GgrsNetId` :
/// faits de la frame, première règle applicable, puis avancée des états (charge, errance,
/// ouïe). `RollbackSystemSet::EnemyAI`, après `enemy_target_selection`.
#[allow(clippy::type_complexity, clippy::too_many_arguments)]
pub fn behavior_select_system(
    frame: Res<FrameCount>,
    mut rng_streams: ResMut<RngStreams>,
    mut enemy_query: Query<
        (
            &GgrsNetId,
            &fixed_math::FixedTransform3D,
            &EnemyAiConfig,
            &EnemyBehaviors,
            &mut EnemyTarget,
            &mut BehaviorRuntime,
            &Health,
            Option<&RangedAttackState>,
            Has<Emitter>,
            // T1.3 : `Stun`/`Freeze` (§19) : aucune règle retenue.
            Option<&combat::status::Statuses>,
            // M2-T0c : phase courante d'un boss (règles de la phase).
            Option<&BossState>,
            // X-6b : un coup de mêlée récent déclenche le retour (`ReturnHome`).
            &MonsterState,
            // X-6c : gabarit du corps, pour la marge du point abrité (`TakeCover`).
            Option<&Collider>,
        ),
        // M2-E1 : un ennemi d'une salle dormante saute son tour (`world::RoomDormant`).
        (With<Enemy>, Without<world::RoomDormant>),
    >,
    player_query: Query<
        (
            &GgrsNetId,
            &fixed_math::FixedTransform3D,
            Has<Downed>,
            Has<Death>,
            Option<&Tags>,
        ),
        (With<Player>, Without<Enemy>),
    >,
    bullet_query: Query<(&GgrsNetId, &Bullet, &fixed_math::FixedTransform3D)>,
    // M2-T8 : tour de tir d'un membre d'escouade (dérivé, voir `squad`).
    squad_slots: Res<super::squad::SquadSlots>,
    // X-6c : couverts (`TakeCover`) et terrain (murs) pour le trajet vers le point abrité.
    cover_query: Query<(&GgrsNetId, &fixed_math::FixedTransform3D, &Collider), With<Cover>>,
    flow_field_cache: Res<FlowFieldCache>,
    // C-9 : décors solides, obstacles du trajet de `ClearShot` (comme pour `move_enemies`).
    solid_query: Query<
        (&GgrsNetId, &fixed_math::FixedTransform3D, &Collider),
        (
            With<sim_core::cover::SolidBody>,
            Without<Enemy>,
            Without<Player>,
        ),
    >,
) {
    let now = frame.frame;
    // Boîtes des couverts, rassemblées au premier besoin (aucun coût sans `TakeCover`).
    let mut cover_boxes: Option<Vec<CoverBox>> = None;
    // Décors solides, rassemblés au premier besoin de `ClearShot`.
    let mut solid_boxes: Option<Vec<combat::grid::Aabb>> = None;
    for (
        net_id,
        transform,
        ai_config,
        rules,
        mut target,
        mut runtime,
        health,
        ranged_state,
        has_emitter,
        statuses,
        boss,
        monster_state,
        body,
    ) in order_mut_iter!(enemy_query)
    {
        let phase_rules = rules.active(boss.map_or(0, |b| b.phase));
        let position = transform.translation.truncate();

        // Suivi Q12 : un charmé n'entend personne, n'a aucune règle retenue (ni `Charge` sur un joueur) : il
        // sert le camp des joueurs, `behavior::charm_attack` et `pathing` le pilotent.
        let charmed = combat::status::charmed(statuses);
        // Ouïe : un tir de joueur né cette frame à portée rend le tireur connu.
        if let Some(radius) = rules.hearing.filter(|_| !charmed) {
            for (_, bullet, bullet_transform) in order_iter!(bullet_query) {
                if bullet.created_at == now
                    && bullet.source_team == Team::Players
                    && position.distance(&bullet_transform.translation.truncate()) < radius
                {
                    runtime.heard = Some((bullet.source.clone(), now + HEARING_FRAMES));
                    break;
                }
            }
        }
        if let Some((heard_id, until)) = runtime.heard.clone() {
            if now >= until {
                runtime.heard = None;
            } else if target.target.is_none() && !charmed {
                if let Some((_, player_transform, ..)) =
                    player_query.iter().find(|(id, ..)| **id == heard_id)
                {
                    target.target = Some(heard_id);
                    target.target_type = TargetType::Player;
                    target.last_known_position = Some(player_transform.translation.truncate());
                }
            }
        }

        // Cible joueur connue (vivante, debout, non ignorée).
        let player_target = match (&target.target, target.target_type) {
            (Some(id), TargetType::Player) => player_query
                .iter()
                .find(|(player_id, ..)| *player_id == id)
                .filter(|(_, _, downed, dead, tags)| {
                    !downed && !dead && !ignored(&rules.ignore, *tags)
                })
                .map(|(player_id, player_transform, ..)| {
                    (player_id.clone(), player_transform.translation.truncate())
                }),
            _ => None,
        };
        let target_distance = player_target
            .as_ref()
            .map(|(_, pos)| position.distance(pos));
        let health_ratio = if health.max > fixed_math::FIXED_ZERO {
            health.current / health.max
        } else {
            fixed_math::FIXED_ONE
        };
        let shooting = has_emitter || ranged_state.is_some_and(|ranged| ranged.target.is_some());
        // X-6c : repli derrière un couvert (`TakeCover`).
        let incapacitated = combat::status::incapacitated(statuses) || charmed;
        let previous_rule = runtime
            .selected
            .and_then(|index| phase_rules.get(index as usize));
        // Une règle plus prioritaire (ou l'incapacité) a pris la main : le repli est abandonné.
        if runtime.cover != CoverPhase::Idle
            && !matches!(previous_rule, Some(Behavior::TakeCover { .. }))
        {
            runtime.cover = CoverPhase::Idle;
        }
        let take_cover = phase_rules.iter().find_map(|rule| match rule {
            Behavior::TakeCover {
                radius,
                hold,
                reload,
                max_frames,
                ..
            } => Some((
                *radius,
                *hold,
                *reload,
                max_frames.unwrap_or(RETURN_MAX_FRAMES),
            )),
            _ => None,
        });
        if let (Some((radius, hold, reload, max_frames)), Some(ranged)) = (take_cover, ranged_state)
        {
            match runtime.cover.clone() {
                CoverPhase::Moving { until, point } => {
                    let arrived = position.distance(&fixed_math::FixedVec2::new(point.0, point.1))
                        < fixed_math::Fixed::from_num(RETURN_ARRIVE);
                    if arrived || now >= until {
                        let end = now.saturating_add(hold);
                        runtime.cover = CoverPhase::Hold {
                            until: if reload {
                                end.max(ranged.ready_at)
                            } else {
                                end
                            },
                        };
                        info!(
                            "ggrs{{f={} cover net_id={} phase=hold arrived={}}}",
                            now, net_id, arrived
                        );
                    }
                }
                CoverPhase::Hold { until } => {
                    if now >= until {
                        runtime.cover = CoverPhase::Idle;
                        info!("ggrs{{f={} cover net_id={} phase=done}}", now, net_id);
                    }
                }
                CoverPhase::Idle => {}
            }
            // Déclenchement : une salve vient de **finir** (front descendant de la séquence de tir ;
            // ni `first_wait`, ni un recul de coup, ni l'attente tirée de `ranged_cycle` n'en sont).
            // Le repli reste demandé pendant le rechargement tant qu'aucun point abrité n'est trouvé.
            if runtime.cover_shooting && !shooting {
                runtime.cover_pending = true;
            }
            runtime.cover_shooting = shooting;
            if now >= ranged.ready_at {
                runtime.cover_pending = false;
            }
            if let (CoverPhase::Idle, Some((_, target_pos)), false, true) = (
                &runtime.cover,
                &player_target,
                shooting || incapacitated,
                runtime.cover_pending,
            ) {
                {
                    let boxes = cover_boxes.get_or_insert_with(|| {
                        order_iter!(cover_query)
                            .into_iter()
                            .map(|(cover_id, cover_transform, cover_collider)| CoverBox {
                                net_id: cover_id.0,
                                aabb: collider_aabb(&cover_transform.translation, cover_collider),
                            })
                            .collect()
                    });
                    let shape = shooter_body(body);
                    let shelter = find_shelter(
                        position,
                        *target_pos,
                        radius,
                        shape,
                        boxes,
                        |from, body_box, point| {
                            flow_field_cache.line_of_sight(from, point)
                                && body_cells_free(&flow_field_cache, body_box)
                        },
                    );
                    if let Some(shelter) = shelter {
                        runtime.cover = CoverPhase::Moving {
                            until: now.saturating_add(max_frames),
                            point: (shelter.point.x, shelter.point.y),
                        };
                        runtime.cover_pending = false;
                        info!(
                            "ggrs{{f={} cover net_id={} phase=move cover={} point=({},{})}}",
                            now,
                            net_id,
                            shelter.cover,
                            shelter.point.x.to_num::<i32>(),
                            shelter.point.y.to_num::<i32>()
                        );
                    }
                }
            }
        }

        // C-9 (§136) : ligne de tir dégagée (`ClearShot`). Absente de la liste : aucun calcul, aucun état.
        let clear_shot = phase_rules.iter().find_map(|rule| match rule {
            Behavior::ClearShot {
                radius, max_frames, ..
            } => Some((*radius, max_frames.unwrap_or(RETURN_MAX_FRAMES))),
            _ => None,
        });
        let shoot_range = phase_rules.iter().find_map(|rule| match rule {
            Behavior::Shoot { range, .. } => Some(*range),
            _ => None,
        });
        if let Some((radius, max_frames)) = clear_shot {
            // Une règle plus prioritaire a pris la main : le déplacement est abandonné.
            if matches!(runtime.shot, ShotPhase::Moving { .. })
                && !matches!(previous_rule, Some(Behavior::ClearShot { .. }))
            {
                runtime.shot = ShotPhase::Idle;
            }
            if let Some((_, target_pos)) = player_target.as_ref().filter(|_| !incapacitated) {
                let boxes = cover_boxes.get_or_insert_with(|| {
                    order_iter!(cover_query)
                        .into_iter()
                        .map(|(cover_id, cover_transform, cover_collider)| CoverBox {
                            net_id: cover_id.0,
                            aabb: collider_aabb(&cover_transform.translation, cover_collider),
                        })
                        .collect()
                });
                let shape = shooter_body(body);
                // Centre du corps : là où les balles frappent, comme `CoverSight` et `TakeCover`.
                let eye = position + shape.offset;
                match runtime.shot.clone() {
                    ShotPhase::Moving { until, point } => {
                        let arrived = position
                            .distance(&fixed_math::FixedVec2::new(point.0, point.1))
                            < fixed_math::Fixed::from_num(RETURN_ARRIVE);
                        // Deux lignes : le centre du corps (`CoverSight`) et l'origine des balles (la position).
                        if arrived
                            || (clear_with_margin(*target_pos, eye, boxes)
                                && clear_with_margin(*target_pos, position, boxes))
                        {
                            runtime.shot = ShotPhase::Idle;
                            info!(
                                "ggrs{{f={} clear_shot net_id={} phase=done arrived={}}}",
                                now, net_id, arrived
                            );
                        } else if now >= until {
                            runtime.shot = ShotPhase::Retry {
                                until: now.saturating_add(CLEAR_SHOT_RETRY),
                            };
                            info!(
                                "ggrs{{f={} clear_shot net_id={} phase=timeout}}",
                                now, net_id
                            );
                        }
                    }
                    ShotPhase::Retry { until } => {
                        if now >= until {
                            runtime.shot = ShotPhase::Idle;
                        }
                    }
                    ShotPhase::Idle => {}
                }
                if runtime.shot == ShotPhase::Idle
                    && !shooting
                    && shoot_range
                        .zip(target_distance)
                        .is_some_and(|(range, distance)| distance < range)
                    && (cutting_cover(*target_pos, eye, boxes).is_some()
                        || cutting_cover(*target_pos, position, boxes).is_some())
                {
                    let solids = solid_boxes.get_or_insert_with(|| {
                        order_iter!(solid_query)
                            .into_iter()
                            .map(|(_, solid_transform, solid_collider)| {
                                collider_aabb(&solid_transform.translation, solid_collider)
                            })
                            .collect()
                    });
                    let found = find_clear_point(
                        position,
                        *target_pos,
                        radius,
                        shoot_range.unwrap_or(fixed_math::FIXED_ZERO),
                        shape,
                        boxes,
                        solids,
                        |from, body_box, point| {
                            flow_field_cache.line_of_sight(from, point)
                                && body_cells_free(&flow_field_cache, body_box)
                        },
                    );
                    if let Some(point) = found {
                        runtime.shot = ShotPhase::Moving {
                            until: now.saturating_add(max_frames),
                            point: (point.x, point.y),
                        };
                        info!(
                            "ggrs{{f={} clear_shot net_id={} phase=move point=({},{})}}",
                            now,
                            net_id,
                            point.x.to_num::<i32>(),
                            point.y.to_num::<i32>()
                        );
                    } else {
                        runtime.shot = ShotPhase::Retry {
                            until: now.saturating_add(CLEAR_SHOT_RETRY),
                        };
                        info!("ggrs{{f={} clear_shot net_id={} phase=none}}", now, net_id);
                    }
                }
            } else if matches!(runtime.shot, ShotPhase::Moving { .. }) {
                // Cible perdue ou ennemi incapable d'agir : plus de déplacement.
                runtime.shot = ShotPhase::Idle;
            }
        } else if runtime.shot != ShotPhase::Idle {
            // Phase de boss sans `ClearShot` : l'état d'une phase précédente est lâché.
            runtime.shot = ShotPhase::Idle;
        }
        let ctx = SelectionContext {
            target_distance,
            sight: ai_config.aggro_range,
            health_ratio,
            flee_threshold: ai_config.flee_threshold,
            attack_range: ai_config.attack_range,
            melee_in_reach: target_distance.is_some_and(|d| d < ai_config.attack_range),
            shooting,
            // M2-T8 : un membre d'escouade ne tire qu'à son tour (sauf `volley`).
            shoot_ready: ranged_state.is_some_and(|ranged| now >= ranged.ready_at)
                && squad_slots
                    .0
                    .get(&net_id.0)
                    .is_none_or(|slot| slot.may_fire(now)),
            charging: runtime.charge != ChargePhase::Idle,
            charge_ready: now >= runtime.charge_ready_at,
            returning: runtime.returning != ReturnPhase::Idle,
            sheltering: runtime.cover != CoverPhase::Idle,
            repositioning: matches!(runtime.shot, ShotPhase::Moving { .. }),
            previous: runtime.selected.map(|index| index as usize),
        };
        let selected = if incapacitated {
            None
        } else {
            select(phase_rules, &ctx).map(|index| index as u32)
        };
        if selected != runtime.selected {
            runtime.since_frame = now;
            info!(
                "ggrs{{f={} behavior net_id={} rule={}}}",
                now,
                net_id,
                selected
                    .and_then(|index| phase_rules.get(index as usize))
                    .map(Behavior::name)
                    .unwrap_or("none")
            );
        }
        runtime.selected = selected;
        let rule = selected.and_then(|index| phase_rules.get(index as usize));

        // Charge : télégraphe, ruée, contact, refroidissement.
        // Retour au point de départ (X-6b) : règle `ReturnHome` des règles actives, s'il y en a une.
        let return_home = phase_rules.iter().find_map(|rule| match rule {
            Behavior::ReturnHome {
                wait, max_frames, ..
            } => Some((*wait, max_frames.unwrap_or(RETURN_MAX_FRAMES))),
            _ => None,
        });
        let mut begin_return = false;
        match (rule, runtime.charge.clone()) {
            (Some(Behavior::Charge { telegraph, .. }), ChargePhase::Idle) => {
                if let Some((_, target_pos)) = &player_target {
                    runtime.charge = ChargePhase::Telegraph {
                        until: now + telegraph,
                        target: (target_pos.x, target_pos.y),
                    };
                }
            }
            (Some(Behavior::Charge { .. }), ChargePhase::Telegraph { until, target }) => {
                if now >= until {
                    runtime.charge = ChargePhase::Rush {
                        until: now + CHARGE_RUSH_FRAMES,
                        target,
                    };
                }
            }
            (
                Some(Behavior::Charge { .. }),
                ChargePhase::Rush {
                    until,
                    target: frozen,
                },
            ) => {
                let contact = player_target
                    .as_ref()
                    .filter(|(_, pos)| position.distance(pos) <= ai_config.attack_range);
                let reached = position.distance(&fixed_math::FixedVec2::new(frozen.0, frozen.1))
                    < fixed_math::new(4.0);
                if let Some((player_id, _)) = contact {
                    runtime.charge_hit = Some((now, player_id.clone()));
                    info!(
                        "ggrs{{f={} behavior net_id={} charge_hit target={}}}",
                        now, net_id, player_id
                    );
                }
                if contact.is_some() || reached || now >= until {
                    runtime.charge = ChargePhase::Idle;
                    runtime.charge_ready_at = now + ai_config.attack_cooldown_frames;
                    begin_return = true;
                }
            }
            (_, ChargePhase::Idle) => {}
            // Une règle plus prioritaire (ex. `Flee`) interrompt la charge.
            (_, _) => {
                runtime.charge = ChargePhase::Idle;
                runtime.charge_ready_at = now + ai_config.attack_cooldown_frames;
            }
        }
        // Un coup de mêlée de cette frame ou de la précédente déclenche aussi le retour.
        if let MonsterState::Attacking {
            last_attack_frame, ..
        } = monster_state
        {
            begin_return |= last_attack_frame.saturating_add(1) >= now;
        }
        if let Some((wait, max_frames)) = return_home {
            if begin_return && runtime.returning == ReturnPhase::Idle {
                // Repli : un ennemi sans point posé au spawn garde l'endroit où il commence à reculer.
                if runtime.home.is_none() {
                    runtime.home = Some((position.x, position.y));
                }
                runtime.returning = ReturnPhase::Retreat {
                    until: now + max_frames,
                };
                info!("ggrs{{f={} return net_id={} phase=retreat}}", now, net_id);
            } else if matches!(rule, Some(Behavior::ReturnHome { .. })) {
                match runtime.returning.clone() {
                    ReturnPhase::Retreat { until } => {
                        let arrived = runtime.home.is_none_or(|(x, y)| {
                            position.distance(&fixed_math::FixedVec2::new(x, y))
                                < fixed_math::Fixed::from_num(RETURN_ARRIVE)
                        });
                        if arrived || now >= until {
                            // L'attente remplace le refroidissement de la charge.
                            runtime.returning = ReturnPhase::Wait { until: now + wait };
                            runtime.charge_ready_at = now + wait;
                            info!(
                                "ggrs{{f={} return net_id={} phase=wait arrived={}}}",
                                now, net_id, arrived
                            );
                        }
                    }
                    ReturnPhase::Wait { until } => {
                        if now >= until {
                            runtime.returning = ReturnPhase::Idle;
                            info!("ggrs{{f={} return net_id={} phase=done}}", now, net_id);
                        }
                    }
                    ReturnPhase::Idle => {}
                }
            }
        }

        // Garde (suivi de X-6b) : sans règle retenue, une garde écartée de son point d'apparition tente d'y
        // revenir au plus `max_frames` frames (un mur sur le trajet ne la fige pas pour toujours : elle
        // attend où elle est) ; le délai repart dès qu'une règle est retenue ou qu'elle est arrivée.
        runtime.guard_until = next_guard_until(
            guard_max_frames(phase_rules),
            rule.is_some() || runtime.provoker(now).is_some(),
            runtime.home,
            position,
            now,
            runtime.guard_until,
        );

        // Errance : nouvelle direction toutes les `WANDER_PERIOD` frames (flux `behaviors`).
        if matches!(rule, Some(Behavior::Wander)) && now >= runtime.wander_next {
            let turn = rng_streams.get_mut(BEHAVIORS_RNG_STREAM).next_fixed();
            let angle = turn.saturating_mul(fixed_math::FIXED_TAU);
            runtime.wander_dir = (fixed_math::cos_fixed(angle), fixed_math::sin_fixed(angle));
            runtime.wander_next = now + WANDER_PERIOD;
        }
    }
}

/// Un joueur porte un des tags ignorés (`Targeting::Nearest { ignore }`).
pub fn ignored(ignore: &[Tag], tags: Option<&Tags>) -> bool {
    !ignore.is_empty() && tags.is_some_and(|tags| ignore.iter().any(|tag| tags.has(tag)))
}

/// Déplacement imposé par un behavior nouveau : direction (unitaire) et multiplicateur de
/// vitesse ; `None` : déplacement d'origine (`Chase`, et pendant `Melee`/`Shoot`).
pub struct BehaviorMotion {
    pub direction: fixed_math::FixedVec2,
    pub speed_mult: fixed_math::Fixed,
}

/// Recul loin de la cible (`Flee`, `KeepDistance`, et le statut `Fear`, M3-T1) : la direction du
/// champ de recul de l'ennemi ; sans champ encore, droit à l'opposé de la cible ; avec un champ
/// mais sans issue (maximum local), à l'arrêt plutôt qu'un vecteur dans la roche.
pub fn flee_motion(
    flow_field_cache: &FlowFieldCache,
    nav_key: NavKey,
    position: fixed_math::FixedVec2,
    body: &AgentBody,
    target: Option<fixed_math::FixedVec2>,
) -> BehaviorMotion {
    let retreat = flow_field_cache
        .retreat_direction(nav_key, position, body)
        .or_else(|| {
            // Before a field exists, retain the startup behavior. With a field,
            // a local maximum is a safe stop, not a vector into the rock.
            flow_field_cache
                .get_flow_field(nav_key)
                .is_none()
                .then(|| target.map(|t| (position - t).normalize_or_zero()))
                .flatten()
        });
    match retreat {
        Some(direction) => BehaviorMotion {
            direction,
            speed_mult: fixed_math::FIXED_ONE,
        },
        None => BehaviorMotion {
            direction: fixed_math::FixedVec2::ZERO,
            speed_mult: fixed_math::FIXED_ZERO,
        },
    }
}

/// Déplacement du behavior retenu (appelé par `move_enemies` pour les ennemis à
/// [`BehaviorRuntime`]). `target` : position de la cible connue.
pub fn behavior_motion(
    rules: &[Behavior],
    runtime: &BehaviorRuntime,
    now: u32,
    position: fixed_math::FixedVec2,
    target: Option<fixed_math::FixedVec2>,
    flow_field_cache: &FlowFieldCache,
    // D41 + D38 : champ de l'ennemi (profil, gabarit), pour le recul.
    nav_key: NavKey,
    body: &AgentBody,
    // M2-T8 : place de l'ennemi dans son escouade (`Formation`).
    slot: Option<&super::squad::SquadSlot>,
) -> Option<BehaviorMotion> {
    let Some(rule) = runtime.selected.and_then(|index| rules.get(index as usize)) else {
        return guard_motion(rules, runtime, now, position);
    };
    let still = || BehaviorMotion {
        direction: fixed_math::FixedVec2::ZERO,
        speed_mult: fixed_math::FIXED_ZERO,
    };
    match rule {
        Behavior::KeepDistance { .. } | Behavior::Flee => Some(flee_motion(
            flow_field_cache,
            nav_key,
            position,
            body,
            target,
        )),
        Behavior::Strafe => {
            let to_target = (target? - position).normalize_or_zero();
            let perpendicular = fixed_math::FixedVec2::new(-to_target.y, to_target.x);
            let flip = (now.saturating_sub(runtime.since_frame) / STRAFE_PERIOD) % 2 == 1;
            Some(BehaviorMotion {
                direction: if flip {
                    fixed_math::FixedVec2::ZERO - perpendicular
                } else {
                    perpendicular
                },
                speed_mult: fixed_math::FIXED_ONE,
            })
        }
        // Loin de la cible : le flow field d'origine. À portée de formation : droit vers la
        // place sur l'arc, puis `Strafe` léger autour.
        Behavior::Formation { .. } => {
            let slot = slot?;
            if position.distance(&slot.target) > slot.radius.saturating_mul(fixed_math::new(2.0)) {
                return None;
            }
            if position.distance(&slot.place)
                > fixed_math::new(super::squad::FORMATION_TOLERANCE as f32)
            {
                return Some(BehaviorMotion {
                    direction: (slot.place - position).normalize_or_zero(),
                    speed_mult: fixed_math::FIXED_ONE,
                });
            }
            let to_target = (slot.target - position).normalize_or_zero();
            let perpendicular = fixed_math::FixedVec2::new(-to_target.y, to_target.x);
            let flip = (now.saturating_sub(runtime.since_frame) / STRAFE_PERIOD) % 2 == 1;
            Some(BehaviorMotion {
                direction: if flip {
                    fixed_math::FixedVec2::ZERO - perpendicular
                } else {
                    perpendicular
                },
                speed_mult: fixed_math::new(super::squad::FORMATION_STRAFE_MULT),
            })
        }
        Behavior::Wander => Some(BehaviorMotion {
            direction: fixed_math::FixedVec2::new(runtime.wander_dir.0, runtime.wander_dir.1),
            speed_mult: fixed_math::FIXED_HALF,
        }),
        Behavior::Charge { .. } => Some(match &runtime.charge {
            ChargePhase::Rush { target, .. } => BehaviorMotion {
                direction: (fixed_math::FixedVec2::new(target.0, target.1) - position)
                    .normalize_or_zero(),
                speed_mult: fixed_math::Fixed::from_num(CHARGE_SPEED_MULT),
            },
            _ => still(),
        }),
        // X-6b : recule droit vers le point de départ (la cible reste en face, voir
        // `behavior_extra`), immobile à l'arrivée et pendant l'attente.
        Behavior::ReturnHome { speed, .. } => Some(match (&runtime.returning, runtime.home) {
            (ReturnPhase::Retreat { .. }, Some((x, y)))
                if position.distance(&fixed_math::FixedVec2::new(x, y))
                    >= fixed_math::Fixed::from_num(RETURN_ARRIVE) =>
            {
                BehaviorMotion {
                    direction: (fixed_math::FixedVec2::new(x, y) - position).normalize_or_zero(),
                    speed_mult: speed.unwrap_or(fixed_math::FIXED_ONE),
                }
            }
            _ => still(),
        }),
        // X-6c : trajet droit vers le point abrité choisi au déclenchement, puis immobile à l'abri.
        Behavior::TakeCover { speed, .. } => Some(match &runtime.cover {
            CoverPhase::Moving { point, .. }
                if position.distance(&fixed_math::FixedVec2::new(point.0, point.1))
                    >= fixed_math::Fixed::from_num(RETURN_ARRIVE) =>
            {
                BehaviorMotion {
                    direction: (fixed_math::FixedVec2::new(point.0, point.1) - position)
                        .normalize_or_zero(),
                    speed_mult: speed.unwrap_or(fixed_math::FIXED_ONE),
                }
            }
            _ => still(),
        }),
        // C-9 : trajet droit vers la position choisie au déclenchement, d'où la ligne de tir est dégagée.
        Behavior::ClearShot { speed, .. } => Some(match &runtime.shot {
            ShotPhase::Moving { point, .. }
                if position.distance(&fixed_math::FixedVec2::new(point.0, point.1))
                    >= fixed_math::Fixed::from_num(RETURN_ARRIVE) =>
            {
                BehaviorMotion {
                    direction: (fixed_math::FixedVec2::new(point.0, point.1) - position)
                        .normalize_or_zero(),
                    speed_mult: speed.unwrap_or(fixed_math::FIXED_ONE),
                }
            }
            _ => still(),
        }),
        _ => None,
    }
}

/// Vitesse (multiplicateur facultatif) de la garde d'un `ReturnHome { guard: true }` listé, `None`
/// sans garde.
fn guard_speed(rules: &[Behavior]) -> Option<Option<fixed_math::Fixed>> {
    rules.iter().find_map(|rule| match rule {
        Behavior::ReturnHome {
            guard: true, speed, ..
        } => Some(*speed),
        _ => None,
    })
}

/// Durée maximale du retour de la garde d'un `ReturnHome { guard: true }` listé (`max_frames`, repli
/// [`RETURN_MAX_FRAMES`]), `None` sans garde.
fn guard_max_frames(rules: &[Behavior]) -> Option<u32> {
    rules.iter().find_map(|rule| match rule {
        Behavior::ReturnHome {
            guard: true,
            max_frames,
            ..
        } => Some(max_frames.unwrap_or(RETURN_MAX_FRAMES)),
        _ => None,
    })
}

/// Aucune case de mur sous la boîte (le bord supérieur exact n'ouvre pas la case suivante).
fn body_cells_free(cache: &FlowFieldCache, body: &combat::grid::Aabb) -> bool {
    let low = super::navigation::GridPos::from_fixed(body.min);
    let high = super::navigation::GridPos::from_fixed(fixed_math::FixedVec2::new(
        body.max.x - fixed_math::Fixed::from_bits(1),
        body.max.y - fixed_math::Fixed::from_bits(1),
    ));
    (low.x..=high.x).all(|x| {
        (low.y..=high.y).all(|y| {
            !cache
                .wall_cells
                .contains(&super::navigation::GridPos::new(x, y))
        })
    })
}

/// Frame où la garde renonce à rejoindre son point d'apparition : posée quand, sans règle retenue,
/// elle est écartée du point de `RETURN_ARRIVE` ou plus (`now + max_frames`), conservée tant que cela
/// dure, `None` sinon (règle retenue, arrivée, pas de garde ou de point).
fn next_guard_until(
    max_frames: Option<u32>,
    has_rule: bool,
    home: Option<(fixed_math::Fixed, fixed_math::Fixed)>,
    position: fixed_math::FixedVec2,
    now: u32,
    current: Option<u32>,
) -> Option<u32> {
    let max_frames = max_frames.filter(|_| !has_rule)?;
    let (x, y) = home?;
    (position.distance(&fixed_math::FixedVec2::new(x, y))
        >= fixed_math::Fixed::from_num(RETURN_ARRIVE))
    .then(|| current.unwrap_or(now.saturating_add(max_frames)))
}

/// Garde (suivi de X-6b) : aucune règle retenue et un `ReturnHome { guard: true }` listé : l'ennemi
/// retourne à son point d'apparition s'il en est écarté, sinon reste immobile ; jamais le champ de
/// flux d'origine. Le retour dure au plus `max_frames` (`guard_until`, posé par
/// `behavior_select_system`) : passé ce délai elle reste où elle est. `None` sans garde
/// (comportement d'avant, au bit près).
fn guard_motion(
    rules: &[Behavior],
    runtime: &BehaviorRuntime,
    now: u32,
    position: fixed_math::FixedVec2,
) -> Option<BehaviorMotion> {
    // C-5 (§133) : provoqué, la garde est levée (l'ennemi suit le mouvement d'origine vers sa cible) ;
    // elle reprend à la fin de la provocation et le retour au point d'apparition repart.
    if runtime.provoker(now).is_some() {
        return None;
    }
    let speed = guard_speed(rules)?;
    let (x, y) = runtime.home?;
    let home = fixed_math::FixedVec2::new(x, y);
    Some(
        if position.distance(&home) >= fixed_math::Fixed::from_num(RETURN_ARRIVE)
            && runtime.guard_until.is_none_or(|until| now < until)
        {
            BehaviorMotion {
                direction: (home - position).normalize_or_zero(),
                speed_mult: speed.unwrap_or(fixed_math::FIXED_ONE),
            }
        } else {
            BehaviorMotion {
                direction: fixed_math::FixedVec2::ZERO,
                speed_mult: fixed_math::FIXED_ZERO,
            }
        },
    )
}
/// Compléments de déplacement d'un behavior (X-6b, §119), ajoutés à [`BehaviorMotion`] par
/// `move_enemies` : `drift` est une vitesse **latérale absolue** (unités/s, ajoutée à la vitesse de
/// la direction), `face` la direction où regarder (sinon le sens de la vitesse).
pub struct MotionExtra {
    pub drift: fixed_math::FixedVec2,
    pub face: Option<fixed_math::FixedVec2>,
    /// Le déplacement est un retour au point de départ (`ReturnHome`, garde comprise) : `move_enemies`
    /// saute l'évasion par le champ de flux (qui mènerait vers le joueur) quand un mur l'arrête.
    pub homing: bool,
}

/// Compléments du behavior retenu ; `None` pour tout ce qui existait avant X-6b (aucune vitesse
/// ni orientation changées). `Charge` avec `zigzag` : pendant la ruée, onde triangulaire d'écart
/// maximal `amplitude` et de période `period` frames autour de l'axe vers la cible figée (vitesse
/// latérale `4 × amplitude / période` par frame, signe `+` sur le premier et le dernier quart de
/// période, `-` sur les deux quarts du milieu ; fonction de la seule frame de la ruée, sans RNG).
/// `ReturnHome` : recule ou attend en regardant la cible connue.
pub fn behavior_extra(
    rules: &[Behavior],
    runtime: &BehaviorRuntime,
    now: u32,
    position: fixed_math::FixedVec2,
    target: Option<fixed_math::FixedVec2>,
) -> Option<MotionExtra> {
    let Some(rule) = runtime.selected.and_then(|index| rules.get(index as usize)) else {
        // Garde sans règle retenue : il regarde la cible depuis son point (`guard_motion`).
        if runtime.provoker(now).is_some() {
            return None;
        }
        return guard_speed(rules).and(runtime.home).map(|_| MotionExtra {
            drift: fixed_math::FixedVec2::ZERO,
            face: target.map(|target| target - position),
            homing: true,
        });
    };
    match rule {
        Behavior::Charge {
            zigzag: Some(zigzag),
            ..
        } if zigzag.period > 0 => {
            let ChargePhase::Rush {
                until,
                target: frozen,
            } = &runtime.charge
            else {
                return None;
            };
            let elapsed = now.saturating_sub(until.saturating_sub(CHARGE_RUSH_FRAMES));
            let phase = elapsed % zigzag.period;
            let quarter = phase.saturating_mul(4);
            let positive = quarter < zigzag.period || quarter >= zigzag.period.saturating_mul(3);
            let axis =
                (fixed_math::FixedVec2::new(frozen.0, frozen.1) - position).normalize_or_zero();
            let perpendicular = fixed_math::FixedVec2::new(-axis.y, axis.x);
            // `FixedWide` : `amplitude × 240` sature un `Fixed` au-delà de ~136 (le lint borne aussi).
            let speed = fixed_math::Fixed::saturating_from_num(
                fixed_math::FixedWide::saturating_from_num(zigzag.amplitude)
                    * fixed_math::FixedWide::from_num(4 * 60)
                    / fixed_math::FixedWide::saturating_from_num(zigzag.period),
            );
            Some(MotionExtra {
                drift: if positive {
                    perpendicular * speed
                } else {
                    fixed_math::FixedVec2::ZERO - perpendicular * speed
                },
                face: None,
                homing: false,
            })
        }
        // `TakeCover` : il garde la cible en face pendant le trajet et à l'abri ; pas d'évasion par le
        // champ de flux (qui le ramènerait vers le joueur).
        Behavior::ReturnHome { .. } | Behavior::TakeCover { .. } | Behavior::ClearShot { .. } => {
            Some(MotionExtra {
                drift: fixed_math::FixedVec2::ZERO,
                face: target.map(|target| target - position),
                homing: true,
            })
        }
        _ => None,
    }
}

/// Dégât de contact d'une ruée (`Charge`), décidée à la frame précédente (comme
/// `enemy_attack_damage_translate_system` : un `DamageEvent` émis pendant `EnemyAI` serait
/// perdu). `RollbackSystemSet::CollisionDamage`, avant le résolveur.
pub fn charge_damage_translate_system(
    frame: Res<FrameCount>,
    mut damage_events: ResMut<FrameEvents<DamageEvent>>,
    enemy_query: Query<
        (
            &GgrsNetId,
            &Team,
            Option<&Tags>,
            &EnemyAiConfig,
            &BehaviorRuntime,
        ),
        With<Enemy>,
    >,
) {
    let Some(previous_frame) = frame.frame.checked_sub(1) else {
        return;
    };
    for (net_id, team, tags, ai_config, runtime) in order_iter!(enemy_query) {
        let Some((hit_frame, target)) = &runtime.charge_hit else {
            continue;
        };
        if *hit_frame != previous_frame {
            continue;
        }
        let mut tags = tags.cloned().unwrap_or_default();
        tags.insert(Tag::new("melee"));
        tags.insert(Tag::new("charge"));
        damage_events.send(DamageEvent {
            source: net_id.clone(),
            target: target.clone(),
            kind: DamageKind::Physical,
            amount: ai_config.attack_damage,
            frame: frame.frame,
            tags,
            source_team: *team,
            friendly_fire: ai_config.friendly_fire,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use behaviors::Behavior;

    fn rules(list: Vec<Behavior>) -> EnemyBehaviors {
        EnemyBehaviors {
            rules: list,
            ..Default::default()
        }
    }

    #[test]
    fn regle_derivee_sans_etat_nouveau() {
        let zombie = rules(vec![
            Behavior::Melee("zombie_claws".into()),
            Behavior::Chase {
                profile: "Ground".into(),
            },
        ]);
        let mut target = EnemyTarget::default();
        assert_eq!(
            current_rule(&zombie, None, &MonsterState::Idle, &target, false, 0),
            None
        );
        target.target = Some(GgrsNetId(1, String::new()));
        assert_eq!(
            current_rule(&zombie, None, &MonsterState::Chasing, &target, false, 0),
            Some("Chase")
        );
        let attacking = MonsterState::Attacking {
            target: super::super::state::AttackTarget::Player {
                net_id: GgrsNetId(1, String::new()),
            },
            last_attack_frame: 3,
        };
        assert_eq!(
            current_rule(&zombie, None, &attacking, &target, false, 0),
            Some("Melee")
        );
    }

    #[test]
    fn strafe_alterne_toutes_les_45_frames() {
        let drifter = rules(vec![Behavior::Strafe, Behavior::Wander]);
        let runtime = BehaviorRuntime {
            selected: Some(0),
            since_frame: 100,
            ..Default::default()
        };
        let cache = FlowFieldCache::default();
        let at = fixed_math::FixedVec2::ZERO;
        let target = Some(fixed_math::FixedVec2::new(
            fixed_math::new(100.0),
            fixed_math::FIXED_ZERO,
        ));
        let first = behavior_motion(
            &drifter.rules,
            &runtime,
            110,
            at,
            target,
            &cache,
            crate::character::enemy::ai::navigation::MOVEMENT_FLOW_KEY,
            &AgentBody {
                left: fixed_math::new(10.0),
                right: fixed_math::new(10.0),
                up: fixed_math::new(4.0),
                down: fixed_math::new(16.0),
            },
            None,
        )
        .unwrap();
        let second = behavior_motion(
            &drifter.rules,
            &runtime,
            150,
            at,
            target,
            &cache,
            crate::character::enemy::ai::navigation::MOVEMENT_FLOW_KEY,
            &AgentBody {
                left: fixed_math::new(10.0),
                right: fixed_math::new(10.0),
                up: fixed_math::new(4.0),
                down: fixed_math::new(16.0),
            },
            None,
        )
        .unwrap();
        // Perpendiculaire à la cible (axe x) : le long de y, sens opposés.
        assert_eq!(first.direction.x, fixed_math::FIXED_ZERO);
        assert!(first.direction.y > fixed_math::FIXED_ZERO);
        assert!(second.direction.y < fixed_math::FIXED_ZERO);
    }

    #[test]
    fn charge_immobile_pendant_le_telegraphe_puis_rapide() {
        let charger = rules(vec![Behavior::Charge {
            telegraph: 30,
            zigzag: None,
        }]);
        let cache = FlowFieldCache::default();
        let at = fixed_math::FixedVec2::ZERO;
        let frozen = (fixed_math::new(50.0), fixed_math::FIXED_ZERO);
        let mut runtime = BehaviorRuntime {
            selected: Some(0),
            charge: ChargePhase::Telegraph {
                until: 30,
                target: frozen,
            },
            ..Default::default()
        };
        let telegraph = behavior_motion(
            &charger.rules,
            &runtime,
            10,
            at,
            None,
            &cache,
            crate::character::enemy::ai::navigation::MOVEMENT_FLOW_KEY,
            &AgentBody {
                left: fixed_math::new(10.0),
                right: fixed_math::new(10.0),
                up: fixed_math::new(4.0),
                down: fixed_math::new(16.0),
            },
            None,
        )
        .unwrap();
        assert_eq!(telegraph.speed_mult, fixed_math::FIXED_ZERO);
        runtime.charge = ChargePhase::Rush {
            until: 90,
            target: frozen,
        };
        let rush = behavior_motion(
            &charger.rules,
            &runtime,
            40,
            at,
            None,
            &cache,
            crate::character::enemy::ai::navigation::MOVEMENT_FLOW_KEY,
            &AgentBody {
                left: fixed_math::new(10.0),
                right: fixed_math::new(10.0),
                up: fixed_math::new(4.0),
                down: fixed_math::new(16.0),
            },
            None,
        )
        .unwrap();
        assert_eq!(rush.speed_mult, fixed_math::Fixed::from_num(3));
        assert!(rush.direction.x > fixed_math::new(0.99));
    }

    /// Suivi de X-6b : `amplitude × 240` dépasserait un `Fixed` (±32768) dès 136 ; calculé en `FixedWide`,
    /// la vitesse latérale reste `4 × 60 × amplitude / période` (200 × 240 / 24 = 2000).
    #[test]
    fn zigzag_lateral_speed_does_not_saturate() {
        let charger = rules(vec![Behavior::Charge {
            telegraph: 30,
            zigzag: Some(behaviors::Zigzag {
                amplitude: fixed_math::Fixed::from_num(200),
                period: 24,
            }),
        }]);
        let runtime = BehaviorRuntime {
            selected: Some(0),
            charge: ChargePhase::Rush {
                until: CHARGE_RUSH_FRAMES,
                target: (fixed_math::new(50.0), fixed_math::FIXED_ZERO),
            },
            ..Default::default()
        };
        let extra = behavior_extra(
            &charger.rules,
            &runtime,
            0,
            fixed_math::FixedVec2::ZERO,
            None,
        )
        .unwrap();
        assert_eq!(extra.drift.y, fixed_math::Fixed::from_num(2000));
        assert!(!extra.homing);
    }

    /// Suivi de X-6b : le regard et le recul (`homing`, pas d'évasion par le champ de flux) valent pour
    /// `ReturnHome` retenu et pour la garde sans règle retenue ; jamais sans garde ni pour une charge.
    #[test]
    fn homing_covers_the_return_and_the_guard_only() {
        let home = Some((fixed_math::new(10.0), fixed_math::FIXED_ZERO));
        let target = Some(fixed_math::FixedVec2::new(
            fixed_math::new(-30.0),
            fixed_math::FIXED_ZERO,
        ));
        let at = fixed_math::FixedVec2::ZERO;
        let guard = Behavior::ReturnHome {
            wait: 10,
            speed: None,
            max_frames: None,
            guard: true,
        };
        let plain = Behavior::ReturnHome {
            wait: 10,
            speed: None,
            max_frames: None,
            guard: false,
        };
        let charge = Behavior::Charge {
            telegraph: 10,
            zigzag: None,
        };
        let extra = |list: Vec<Behavior>, selected: Option<u32>| {
            let runtime = BehaviorRuntime {
                selected,
                home,
                ..Default::default()
            };
            behavior_extra(&rules(list).rules, &runtime, 0, at, target)
        };
        // Retour retenu : homing, regard vers la cible (ouest).
        let returning = extra(vec![plain.clone(), charge.clone()], Some(0)).unwrap();
        assert!(returning.homing);
        assert!(returning.face.unwrap().x < fixed_math::FIXED_ZERO);
        // Garde sans règle retenue : homing et regard sur la cible.
        let guarding = extra(vec![guard, charge.clone()], None).unwrap();
        assert!(guarding.homing);
        assert!(guarding.face.unwrap().x < fixed_math::FIXED_ZERO);
        // Sans garde : rien (comportement d'avant). Charge retenue hors ruée : rien.
        assert!(extra(vec![plain, charge.clone()], None).is_none());
        assert!(extra(vec![charge], Some(0)).is_none());
    }

    /// Suivi de X-6b : la garde ramène l'ennemi écarté à son point (vitesse du `ReturnHome`) puis le
    /// fige à moins de `RETURN_ARRIVE` ; sans garde listée, `behavior_motion` reste `None` (champ de flux).
    #[test]
    fn guard_returns_to_the_spawn_point_then_holds() {
        let motion = |list: Vec<Behavior>, position: fixed_math::FixedVec2| {
            let runtime = BehaviorRuntime {
                selected: None,
                home: Some((fixed_math::new(100.0), fixed_math::FIXED_ZERO)),
                ..Default::default()
            };
            behavior_motion(
                &rules(list).rules,
                &runtime,
                0,
                position,
                None,
                &FlowFieldCache::default(),
                crate::character::enemy::ai::navigation::MOVEMENT_FLOW_KEY,
                &AgentBody {
                    left: fixed_math::new(10.0),
                    right: fixed_math::new(10.0),
                    up: fixed_math::new(4.0),
                    down: fixed_math::new(16.0),
                },
                None,
            )
        };
        let guard = || {
            vec![Behavior::ReturnHome {
                wait: 10,
                speed: Some(fixed_math::Fixed::from_num(2)),
                max_frames: None,
                guard: true,
            }]
        };
        let away = motion(guard(), fixed_math::FixedVec2::ZERO).unwrap();
        assert!(away.direction.x > fixed_math::new(0.99));
        assert_eq!(away.speed_mult, fixed_math::Fixed::from_num(2));
        let home = fixed_math::FixedVec2::new(fixed_math::new(101.0), fixed_math::FIXED_ZERO);
        assert_eq!(
            motion(guard(), home).unwrap().speed_mult,
            fixed_math::FIXED_ZERO
        );
        let no_guard = vec![Behavior::ReturnHome {
            wait: 10,
            speed: None,
            max_frames: None,
            guard: false,
        }];
        assert!(motion(no_guard, fixed_math::FixedVec2::ZERO).is_none());
    }

    /// Suivi de X-6b : une garde que le recul ne peut pas finir (mur sur le trajet) renonce après
    /// `max_frames` et reste où elle est ; le délai repart quand une règle est retenue ou à l'arrivée.
    #[test]
    fn a_blocked_guard_gives_up_after_max_frames() {
        let home = Some((fixed_math::new(100.0), fixed_math::FIXED_ZERO));
        let stuck = fixed_math::FixedVec2::ZERO;
        let list = vec![Behavior::ReturnHome {
            wait: 10,
            speed: None,
            max_frames: Some(50),
            guard: true,
        }];
        let max = guard_max_frames(&list);
        assert_eq!(max, Some(50));
        // Première frame écartée, sans règle : le délai est posé, puis conservé.
        let until = next_guard_until(max, false, home, stuck, 200, None);
        assert_eq!(until, Some(250));
        assert_eq!(next_guard_until(max, false, home, stuck, 230, until), until);
        let motion = |now: u32| {
            let runtime = BehaviorRuntime {
                home,
                guard_until: until,
                ..Default::default()
            };
            guard_motion(&list, &runtime, now, stuck)
                .unwrap()
                .speed_mult
        };
        assert_ne!(motion(249), fixed_math::FIXED_ZERO);
        assert_eq!(motion(250), fixed_math::FIXED_ZERO);
        // Une règle retenue, ou l'arrivée, remet le délai à zéro (`None`).
        assert_eq!(next_guard_until(max, true, home, stuck, 300, until), None);
        let arrived = fixed_math::FixedVec2::new(fixed_math::new(99.0), fixed_math::FIXED_ZERO);
        assert_eq!(
            next_guard_until(max, false, home, arrived, 300, until),
            None
        );
        // Sans garde, rien ne change.
        assert_eq!(next_guard_until(None, false, home, stuck, 300, None), None);
    }

    #[test]
    fn errance_meme_graine_memes_directions() {
        let draw = |seed: u32| -> Vec<fixed_math::Fixed> {
            let mut streams = RngStreams::new(seed);
            (0..5)
                .map(|_| streams.get_mut(BEHAVIORS_RNG_STREAM).next_fixed())
                .collect()
        };
        assert_eq!(draw(42), draw(42));
        assert_ne!(draw(42), draw(43));
    }

    #[test]
    fn tags_ignores() {
        let ghost = Tag::new("ghost");
        let mut tags = Tags::new();
        tags.insert(ghost.clone());
        assert!(ignored(std::slice::from_ref(&ghost), Some(&tags)));
        assert!(!ignored(&[], Some(&tags)));
        assert!(!ignored(&[Tag::new("other")], Some(&tags)));
        assert!(!ignored(std::slice::from_ref(&ghost), None));
    }

    /// D90 : un ennemi sans règles de comportement ni statuts (`Statuses` est retiré dès qu'il est
    /// vide) dont la peur est finie garde-t-il `MeleeHold` ? Non : le système le voit encore par la
    /// retenue qu'il porte et la lève.
    #[test]
    fn la_retenue_d_une_peur_finie_est_levee_sans_regles_de_comportement() {
        use combat::weapons::melee::MeleeHold;
        let mut app = App::new();
        app.add_systems(Update, melee_hold_system);
        let held = app
            .world_mut()
            .spawn((Enemy {}, GgrsNetId(1, "follower".into()), MeleeHold))
            .id();
        let free = app
            .world_mut()
            .spawn((Enemy {}, GgrsNetId(2, "autre".into())))
            .id();
        app.update();
        assert!(!app.world().entity(held).contains::<MeleeHold>());
        assert!(!app.world().entity(free).contains::<MeleeHold>());
    }
}
