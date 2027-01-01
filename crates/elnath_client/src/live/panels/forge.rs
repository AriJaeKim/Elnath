//! Skill Forge HUD panel (`X` toggle).
//!
//! Picks the five slots of a technique, previews what they compile to with the
//! same [`compile_skill`] the simulation runs, and shows the technique belt.
//! Inscribing and using a technique submit only through [`QueuedIntent`].
//!
//! `Enter` opens an optional contrasting-case comparison: two compiled
//! previews side by side, `1`/`2` to judge which buys more base damage per
//! stamina, then both exact ratios. It only reads; `Enter` again leaves it.
use crate::{
    Player,
    dialogue::{Speech, tr},
    hud,
    live::{
        Motion, QueuedIntent, RegionJournal,
        input_owner::{InputOwner, PanelId, resolve},
        sample,
    },
    online::Snapshot,
    practice::permille,
};
use bevy::{ecs::change_detection::Tick, prelude::*};
use elnath_core::{
    DISCIPLINE_ALCHEMY, DISCIPLINE_COMBAT, DISCIPLINE_FORAGING, DISCIPLINE_HAIRSTYLING,
    DISCIPLINE_SMITHING, DisciplineId, RulesRegistry,
    skill_forge::{
        Catalyst, CompiledSkill, ContrastingPair, Delivery, FollowUp, Footwork, ForgeError,
        SkillRecipe, Trigger, compile_skill, contrasting_efficiency_pair,
    },
    specialization::discipline_dedication_level,
};
use elnath_sim::{MAX_TECHNIQUE_BELT_SLOTS, RegionIntent, TechniqueBeltView};

/// Warm coral for parts that do not combine and unmet requirements; meets WCAG
/// 2.1 AA (>= 4.5:1) against [`hud::INK`].
const WARN: Color = Color::srgb_u8(255, 142, 110);

const PANEL_WIDTH: i32 = 456;
const PANEL_HEIGHT: i32 = 378;
const PANEL_BOTTOM: i32 = 240;
const PANEL_LEFT: i32 = 412;

/// Rows the player can select: the five technique slots, then the belt slot.
const ROWS: usize = 6;
const BELT_ROW: usize = ROWS - 1;

/// Lines of one case column: number, five slots, damage, stamina, ratio.
const CASE_LINES: usize = 9;
const CASE_WIDTH: i32 = 208;

/// Where the player is in the optional comparison.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
enum Compare {
    #[default]
    Off,
    Asking,
    /// The column the player judged more efficient.
    Revealed(usize),
}

#[derive(Resource, Default)]
pub(crate) struct ForgePanel {
    pub(crate) open: bool,
    row: usize,
    /// Indices into each slot's `ALL`.
    picks: [usize; BELT_ROW],
    belt: usize,
    compare: Compare,
}

/// How many values row `row` cycles through.
fn choices(row: usize) -> usize {
    match row {
        0 => Delivery::ALL.len(),
        1 => Footwork::ALL.len(),
        2 => Trigger::ALL.len(),
        3 => Catalyst::ALL.len(),
        4 => FollowUp::ALL.len(),
        _ => MAX_TECHNIQUE_BELT_SLOTS,
    }
}

type Slots = (Delivery, Footwork, Trigger, Catalyst, FollowUp);

fn slots(picks: [usize; BELT_ROW]) -> Slots {
    (
        Delivery::ALL[picks[0]],
        Footwork::ALL[picks[1]],
        Trigger::ALL[picks[2]],
        Catalyst::ALL[picks[3]],
        FollowUp::ALL[picks[4]],
    )
}

/// What the simulation would compile these slots to.
fn preview(
    (delivery, footwork, trigger, catalyst, follow_up): Slots,
) -> Result<CompiledSkill, ForgeError> {
    compile_skill(
        &SkillRecipe::from_slots(delivery, footwork, trigger, catalyst, follow_up),
        RulesRegistry::builtin(),
    )
}

fn inscribe(
    belt: usize,
    (delivery, footwork, trigger, catalyst, follow_up): Slots,
) -> RegionIntent {
    RegionIntent::InscribeScroll {
        belt: belt as u8,
        delivery,
        footwork,
        trigger,
        catalyst,
        follow_up,
    }
}

/// The two cases for these slots, in display order. The order follows the
/// recipe digest, so the efficient case is not always on the same side.
fn cases((delivery, footwork, trigger, catalyst, follow_up): Slots) -> Option<ContrastingPair> {
    let anchor = SkillRecipe::from_slots(delivery, footwork, trigger, catalyst, follow_up);
    let pair = contrasting_efficiency_pair(&anchor, RulesRegistry::builtin())
        .ok()
        .flatten()?;
    Some(if pair.cases[0].recipe_digest[0] & 1 == 0 {
        pair
    } else {
        pair.reversed()
    })
}

#[derive(Component)]
struct Plate;

#[derive(Component)]
enum Line {
    Title,
    Close,
    Hint,
    Header,
    Row(usize),
    Timing,
    Impact,
    Needs,
    Belt(usize),
    /// The comparison's key prompt.
    Compare,
    /// Column, then line.
    Case(usize, usize),
}

pub(super) fn register(app: &mut App) {
    if crate::qa::staged(app.world()) {
        return;
    }
    app.init_resource::<ForgePanel>()
        .add_systems(Startup, spawn)
        .add_systems(PreUpdate, input.after(resolve).before(sample))
        .add_systems(Update, refresh.before(hud::fit));
}

