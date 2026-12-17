use super::{
    REGION, RegionJournal, Valley,
    live::{REACH_SQ_MM, interaction, newest_craft, workshop},
};
use bevy::prelude::*;
use elnath_core::{
    Background, INVENTORY_SLOTS, Item, ItemKind, Memory, Motivation, Skill, TICKS_PER_SECOND,
};
use elnath_sim::{DAY_SECONDS, RegionIntent, Task, WorldClock};

#[derive(Resource, Default)]
pub struct Feedback {
    message: String,
    until_tick: u64,
}

impl Feedback {
    pub fn show(&mut self, tick: u64, message: impl Into<String>) {
        self.message = message.into();
        self.until_tick = tick + 3 * u64::from(TICKS_PER_SECOND);
    }

    pub fn product(&mut self, tick: u64, item: &Item) {
        let message = match item.provenance {
            None => format!("Gathered   +1 {:?}", item.kind),
            Some(stamp) => format!(
                "Crafted {:?} Q{} / Maker #{} Lv{} / Tick {}",
                item.kind, stamp.quality, stamp.maker_id, stamp.skill_level, stamp.tick_crafted
            ),
        };
        self.show(tick, message);
    }
}

#[derive(Component)]
pub enum Field {
    Position,
    Clock,
    Profile,
    Name,
    Story,
    Bond,
    Prompt,
    Pack,
    Materials,
    Product(ItemKind),
    Level(Skill),
    Gather,
    Craft,
    Gift,
    Toast,
}

const LIME: Color = Color::srgb_u8(215, 255, 57);
const AQUA: Color = Color::srgb_u8(97, 246, 222);
const INK: Color = Color::srgb_u8(16, 18, 31);
// Mirrors the workshop reach for prompts only. Simulation::step validates C.
const STATION_HINT_MM: i64 = 1_500;

fn plate(
    images: &mut Assets<Image>,
    png: &[u8],
    left: Val,
    right: Val,
    top: Val,
    bottom: Val,
) -> impl Bundle {
    let image = Image::from_dynamic(image::load_from_memory(png).unwrap(), true, default());
    (
        Node {
            position_type: PositionType::Absolute,
            left,
            right,
            top,
            bottom,
            width: px(image.width()),
            height: px(image.height()),
            ..default()
        },
        ImageNode::new(images.add(image)),
    )
}

fn line(text: impl Into<String>, size: f32, color: Color, x: i32, y: i32) -> impl Bundle {
    (
        Node {
            position_type: PositionType::Absolute,
            left: px(x),
            top: px(y),
            right: px(12),
            ..default()
        },
        Text::new(text),
        TextFont::from_font_size(size),
        TextColor(color),
    )
}

fn panel(
    width: i32,
    height: i32,
    bottom: i32,
    right: Val,
    left: Val,
    accent: Color,
) -> impl Bundle {
    (
        Node {
            position_type: PositionType::Absolute,
            width: px(width),
            height: px(height),
            right,
            left,
            bottom: px(bottom),
            border: UiRect::left(px(5)),
            border_radius: BorderRadius::new(px(0), px(14), px(0), px(0)),
            ..default()
        },
        BackgroundColor(INK),
        BorderColor::all(accent),
    )
}

