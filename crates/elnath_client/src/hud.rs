use super::{Player, REGION, Resident};
use bevy::prelude::*;
use elnath_core::{Background, Memory, Motivation};

#[derive(Component)]
pub enum Field {
    Position,
    Name,
    Story,
}

const GOLD: Color = Color::srgb(1., 0.82, 0.46);
const MINT: Color = Color::srgb(0.59, 0.96, 0.89);

fn panel(left: Val, right: Val, top: Val, bottom: Val) -> impl Bundle {
    (
        Node {
            position_type: PositionType::Absolute,
            left,
            right,
            top,
            bottom,
            padding: UiRect::axes(px(15), px(10)),
            flex_direction: FlexDirection::Column,
            row_gap: px(3),
            width: px(if bottom == Val::Auto && right == Val::Auto {
                262
            } else {
                330
            }),
            border: UiRect::all(px(1)),
            border_radius: BorderRadius::all(px(9)),
            ..default()
        },
        BorderColor::all(Color::srgba(1., 0.85, 0.56, 0.65)),
        BackgroundColor(Color::srgba(0.038, 0.105, 0.205, 0.76)),
    )
}

fn line(text: impl Into<String>, size: f32, color: Color) -> impl Bundle {
    (
        Text::new(text),
        TextFont {
            font_size: FontSize::Px(size),
            ..default()
        },
        TextColor(color),
    )
}

pub fn spawn(mut commands: Commands) {
    let seed = format!(
        "Seed {}    /    Region  {} , {}",
        REGION.seed, REGION.x, REGION.z
    );
    commands
        .spawn(panel(px(24), Val::Auto, px(24), Val::Auto))
        .with_children(|p| {
            p.spawn(line("E L N A T H", 20., GOLD));
            p.spawn(line(seed, 13., Color::WHITE));
            p.spawn((line("", 13., MINT), Field::Position));
        });
    commands
        .spawn(panel(Val::Auto, px(24), px(24), Val::Auto))
        .with_children(|p| {
            p.spawn(line("N E A R B Y", 13., MINT));
            p.spawn((line("", 15., GOLD), Field::Name));
            p.spawn((
                line("", 13., Color::WHITE),
                Field::Story,
                Node {
                    width: percent(100),
                    flex_shrink: 0.,
                    ..default()
                },
            ));
        });
    commands
        .spawn(panel(px(24), Val::Auto, Val::Auto, px(24)))
        .with_children(|p| {
            p.spawn(line(
                "WASD Walk   Q/E Orbit   Up/Down Zoom",
                13.,
                Color::WHITE,
            ));
        });
}

pub fn refresh(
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
            (Field::Position, _) => format!("X {:.1}    Y {:.1}    Z {:.1} m", pos.x, pos.y, pos.z),
            (Field::Name, Some((name, npc, distance))) => {
                let job = match npc.background {
                    Background::HillFarmer => "Farmer",
                    Background::TravellingSmith => "Smith",
                    Background::RiverPotter => "Potter",
                };
                format!("{name}  /  {job}  /  {distance:.1} m")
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
                format!(
                    "{:?}  /  {:?}\n{goal}\n{}\n{memory}",
                    npc.personality, npc.secondary_trait, npc.daily_drive
                )
            }
            (Field::Name, None) => "No one in reach".into(),
            (Field::Story, None) => "Walk within 8 m of a resident".into(),
        };
        if text.0 != value {
            text.0 = value;
        }
    }
}