fn spawn(mut commands: Commands) {
    commands
        .spawn((
            hud::panel(
                PANEL_WIDTH,
                PANEL_HEIGHT,
                PANEL_BOTTOM,
                Val::Auto,
                px(PANEL_LEFT),
                hud::AQUA,
            ),
            Plate,
            GlobalZIndex(45),
            Visibility::Hidden,
        ))
        .with_children(|p| {
            p.spawn((hud::row("", 16., hud::LIME, [14, 10], 320), Line::Title));
            p.spawn((hud::row("", 14., hud::AQUA, [344, 12], 96), Line::Close));
            p.spawn((hud::row("", 14., Color::WHITE, [14, 36], 426), Line::Hint));
            p.spawn((hud::row("", 14., hud::LIME, [14, 60], 426), Line::Header));
            for row in 0..ROWS {
                p.spawn((
                    hud::row("", 14., Color::WHITE, [14, 82 + row as i32 * 22], 426),
                    Line::Row(row),
                ));
            }
            for (y, line) in [(220, Line::Timing), (242, Line::Impact), (264, Line::Needs)] {
                p.spawn((hud::row("", 14., Color::WHITE, [14, y], 426), line));
            }
            for slot in 0..MAX_TECHNIQUE_BELT_SLOTS {
                p.spawn((
                    hud::row("", 13.5, hud::AQUA, [14, 290 + slot as i32 * 20], 426),
                    Line::Belt(slot),
                ));
            }
            p.spawn((hud::row("", 14., hud::AQUA, [232, 60], 208), Line::Compare));
            // Empty until the comparison is open, over the rows it blanks.
            for column in 0..2 {
                for line in 0..CASE_LINES {
                    let at = [14 + column as i32 * 218, 82 + line as i32 * 22];
                    p.spawn((
                        hud::row("", 14., Color::WHITE, at, CASE_WIDTH),
                        Line::Case(column, line),
                    ));
                }
            }
        });
}

fn input(
    keys: Res<ButtonInput<KeyCode>>,
    owner: Res<InputOwner>,
    player: Query<(&Motion, &Transform), With<Player>>,
    mut panel: ResMut<ForgePanel>,
    mut queued: ResMut<QueuedIntent>,
) {
    let open = owner.owns(PanelId::Forge);
    if panel.open != open {
        panel.open = open;
        panel.compare = Compare::Off;
        return;
    }
    if !open && !owner.gameplay() {
        return;
    }
    // A fight needs the technique without the panel in the way.
    if keys.just_pressed(KeyCode::Backslash) {
        if queued.0.is_none() {
            let facing = player.iter().next().map_or(Vec3::Z, |(motion, transform)| {
                motion.facing.unwrap_or(transform.rotation) * Vec3::Z
            });
            queued.0 = Some(RegionIntent::UseTechnique {
                belt: panel.belt as u8,
                target: None,
                aim: permille(facing),
            });
        }
        return;
    }
    if !open {
        return;
    }
    if keys.just_pressed(KeyCode::Enter) {
        panel.compare = match panel.compare {
            Compare::Off => Compare::Asking,
            Compare::Asking | Compare::Revealed(_) => Compare::Off,
        };
    } else if panel.compare == Compare::Asking
        && keys.any_just_pressed([KeyCode::Digit1, KeyCode::Digit2])
    {
        if cases(slots(panel.picks)).is_some() {
            panel.compare = Compare::Revealed(usize::from(!keys.just_pressed(KeyCode::Digit1)));
        }
    } else if keys.just_pressed(KeyCode::KeyZ) {
        panel.compare = Compare::Off;
        panel.row = (panel.row + 1) % ROWS;
    } else if keys.just_pressed(KeyCode::Semicolon) || keys.just_pressed(KeyCode::Quote) {
        panel.compare = Compare::Off;
        let row = panel.row;
        let count = choices(row);
        let step = if keys.just_pressed(KeyCode::Quote) {
            1
        } else {
            count - 1
        };
        let value = if row == BELT_ROW {
            &mut panel.belt
        } else {
            &mut panel.picks[row]
        };
        *value = (*value + step) % count;
    } else if keys.just_pressed(KeyCode::Slash) && queued.0.is_none() {
        queued.0 = Some(inscribe(panel.belt, slots(panel.picks)));
    }
}

fn delivery_key(delivery: Delivery) -> &'static str {
    match delivery {
        Delivery::Thrust => "forge-delivery-thrust",
        Delivery::WideCleave => "forge-delivery-cleave",
        Delivery::OverheadSmash => "forge-delivery-smash",
        Delivery::SpinSweep => "forge-delivery-spin",
        Delivery::ThrownCatalyst => "forge-delivery-throw",
        Delivery::GuardPulse => "forge-delivery-pulse",
        Delivery::FeintStep => "forge-delivery-feint",
    }
}

fn footwork_key(footwork: Footwork) -> &'static str {
    match footwork {
        Footwork::Planted => "forge-footwork-planted",
        Footwork::LungeStep => "forge-footwork-lunge",
        Footwork::Backstep => "forge-footwork-backstep",
        Footwork::SidestepArc => "forge-footwork-sidestep",
        Footwork::VaultLeap => "forge-footwork-vault",
        Footwork::GaleDash => "forge-footwork-dash",
    }
}