pub fn spawn(mut commands: Commands, mut images: ResMut<Assets<Image>>) {
    commands
        .spawn(panel(308, 161, 20, px(22), Val::Auto, LIME))
        .with_children(|p| {
            p.spawn((line("", 16., LIME, 13, 8), Field::Pack));
            p.spawn((line("", 15., Color::WHITE, 13, 32), Field::Materials));
            for (kind, x) in [(ItemKind::Pot, 13), (ItemKind::Blade, 151)] {
                p.spawn((line("", 14., AQUA, x, 55), Field::Product(kind)));
            }
            p.spawn(line("SKILLS   //   LEVEL", 14., LIME, 13, 84));
            for (skill, x, y) in [
                (Skill::Foraging, 13, 108),
                (Skill::Smithing, 151, 108),
                (Skill::Pottery, 13, 130),
                (Skill::Athletics, 151, 130),
            ] {
                p.spawn((line("", 15., Color::WHITE, x, y), Field::Level(skill)));
            }
        });
    commands
        .spawn(panel(342, 81, 99, Val::Auto, px(32), AQUA))
        .with_children(|p| {
            for (key, field, y) in [
                ("F", Field::Gather, 8),
                ("C", Field::Craft, 31),
                ("G", Field::Gift, 54),
            ] {
                p.spawn(line(key, 15., LIME, 10, y));
                p.spawn((line("", 14., Color::WHITE, 32, y), field));
            }
        });
    commands.spawn((
        Node {
            position_type: PositionType::Absolute,
            left: px(494),
            bottom: px(24),
            max_width: px(442),
            padding: UiRect::axes(px(14), px(9)),
            ..default()
        },
        BackgroundColor(LIME),
        TextColor(INK),
        TextFont::from_font_size(15.),
        Text::default(),
        Field::Toast,
    ));
    let region = format!(
        "REGION  {} , {}    SEED {}",
        REGION.x, REGION.z, REGION.seed
    );
    commands
        .spawn(plate(
            &mut images,
            include_bytes!("../../../assets/textures/region.png"),
            px(22),
            Val::Auto,
            px(20),
            Val::Auto,
        ))
        .with_children(|p| {
            p.spawn(line(region, 14., AQUA, 18, 55));
            p.spawn((line("", 12., Color::WHITE, 18, 78), Field::Position));
        });
    commands
        .spawn(plate(
            &mut images,
            include_bytes!("../../../assets/textures/clock.png"),
            px(22),
            Val::Auto,
            px(135),
            Val::Auto,
        ))
        .with_children(|p| {
            p.spawn((line("", 12., Color::WHITE, 63, 11), Field::Clock));
        });
    commands
        .spawn(plate(
            &mut images,
            include_bytes!("../../../assets/textures/resident.png"),
            Val::Auto,
            px(22),
            px(20),
            Val::Auto,
        ))
        .with_children(|p| {
            p.spawn(line("NEARBY", 17., INK, 52, 5));
            p.spawn((line("", 14., LIME, 217, 12), Field::Prompt));
            p.spawn((line("", 18., LIME, 19, 35), Field::Name));
            p.spawn((line("", 14., AQUA, 19, 74), Field::Profile));
            p.spawn((line("", 13., LIME, 19, 94), Field::Bond));
            p.spawn((line("", 13., Color::WHITE, 19, 116), Field::Story));
        });
    commands
        .spawn(plate(
            &mut images,
            include_bytes!("../../../assets/textures/controls.png"),
            px(20),
            Val::Auto,
            Val::Auto,
            px(20),
        ))
        .with_children(|p| {
            p.spawn((
                Node {
                    position_type: PositionType::Absolute,
                    left: px(12),
                    top: px(-28),
                    padding: UiRect::axes(px(12), px(3)),
                    ..default()
                },
                BackgroundColor(INK),
                Text::new("SPACE  Jump     E  Greet / help"),
                TextFont::from_font_size(15.),
                TextColor(AQUA),
            ));
            for (key, action, x, label) in [
                ("WASD", "WALK", 39, 99),
                ("< >", "ORBIT", 175, 221),
                ("UP/DOWN", "ZOOM", 310, 393),
            ] {
                p.spawn(line(key, 15., INK, x, 13));
                p.spawn(line(action, 15., Color::WHITE, label, 13));
            }
        });
}

fn clock_label(clock: WorldClock) -> String {
    let minutes = u64::from(clock.second_of_day) * 1440 / DAY_SECONDS;
    format!(
        "{:02}:{:02}  {:?} / {:?}",
        minutes / 60,
        minutes % 60,
        clock.time,
        clock.weather
    )
}

