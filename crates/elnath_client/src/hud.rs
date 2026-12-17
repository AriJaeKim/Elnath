use super::{Player, REGION, Resident};
use bevy::prelude::*;
use elnath_core::{Background, Memory, Motivation};

#[derive(Component)]
pub enum Field {
    Position,
    Clock,
    Profile,
    Name,
    Story,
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
            p.spawn((line("", 15., Color::WHITE, 68, 9), Field::Clock));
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
            p.spawn((line("", 18., LIME, 19, 35), Field::Name));
            p.spawn((line("", 14., AQUA, 19, 76), Field::Profile));
            p.spawn((line("", 14., Color::WHITE, 19, 100), Field::Story));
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
            for (key, action, x, label) in [
                ("WASD", "WALK", 39, 99),
                ("Q/E", "ORBIT", 172, 221),
                ("UP/DOWN", "ZOOM", 310, 393),
            ] {
                p.spawn(line(key, 15., INK, x, 13));
                p.spawn(line(action, 15., Color::WHITE, label, 13));
            }
        });
}

// Read the same pure world clock as the simulation. The region preview
// starts at midday and has no journal, so elapsed time is display-only.
fn clock_label(elapsed: std::time::Duration) -> String {
    use elnath_sim::{DAY_SECONDS, WorldClock};
    let seconds = DAY_SECONDS / 2 + elapsed.as_secs();
    let clock = WorldClock::at(
        REGION.seed,
        seconds * u64::from(elnath_core::TICKS_PER_SECOND),
    );
    let minutes = u64::from(clock.second_of_day) * 1440 / DAY_SECONDS;
    format!(
        "{:02}:{:02} / {:?}",
        minutes / 60,
        minutes % 60,
        clock.weather
    )
}

pub fn refresh(
    time: Res<Time>,
    player: Single<&Transform, With<Player>>,
    residents: Query<(&Name, &Resident, &Transform)>,
    mut fields: Query<(&Field, &mut Text)>,
) {
    let pos = player.translation;
    let nearest = residents
        .iter()
        .map(|(name, resident, t)| (name, &resident.npc, t.translation.distance(pos)))
        .min_by(|a, b| a.2.total_cmp(&b.2))
        .filter(|v| v.2 <= 8.);
    for (field, mut text) in &mut fields {
        let value = match (field, nearest) {
            (Field::Clock, _) => clock_label(time.elapsed()),
            (Field::Profile, Some((_, npc, _))) => {
                format!("{:?}  /  {:?}", npc.personality, npc.secondary_trait)
            }
            (Field::Profile, None) => String::new(),
            (Field::Position, _) => format!("X {:.1}  Y {:.1}  Z {:.1} m", pos.x, pos.y, pos.z),
            (Field::Name, Some((name, npc, distance))) => {
                let job = match npc.background {
                    Background::HillFarmer => "Farmer",
                    Background::TravellingSmith => "Smith",
                    Background::RiverPotter => "Potter",
                };
                format!("{name} / {job} / {distance:.1}m")
            }
            (Field::Story, Some((_, npc, _))) => {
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
    use std::time::Duration;

    #[test]
    fn clock_uses_region_weather_and_wraps_at_midnight() {
        let midnight = elnath_sim::DAY_SECONDS / 2;
        let tick = elnath_sim::DAY_SECONDS * u64::from(elnath_core::TICKS_PER_SECOND);
        let weather = elnath_sim::WorldClock::at(REGION.seed, tick).weather;
        assert_eq!(
            clock_label(Duration::from_secs(midnight)),
            format!("00:00 / {weather:?}")
        );
    }
}