fn trigger_key(trigger: Trigger) -> &'static str {
    match trigger {
        Trigger::Immediate => "forge-trigger-instant",
        Trigger::ChargeHold => "forge-trigger-charge",
        Trigger::ComboFinisher => "forge-trigger-finisher",
        Trigger::OnParryCounter => "forge-trigger-parry",
        Trigger::OnDodgeCancel => "forge-trigger-dodge",
        Trigger::AirborneDrop => "forge-trigger-drop",
    }
}

fn catalyst_key(catalyst: Catalyst) -> &'static str {
    match catalyst {
        Catalyst::None => "forge-none",
        Catalyst::ArmorBreak => "forge-catalyst-armor",
        Catalyst::HeavyEdge => "forge-catalyst-edge",
        Catalyst::EmberCoat => "forge-catalyst-ember",
        Catalyst::FrostMist => "forge-catalyst-frost",
        Catalyst::TonicSplash => "forge-catalyst-tonic",
        Catalyst::MomentumCarry => "forge-catalyst-momentum",
        Catalyst::WindPush => "forge-catalyst-wind",
        Catalyst::CalmFocus => "forge-catalyst-calm",
        Catalyst::SilkRibbonSnare => "forge-catalyst-ribbon",
        Catalyst::GroundingWard => "forge-catalyst-ground",
        Catalyst::SparkFlash => "forge-catalyst-spark",
    }
}

fn follow_key(follow_up: FollowUp) -> &'static str {
    match follow_up {
        FollowUp::None => "forge-none",
        FollowUp::ComboLink => "forge-follow-link",
        FollowUp::GuardFlow => "forge-follow-guard",
        FollowUp::QuickStepOut => "forge-follow-step",
    }
}