pub fn refresh(
    journal: Res<RegionJournal>,
    valley: Res<Valley>,
    feedback: Res<Feedback>,
    mut fields: Query<(&Field, &mut Text, &mut Node)>,
) {
    let sim = &journal.sim;
    let player = sim.actor(0).unwrap();
    let pos = Vec3::from_array(player.metres());
    let nearest = journal.nearest();
    let pack = sim.inventory(0).unwrap();
    let items = pack.items();
    let count = |kind| items.iter().filter(|item| item.kind == kind).count();
    for (field, mut text, mut node) in &mut fields {
        let value = match (field, nearest) {
            (Field::Pack, _) => format!("PACK   {:02} / {INVENTORY_SLOTS}   ///", items.len()),
            (Field::Materials, _) => format!(
                "Reed {:02}   Clay {:02}   Ore {:02}",
                count(ItemKind::Reed),
                count(ItemKind::Clay),
                count(ItemKind::Ore)
            ),
            (Field::Product(kind), _) => {
                let latest = items
                    .iter()
                    .rev()
                    .find(|item| item.kind == *kind)
                    .and_then(|item| item.provenance);
                let quality =
                    latest.map_or_else(|| "Q--".into(), |stamp| format!("Q{}", stamp.quality));
                format!("{kind:?} {:02}  {quality}", count(*kind))
            }
            (Field::Level(skill), _) => format!(
                "{:<10} {:02}",
                format!("{skill:?}"),
                sim.skills(0).unwrap().level(*skill)
            ),
            (Field::Gather, _) => format!("Hold to gather {:?}", sim.material(player)),
            (Field::Craft, _) => match workshop(&valley, player) {
                Some((kind, distance_mm)) => {
                    let recipe = kind.recipe().unwrap();
                    let [a, b] = recipe.inputs;
                    if distance_mm <= STATION_HINT_MM {
                        format!("Hold to craft {kind:?} / {a:?} + {b:?}")
                    } else {
                        format!(
                            "Craft {kind:?} / {:?} {:.1} m",
                            recipe.station,
                            distance_mm as f32 / 1000.
                        )
                    }
                }
                None => "Find a cottage or forge".into(),
            },
            (Field::Gift, _) => match newest_craft(pack) {
                Some(slot) => format!("Gift {:?} / within 2 m", items[slot].kind),
                None => "Gift newest craft / within 2 m".into(),
            },
            (Field::Toast, _) => {
                if let Some((task, ticks)) = sim.task(0) {
                    let action = match task {
                        Task::Gather => format!("Gathering {:?}", sim.material(player)),
                        Task::Craft(kind) => format!("Crafting {kind:?}"),
                    };
                    format!(
                        "{action}   {}%",
                        100 * ticks / sim.task_ticks(0, task).unwrap()
                    )
                } else if sim.tick() < feedback.until_tick {
                    feedback.message.clone()
                } else {
                    String::new()
                }
            }
            (Field::Clock, _) => clock_label(journal.sim.clock()),
            (Field::Prompt, Some((resident, d))) if d <= REACH_SQ_MM => match interaction(resident)
            {
                RegionIntent::Greet(_) => "[E] Greet",
                _ => "[E] Help",
            }
            .into(),
            (Field::Prompt, _) => String::new(),
            (Field::Bond, Some((resident, _))) => {
                let bond = resident.routine.people.get(&0).cloned().unwrap_or_default();
                format!(
                    "Greetings {} / Favours {} / Trust {}",
                    bond.greetings, bond.favours, bond.trust
                )
            }
            (Field::Profile, Some((resident, _))) => {
                let npc = &resident.profile;
                format!(
                    "{:?}  /  {:?}  /  {:?}",
                    resident.routine.goal, npc.personality, npc.secondary_trait
                )
            }
            (Field::Profile | Field::Bond, None) => String::new(),
            (Field::Position, _) => format!("X {:.1}  Y {:.1}  Z {:.1} m", pos.x, pos.y, pos.z),
            (Field::Name, Some((resident, d))) => {
                let npc = &resident.profile;
                let distance = (d as f32).sqrt() / 1000.;
                let job = match npc.background {
                    Background::HillFarmer => "Farmer",
                    Background::TravellingSmith => "Smith",
                    Background::RiverPotter => "Potter",
                };
                format!("{} / {job} / {distance:.1}m", npc.name)
            }
            (Field::Story, Some((resident, _))) => {
                let npc = &resident.profile;
                let goal = match npc.motivation {
                    Motivation::FeedNeighbours => "Feed the neighbours",
                    Motivation::TeachAnApprentice => "Teach an apprentice",
                    Motivation::RestoreCrossing => "Restore the crossing",
                    Motivation::KeepCrossingSafe => "Keep the crossing safe",
                };
                let memory = match npc.memories.last() {
                    Some(Memory::Settled(lot)) => format!("Settled on lot {}", lot.slot + 1),
                    Some(Memory::WitnessedDelivery(receipt)) => {
                        format!("Saw a delivery at tick {}", receipt.tick)
                    }
                    None => "No memories yet".into(),
                };
                format!("{goal}\n{}\n{memory}", npc.daily_drive)
            }
            (Field::Name, None) => "No one in reach".into(),
            (Field::Story, None) => "Walk within 8 m of a resident".into(),
        };
        if matches!(field, Field::Toast) {
            let display = if value.is_empty() {
                Display::None
            } else {
                Display::Flex
            };
            if node.display != display {
                node.display = display;
            }
        }
        if text.0 != value {
            text.0 = value;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_uses_region_weather_and_wraps_at_midnight() {
        let clock = WorldClock::at_second(REGION.seed, DAY_SECONDS);
        assert_eq!(
            clock_label(clock),
            format!("00:00  Dawn / {:?}", clock.weather)
        );
    }
}
