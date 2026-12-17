use super::{
    REGION, RegionJournal,
    live::{REACH_SQ_MM, interaction},
};
use bevy::prelude::*;
use elnath_core::{Background, Memory, Motivation};
use elnath_sim::{DAY_SECONDS, RegionIntent, WorldClock};

#[derive(Component)]
pub enum Field {
    Position,
    Clock,
    Profile,
    Name,
    Story,
    Bond,
    Prompt,
}

const LIME: Color = Color::srgb_u8(215, 255, 57);
const AQUA: Color = Color::srgb_u8(97, 246, 222);
const INK: Color = Color::srgb_u8(16, 18, 31);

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

pub fn spawn(mut commands: Commands, mut images: ResMut<Assets<Image>>) {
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

pub fn refresh(journal: Res<RegionJournal>, mut fields: Query<(&Field, &mut Text)>) {
    let pos = Vec3::from_array(journal.sim.actor(0).unwrap().metres());
    let nearest = journal.nearest();
    for (field, mut text) in &mut fields {
        let value = match (field, nearest) {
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
                    "Bond  Greetings {} / Favours {}",
                    bond.greetings, bond.favours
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