fn discipline_key(id: DisciplineId) -> &'static str {
    match id {
        DISCIPLINE_FORAGING => "focus-discipline-foraging",
        DISCIPLINE_SMITHING => "focus-discipline-smithing",
        DISCIPLINE_ALCHEMY => "focus-discipline-alchemy",
        DISCIPLINE_COMBAT => "focus-discipline-combat",
        DISCIPLINE_HAIRSTYLING => "focus-discipline-hairstyling",
        _ => "forge-none",
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct PanelSnapshot {
    row: usize,
    picks: [usize; BELT_ROW],
    belt: usize,
    equipped: TechniqueBeltView,
    /// Whether the player's discipline opens the picked catalyst.
    qualified: bool,
    compare: Compare,
}

fn read_snapshot(
    panel: &ForgePanel,
    journal: Option<&RegionJournal>,
    online: Option<&Snapshot>,
) -> PanelSnapshot {
    let (equipped, disciplines) = if let Some(snapshot) = online {
        (
            snapshot.owner.mastery.belt,
            Some(&snapshot.owner.disciplines),
        )
    } else {
        let sim = journal.map(|journal| journal.sim());
        (
            sim.and_then(|sim| sim.owner_mastery(0))
                .map_or_else(TechniqueBeltView::default, |mastery| mastery.belt),
            sim.and_then(|sim| sim.disciplines(0)),
        )
    };
    let need = slots(panel.picks).3.discipline_requirement();
    PanelSnapshot {
        row: panel.row,
        picks: panel.picks,
        belt: panel.belt,
        equipped,
        qualified: need.is_none_or(|need| {
            disciplines.is_some_and(|held| {
                discipline_dedication_level(held, need.discipline, RulesRegistry::builtin())
                    >= need.min_level
            })
        }),
        compare: panel.compare,
    }
}

#[derive(Default)]
struct RefreshCache {
    speech_tick: Option<Tick>,
    last_open: bool,
    last_state: Option<PanelSnapshot>,
}

fn row_text(speech: &Speech, snapshot: &PanelSnapshot, row: usize) -> String {
    let (delivery, footwork, trigger, catalyst, follow_up) = slots(snapshot.picks);
    let (name, value) = match row {
        0 => ("forge-slot-delivery", delivery_key(delivery)),
        1 => ("forge-slot-footwork", footwork_key(footwork)),
        2 => ("forge-slot-trigger", trigger_key(trigger)),
        3 => ("forge-slot-catalyst", catalyst_key(catalyst)),
        4 => ("forge-slot-follow", follow_key(follow_up)),
        _ => ("forge-slot-belt", ""),
    };
    let value = if row == BELT_ROW {
        (snapshot.belt + 1).to_string()
    } else {
        speech.label(value)
    };
    let key = if row == snapshot.row {
        "forge-row-selected"
    } else {
        "forge-row"
    };
    tr!(speech, key, name = speech.label(name), value = value)
}

fn belt_text(speech: &Speech, belt: &TechniqueBeltView, slot: usize) -> String {
    match belt.slots[slot] {
        Some(held) => tr!(
            speech,
            "forge-belt-filled",
            slot = slot + 1,
            delivery = speech.label(delivery_key(held.delivery)),
            footwork = speech.label(footwork_key(held.footwork)),
            trigger = speech.label(trigger_key(held.trigger)),
            catalyst = speech.label(catalyst_key(held.catalyst)),
            follow = speech.label(follow_key(held.follow_up))
        ),
        None => tr!(speech, "forge-belt-empty", slot = slot + 1),
    }
}

/// One line of one case. Ratios appear only once the player has answered.
fn case_text(
    speech: &Speech,
    pair: Option<&ContrastingPair>,
    compare: Compare,
    column: usize,
    line: usize,
) -> String {
    let Some(pair) = pair else {
        return if line == 0 && column == 0 {
            "---".into()
        } else {
            String::new()
        };
    };
    let case = &pair.cases[column];
    match line {
        0 if compare == Compare::Revealed(column) => format!("> [{}] <", column + 1),
        0 => format!("[{}]", column + 1),
        1 => speech.label(delivery_key(case.delivery)),
        2 => speech.label(footwork_key(case.footwork)),
        3 => speech.label(trigger_key(case.trigger)),
        4 => speech.label(catalyst_key(case.catalyst)),
        5 => speech.label(follow_key(case.follow_up)),
        6 => tr!(
            speech,
            "forge-compare-damage",
            value = case.base_damage.to_string()
        ),
        7 => tr!(
            speech,
            "forge-compare-cost",
            value = case.stamina_cost.to_string()
        ),
        _ if compare == Compare::Asking => speech.label("forge-compare-question"),
        _ => {
            let ratio = case.base_efficiency();
            format!(
                "{}/{} = {:.4}{}",
                ratio.damage,
                ratio.stamina,
                f64::from(ratio.damage) / f64::from(ratio.stamina),
                if pair.more_efficient() == column {
                    format!("  {}", speech.label("forge-compare-best"))
                } else {
                    String::new()
                }
            )
        }
    }
}

fn refresh(
    panel: Res<ForgePanel>,
    (journal, online): (Option<Res<RegionJournal>>, Option<Res<Snapshot>>),
    speech: Res<Speech>,
    mut cache: Local<RefreshCache>,
    mut plate: Single<&mut Visibility, With<Plate>>,
    added: Query<(), Added<Line>>,
    mut lines: Query<(&Line, &mut Text, &mut TextColor)>,
) {
    plate.set_if_neq(if panel.open {
        Visibility::Inherited
    } else {
        Visibility::Hidden
    });
    if !panel.open {
        cache.last_open = false;
        return;
    }

    let speech_tick = Some(speech.last_changed());
    let snapshot = read_snapshot(&panel, journal.as_deref(), online.as_deref());
    if cache.last_open
        && cache.speech_tick == speech_tick
        && cache.last_state == Some(snapshot)
        && added.is_empty()
    {
        return;
    }

    let skill = preview(slots(snapshot.picks));
    let comparing = snapshot.compare != Compare::Off;
    let pair = comparing.then(|| cases(slots(snapshot.picks))).flatten();
    for (line, mut text, mut color) in &mut lines {
        let next = match *line {
            Line::Row(_) | Line::Timing | Line::Impact | Line::Needs | Line::Belt(_)
                if comparing =>
            {
                String::new()
            }
            Line::Case(column, row) if comparing => {
                let wins = matches!(snapshot.compare, Compare::Revealed(_))
                    && pair.is_some_and(|pair| pair.more_efficient() == column);
                color.set_if_neq(TextColor(if wins { hud::LIME } else { Color::WHITE }));
                case_text(&speech, pair.as_ref(), snapshot.compare, column, row)
            }
            Line::Case(..) => String::new(),
            Line::Compare => match snapshot.compare {
                Compare::Off => speech.label("forge-compare-open"),
                Compare::Asking => speech.label("forge-compare-ask"),
                Compare::Revealed(_) => speech.label("forge-compare-close"),
            },
            Line::Title => speech.label("forge-panel-title"),
            Line::Close => speech.label("forge-panel-close"),
            Line::Hint => speech.label("forge-keys-hint"),
            Line::Header => speech.label("forge-panel-header"),
            Line::Row(row) => {
                color.set_if_neq(TextColor(if row == snapshot.row {
                    hud::LIME
                } else {
                    Color::WHITE
                }));
                row_text(&speech, &snapshot, row)
            }
            Line::Timing => {
                color.set_if_neq(TextColor(if skill.is_ok() { Color::WHITE } else { WARN }));
                match &skill {
                    Ok(skill) => tr!(
                        speech,
                        "forge-preview-timing",
                        startup = skill.startup_ticks,
                        active = skill.active_ticks,
                        recovery = skill.recovery_ticks,
                        cooldown = skill.cooldown_ticks
                    ),
                    Err(_) => speech.label("forge-preview-invalid"),
                }
            }
            Line::Impact => match &skill {
                Ok(skill) => tr!(
                    speech,
                    "forge-preview-impact",
                    damage = skill.base_damage,
                    poise = skill.poise_damage,
                    reach = skill.reach_mm / 10,
                    stamina = skill.stamina_cost
                ),
                Err(_) => String::new(),
            },
            Line::Needs => {
                color.set_if_neq(TextColor(if snapshot.qualified {
                    Color::WHITE
                } else {
                    WARN
                }));
                match slots(snapshot.picks).3.discipline_requirement() {
                    Some(need) => tr!(
                        speech,
                        "forge-needs",
                        name = speech.label(discipline_key(need.discipline)),
                        level = need.min_level
                    ),
                    None => speech.label("forge-needs-none"),
                }
            }
            Line::Belt(slot) => belt_text(&speech, &snapshot.equipped, slot),
        };
        if text.0 != next {
            text.0 = next;
        }
    }
    cache.speech_tick = speech_tick;
    cache.last_open = true;
    cache.last_state = Some(snapshot);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::live::tests::{client_in, frame, lines, network_snapshot, press, sim};
    use elnath_core::{BuildingKind, MAX_STAMINA, RegionId};
    use elnath_sim::{Atlas, MM_PER_TICK, combat::CombatActionState, fighter::TechniqueSwing};

    const TICK_MS: u64 = 17;

    fn tap(app: &mut App, key: KeyCode) {
        press(app, key);
        frame(app, TICK_MS);
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .release(key);
    }

    fn panel_visible(app: &mut App) -> bool {
        let world = app.world_mut();
        *world
            .query_filtered::<&Visibility, With<Plate>>()
            .single(world)
            .unwrap()
            != Visibility::Hidden
    }

    /// One tick of walking from the actor towards `goal`, or None once there.
    fn stride(atlas: &Atlas, goal: [i32; 2]) -> Option<RegionIntent> {
        let at = atlas.region([0, 0]).unwrap().actor(0).unwrap().0;
        let dx = i64::from(goal[0] - at[0]);
        let dz = i64::from(goal[1] - at[2]);
        let dist = (dx * dx + dz * dz).isqrt();
        let step = i64::from(MM_PER_TICK).min(dist);
        (dist > 120).then(|| {
            RegionIntent::Move([
                (dx * step / (dist + 1)) as i16,
                0,
                (dz * step / (dist + 1)) as i16,
            ])
        })
    }

    /// A lone living actor at the forge of the client's own region.
    fn forge_atlas() -> Atlas {
        let seed = crate::REGION.seed;
        let region = elnath_worldgen::generate(RegionId { seed, x: 0, z: 0 })
            .unwrap()
            .region;
        let forge = (region.settlement.buildings.iter())
            .position(|building| building.kind == BuildingKind::Forge)
            .expect("the first region has a forge");
        let mut atlas = Atlas::new(seed, 1, elnath_worldgen::generate).unwrap();
        atlas.enable_living();
        let bench = atlas.region([0, 0]).unwrap().bench(forge).unwrap();
        for _ in 0..1_200 {
            let Some(intent) = stride(&atlas, bench) else {
                break;
            };
            atlas.step(&[intent]).unwrap();
        }
        let ready = inscribe(0, slots([0; BELT_ROW]));
        assert_eq!(atlas.check(0, ready), Ok(()), "reached the forge");
        atlas
    }

    /// Walk out of the sanctuary by the first straight way that leaves it.
    fn leave_sanctuary(mut atlas: Atlas) -> Atlas {
        let saved = atlas.save().unwrap();
        let speed = MM_PER_TICK as i16;
        for heading in [[speed, 0], [0, speed], [-speed, 0], [0, -speed]] {
            for _ in 0..1_500 {
                let sim = atlas.region([0, 0]);
                let Some(at) = sim.and_then(|sim| sim.actor(0)) else {
                    break;
                };
                if !sim.unwrap().in_sanctuary([at.0[0], at.0[2]]) {
                    return atlas;
                }
                if atlas
                    .step(&[RegionIntent::Move([heading[0], 0, heading[1]])])
                    .is_err()
                {
                    break;
                }
            }
            atlas = Atlas::restore(elnath_worldgen::generate, &saved).unwrap();
        }
        panic!("no straight way out of the sanctuary");
    }

    fn client_with(locale: &str, atlas: Atlas) -> App {
        let mut app = client_in(locale);
        app.insert_resource(RegionJournal::new(atlas));
        frame(&mut app, 0);
        app
    }

    #[test]
    fn japanese_forge_compare_localizes_each_state() {
        let mut app = client_with("ja-JP", forge_atlas());
        tap(&mut app, KeyCode::KeyX);
        assert!(lines(&mut app).contains("Enter: Hikaku"));
        tap(&mut app, KeyCode::Enter);
        let ask = lines(&mut app);
        for label in [
            "Iryoku ",
            "Tairyoku ",
            "Iryoku/Tairyoku = ?",
            "Enter: Modoru",
        ] {
            assert!(ask.contains(label), "{ask}");
        }
        tap(&mut app, KeyCode::Digit1);
        let reveal = lines(&mut app);
        assert!(
            reveal.contains("[Saikou]") && reveal.contains("Enter: Tojiru"),
            "{reveal}"
        );
        for label in ["DMG", "STA ", "[MAX]", "forge-compare-"] {
            assert!(!ask.contains(label) && !reveal.contains(label));
        }
    }

    #[test]
    fn contrasting_case_comparison_reveals_ratios_and_writes_nothing() {
        let mut app = client_with("en-US", forge_atlas());
        tap(&mut app, KeyCode::KeyX);
        let text = lines(&mut app);
        assert!(text.contains("Enter: DMG/STA 1|2"), "{text}");
        assert!(!text.contains("DMG/STA = ?"), "{text}");

        // Everything a write would touch: the belt, stamina and journal saves.
        let written = |app: &App| {
            let sim = sim(app);
            (
                sim.owner_mastery(0),
                sim.disciplines(0).cloned(),
                sim.stamina(0).unwrap().current(),
                sim.fighter(0).unwrap().technique,
            )
        };
        let digest = |app: &App| {
            let journal = app.world().resource::<RegionJournal>();
            journal.sim().digest().unwrap()
        };
        let before = written(&app);
        // A twin client that never compares must reach the same state.
        let mut twin = client_with("en-US", forge_atlas());
        tap(&mut twin, KeyCode::KeyX);
        let twin_tap = |twin: &mut App| frame(twin, TICK_MS);

        let pair = cases(slots([0; BELT_ROW])).expect("the default recipe has a contrast");
        let ratios = pair.cases.map(|case| {
            format!(
                "{}/{} = {:.4}",
                case.base_damage,
                case.stamina_cost,
                f64::from(case.base_damage) / f64::from(case.stamina_cost)
            )
        });
        let ask = |app: &mut App, twin: &mut App| {
            tap(app, KeyCode::Enter);
            twin_tap(twin);
            let text = lines(app);
            assert_eq!(text.matches("DMG/STA = ?").count(), 2, "{text}");
            assert!(ratios.iter().all(|r| !text.contains(r.as_str())), "{text}");
            assert!(!text.contains("> Delivery"), "{text}");
        };

        // Skip before answering.
        ask(&mut app, &mut twin);
        tap(&mut app, KeyCode::Enter);
        twin_tap(&mut twin);
        assert!(lines(&mut app).contains("> Delivery: Thrust"));

        // Answer either way, then close.
        for (key, column) in [(KeyCode::Digit1, 0), (KeyCode::Digit2, 1)] {
            ask(&mut app, &mut twin);
            tap(&mut app, key);
            twin_tap(&mut twin);
            assert_eq!(
                app.world().resource::<ForgePanel>().compare,
                Compare::Revealed(column)
            );
            let text = lines(&mut app);
            assert!(ratios.iter().all(|r| text.contains(r.as_str())), "{text}");
            assert!(text.contains(&format!("> [{}] <", column + 1)), "{text}");
            let best = format!("{}  [MAX]", ratios[pair.more_efficient()]);
            assert!(text.contains(&best), "{text}");
            tap(&mut app, KeyCode::Enter);
            twin_tap(&mut twin);
            assert!(!lines(&mut app).contains("DMG "));
        }

        assert!(app.world().resource::<QueuedIntent>().0.is_none());
        assert_eq!(written(&app), before);
        assert_eq!(digest(&app), digest(&twin));

        // Changing a slot or closing the panel drops the comparison, and
        // forging still works from inside it.
        ask(&mut app, &mut twin);
        tap(&mut app, KeyCode::Quote);
        assert!(lines(&mut app).contains("> Delivery: Cleave"));
        tap(&mut app, KeyCode::Enter);
        tap(&mut app, KeyCode::Escape);
        tap(&mut app, KeyCode::KeyX);
        assert_eq!(app.world().resource::<ForgePanel>().compare, Compare::Off);
        tap(&mut app, KeyCode::Enter);
        tap(&mut app, KeyCode::Slash);
        let belt = sim(&app).owner_mastery(0).unwrap().belt;
        assert_eq!(belt.slots[0].unwrap().delivery, Delivery::WideCleave);
    }

    #[test]
    fn forge_preview_equals_authority_result() {
        let atlas = forge_atlas();
        let mut legal = 0;
        for d in 0..Delivery::ALL.len() {
            for f in 0..Footwork::ALL.len() {
                for t in 0..Trigger::ALL.len() {
                    for c in 0..Catalyst::ALL.len() {
                        for u in 0..FollowUp::ALL.len() {
                            let picked = slots([d, f, t, c, u]);
                            let refused = atlas.check(0, inscribe(0, picked))
                                == Err("Those technique parts cannot be combined");
                            assert_eq!(preview(picked).is_err(), refused, "{picked:?}");
                            legal += usize::from(!refused);
                        }
                    }
                }
            }
        }
        assert_eq!(legal, 10_152);

        // Four techniques, inscribed and then thrown, one of each kind of blow.
        let picks = [
            [0, 0, 0, 0, 0],
            [2, 0, 1, 0, 0],
            [3, 1, 0, 0, 2],
            [4, 2, 0, 0, 0],
        ];
        let mut atlas = atlas;
        for (belt, &pick) in picks.iter().enumerate() {
            atlas.step(&[inscribe(belt, slots(pick))]).unwrap();
        }
        let outside = leave_sanctuary(atlas).save().unwrap();
        let stamina = |atlas: &Atlas| (atlas.region([0, 0]).unwrap().stamina(0).unwrap()).current();
        for (belt, &pick) in picks.iter().enumerate() {
            let throw = RegionIntent::UseTechnique {
                belt: belt as u8,
                target: None,
                aim: [1_000, 0],
            };
            // Each throw starts rested, before any spirit wakes and fights back.
            let mut atlas = Atlas::restore(elnath_worldgen::generate, &outside).unwrap();
            assert_eq!(stamina(&atlas), MAX_STAMINA);
            let shown = preview(slots(pick)).unwrap();
            atlas.step(&[throw]).unwrap();
            let fighter = *atlas.region([0, 0]).unwrap().fighter(0).unwrap();
            assert_eq!(fighter.action, CombatActionState::Startup);
            assert_eq!(
                fighter.technique,
                Some(TechniqueSwing::from_compiled(&shown)),
                "{pick:?}"
            );
            assert_eq!(
                stamina(&atlas),
                MAX_STAMINA - shown.stamina_cost,
                "{pick:?}"
            );
            assert_eq!(fighter.cooldown_ticks, shown.cooldown_ticks - 1);
        }
    }

    #[test]
    fn forge_panel_submits_through_the_journal() {
        let mut app = client_with("en-US", forge_atlas());
        assert!(!panel_visible(&mut app));
        tap(&mut app, KeyCode::KeyX);
        assert!(panel_visible(&mut app));
        let text = lines(&mut app);
        for line in [
            "SKILL FORGE",
            "> Delivery: Thrust",
            "Footwork: Planted",
            "No discipline needed",
            "[4] ---",
        ] {
            assert!(text.contains(line), "{line}: {text}");
        }

        // Delivery wraps backwards; a guard pulse cannot answer its own parry.
        tap(&mut app, KeyCode::Semicolon);
        tap(&mut app, KeyCode::Semicolon);
        assert!(lines(&mut app).contains("> Delivery: Pulse"));
        tap(&mut app, KeyCode::KeyZ);
        tap(&mut app, KeyCode::KeyZ);
        for _ in 0..3 {
            tap(&mut app, KeyCode::Quote);
        }
        let text = lines(&mut app);
        assert!(text.contains("> Trigger: Parry"), "{text}");
        assert!(text.contains("These parts cannot be combined"), "{text}");
        tap(&mut app, KeyCode::Slash);
        let belt = |app: &App| sim(app).owner_mastery(0).unwrap().belt;
        assert_eq!(belt(&app), TechniqueBeltView::default());
        assert!(lines(&mut app).contains("Those technique parts cannot be combined"));

        // A catalyst above the player's level says what it needs, and is refused.
        for _ in 0..3 {
            tap(&mut app, KeyCode::Semicolon);
        }
        tap(&mut app, KeyCode::KeyZ);
        tap(&mut app, KeyCode::Quote);
        tap(&mut app, KeyCode::Quote);
        let text = lines(&mut app);
        assert!(text.contains("> Catalyst: Heavy Edge"), "{text}");
        assert!(text.contains("Needs Smithing Lv 2"), "{text}");
        tap(&mut app, KeyCode::Slash);
        assert_eq!(belt(&app), TechniqueBeltView::default());

        // Without it the technique goes into the chosen belt slot.
        tap(&mut app, KeyCode::Semicolon);
        tap(&mut app, KeyCode::Semicolon);
        tap(&mut app, KeyCode::KeyZ);
        tap(&mut app, KeyCode::KeyZ);
        tap(&mut app, KeyCode::Quote);
        assert!(lines(&mut app).contains("> Belt slot: 2"));
        tap(&mut app, KeyCode::Slash);
        assert!(app.world().resource::<QueuedIntent>().0.is_none());
        let held = belt(&app).slots;
        assert_eq!(held[1].unwrap().delivery, Delivery::GuardPulse);
        assert!([0, 2, 3].iter().all(|&slot| held[slot].is_none()));
        let text = lines(&mut app);
        assert!(
            text.contains("[2] Pulse / Planted / Instant / None / None"),
            "{text}"
        );

        // The authority refuses the throw inside the sanctuary.
        tap(&mut app, KeyCode::Backslash);
        assert!(sim(&app).fighter(0).unwrap().technique.is_none());
        tap(&mut app, KeyCode::Escape);
        assert!(!panel_visible(&mut app));
        tap(&mut app, KeyCode::KeyX);
        tap(&mut app, KeyCode::KeyK);
        assert!(!panel_visible(&mut app));
    }

    #[test]
    fn online_forge_shows_owner_belt_and_discipline_changes() {
        let mut atlas = forge_atlas();
        atlas.step(&[inscribe(1, slots([0; BELT_ROW]))]).unwrap();
        let mut snapshot = network_snapshot();
        snapshot.owner.mastery = atlas.region([0, 0]).unwrap().owner_mastery(0).unwrap();
        let mut app = App::new();
        app.insert_resource(snapshot)
            .insert_resource(Speech::new("en-US"))
            .insert_resource(ForgePanel {
                open: true,
                picks: [0, 0, 0, 2, 0], // Heavy Edge
                ..default()
            })
            .add_systems(Startup, spawn)
            .add_systems(Update, refresh);
        let requirement_color = |app: &mut App| {
            let world = app.world_mut();
            world
                .query::<(&Line, &TextColor)>()
                .iter(world)
                .find_map(|(line, color)| matches!(line, Line::Needs).then_some(color.0))
                .unwrap()
        };
        app.update();
        let text = lines(&mut app);
        assert!(text.contains("[1] ---"), "{text}");
        assert!(
            text.contains("[2] Thrust / Planted / Instant / None / None"),
            "{text}"
        );
        assert!(text.contains("Needs Smithing Lv 2"), "{text}");
        assert_eq!(requirement_color(&mut app), WARN);

        app.world_mut()
            .resource_mut::<Snapshot>()
            .owner
            .disciplines
            .practise(DISCIPLINE_SMITHING, 5, RulesRegistry::builtin())
            .unwrap();
        app.update();
        assert_eq!(requirement_color(&mut app), Color::WHITE);
    }

    #[test]
    fn a_technique_is_thrown_with_the_panel_closed() {
        let mut atlas = forge_atlas();
        atlas.step(&[inscribe(0, slots([0; BELT_ROW]))]).unwrap();
        let mut app = client_with("en-US", leave_sanctuary(atlas));
        tap(&mut app, KeyCode::Backslash);
        assert!(!panel_visible(&mut app));
        assert_eq!(
            sim(&app).fighter(0).unwrap().technique,
            Some(TechniqueSwing::from_compiled(
                &preview(slots([0; BELT_ROW])).unwrap()
            ))
        );
    }

    #[test]
    fn a_thrown_technique_moves_the_players_arm() {
        let mut atlas = forge_atlas();
        atlas.step(&[inscribe(0, slots([0; BELT_ROW]))]).unwrap();
        let atlas = leave_sanctuary(atlas);
        // The same body with and without the throw, through the whole pose
        // pipeline.
        let dressed = |atlas: Atlas| {
            let mut app = client_with("en-US", atlas);
            crate::secondary::register(&mut app);
            let world = app.world_mut();
            let player = world
                .query_filtered::<Entity, With<Player>>()
                .single(world)
                .unwrap();
            let [rig, _, arm, _] = crate::locomotion::test_rig(world, player);
            (app, rig, arm)
        };
        let saved = atlas.save().unwrap();
        let (mut idle, _, idle_arm) =
            dressed(Atlas::restore(elnath_worldgen::generate, &saved).unwrap());
        let (mut app, rig, arm) = dressed(atlas);
        let weight = |app: &App| {
            (app.world().get::<crate::secondary::Response>(rig).unwrap())
                .gait
                .combat_weight()
        };
        // How far the throw turns the arm away from the idle body's.
        let turned = |app: &App, idle: &App| {
            let arm = app.world().get::<Transform>(arm).unwrap().rotation;
            let rest = idle.world().get::<Transform>(idle_arm).unwrap().rotation;
            arm.angle_between(rest)
        };
        tap(&mut app, KeyCode::KeyX);
        tap(&mut idle, KeyCode::KeyX);
        assert_eq!(weight(&app), 0.);
        assert!(turned(&app, &idle) < 1e-3);
        // The panel can stay up, and the throw still reaches the body.
        tap(&mut app, KeyCode::Backslash);
        frame(&mut idle, TICK_MS);
        assert_eq!(
            sim(&app).fighter(0).unwrap().action,
            CombatActionState::Startup
        );
        let mut peak = weight(&app);
        let mut swing = turned(&app, &idle);
        for _ in 0..12 {
            frame(&mut app, TICK_MS);
            frame(&mut idle, TICK_MS);
            peak = peak.max(weight(&app));
            swing = swing.max(turned(&app, &idle));
        }
        assert!(peak > 0.9, "{peak}");
        assert!(swing > 0.5, "{swing} rad");
        for _ in 0..120 {
            frame(&mut app, TICK_MS);
            frame(&mut idle, TICK_MS);
        }
        assert!(sim(&app).fighter(0).unwrap().technique.is_none());
        assert!(weight(&app) < 0.01);
        let left = turned(&app, &idle);
        assert!(left < 0.01, "{left} rad");
    }

    #[test]
    fn forge_panel_renders_ja_jp_and_skips_staged_qa() {
        let mut atlas = Atlas::new(crate::REGION.seed, 1, elnath_worldgen::generate).unwrap();
        atlas.enable_living();
        let mut app = client_with("ja-JP", atlas);
        tap(&mut app, KeyCode::KeyX);
        let text = lines(&mut app);
        assert!(text.contains("WAZA NO KAJIBA"), "{text}");
        assert!(!text.contains("forge-"), "{text}");

        let mut qa = App::new();
        qa.insert_resource(crate::qa::Suite::new("traveler.vrm".into()));
        register(&mut qa);
        qa.update();
        let mut plates = qa.world_mut().query::<&Plate>();
        assert_eq!(plates.iter(qa.world()).count(), 0);
    }

    #[test]
    fn every_forge_name_is_translated() {
        for locale in ["en-US", "ja-JP"] {
            let speech = Speech::new(locale);
            let keys = (Delivery::ALL.map(delivery_key).into_iter())
                .chain(Footwork::ALL.map(footwork_key))
                .chain(Trigger::ALL.map(trigger_key))
                .chain(Catalyst::ALL.map(catalyst_key))
                .chain(FollowUp::ALL.map(follow_key))
                .chain(
                    (Catalyst::ALL.iter())
                        .filter_map(|catalyst| catalyst.discipline_requirement())
                        .map(|need| discipline_key(need.discipline)),
                );
            for key in keys {
                let name = speech.label(key);
                assert!(!name.is_empty() && name != key, "{locale} {key}");
            }
        }
    }

    #[test]
    fn steady_state_forge_refresh_allocates_zero_heap() {
        #[derive(Resource, Default)]
        struct Meter {
            before: u64,
            allocs: u64,
        }
        fn meter_start(mut meter: ResMut<Meter>) {
            meter.before = crate::heap::count();
        }
        fn meter_stop(mut meter: ResMut<Meter>) {
            meter.allocs += crate::heap::count() - meter.before;
        }

        let mut atlas = Atlas::new(crate::REGION.seed, 1, elnath_worldgen::generate).unwrap();
        atlas.enable_living();
        let mut world = World::new();
        world.insert_resource(RegionJournal::new(atlas));
        world.insert_resource(Speech::new("en-US"));
        world.insert_resource(ForgePanel {
            open: true,
            // Heavy Edge, so the discipline lookup is measured too.
            picks: [0, 0, 0, 2, 0],
            ..default()
        });
        world.insert_resource(Meter::default());
        let mut startup = Schedule::default();
        startup.add_systems(spawn);
        startup.run(&mut world);
        let mut update = Schedule::default();
        update.set_executor(bevy::ecs::schedule::SingleThreadedExecutor::new());
        update.add_systems((meter_start, refresh, meter_stop).chain());
        update.run(&mut world);
        update.run(&mut world);
        assert!(
            world.resource::<Meter>().allocs > 0,
            "the first draw writes"
        );

        world.resource_mut::<Meter>().allocs = 0;
        for _ in 0..60 {
            update.run(&mut world);
        }
        assert_eq!(world.resource::<Meter>().allocs, 0);
    }
}
