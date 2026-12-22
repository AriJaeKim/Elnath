use super::{
    RegionJournal, Valley,
    live::{Controls, REACH_SQ_MM, interaction, newest_craft, newest_dose, workshop},
};
#[cfg(test)]
use crate::REGION;
use bevy::prelude::*;
use elnath_core::{
    Background, INVENTORY_SLOTS, Item, ItemKind, Maker, Memory, Motivation, Skill, TICKS_PER_SECOND,
};
use elnath_sim::{DAY_SECONDS, Event, LocalEvent, RegionIntent, Routine, Task, WorldClock};

fn maker_label(maker: Maker) -> String {
    match maker {
        Maker::Actor(slot) => format!("#{slot}"),
        Maker::Resident(_) => maker.to_string(),
    }
}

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

    pub fn speech(&mut self, tick: u64, speaker: &str, line: &str) {
        self.show(tick, format!("{speaker}   /   {line}"));
        let speech_ticks = (crate::viseme::duration(line) * TICKS_PER_SECOND as f32).ceil() as u64;
        self.until_tick = self.until_tick.max(tick + speech_ticks);
    }

    pub fn product(&mut self, tick: u64, item: &Item) {
        let message = match item.provenance {
            None => format!("Gathered   +1 {:?}", item.kind),
            Some(stamp) => format!(
                "Crafted {:?} Q{} / Maker {} Lv{} / Tick {} / {:?} x{}",
                item.kind,
                stamp.quality,
                maker_label(stamp.maker_id),
                stamp.skill_level,
                stamp.tick_crafted,
                stamp.tier(),
                stamp.streak
            ),
        };
        self.show(tick, message);
    }
}

#[derive(Component)]
pub enum Field {
    Region,
    Position,
    Clock,
    Event,
    Profile,
    Name,
    Story,
    Bond,
    Memories,
    Prompt,
    Pack,
    Materials,
    Product(ItemKind),
    Level(Skill),
    Gather,
    Craft,
    Gift,
    Use,
    Boost,
    Order,
    Toast,
}

pub(crate) const LIME: Color = Color::srgb_u8(215, 255, 57);
pub(crate) const AQUA: Color = Color::srgb_u8(97, 246, 222);
pub(crate) const INK: Color = Color::srgb_u8(16, 18, 31);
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

pub(crate) fn line(
    text: impl Into<String>,
    size: f32,
    color: Color,
    x: i32,
    y: i32,
) -> impl Bundle {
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

pub(crate) fn panel(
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
        .spawn(panel(308, 203, 20, px(22), Val::Auto, LIME))
        .with_children(|p| {
            p.spawn((line("", 16., LIME, 13, 8), Field::Pack));
            p.spawn((line("", 15., Color::WHITE, 13, 32), Field::Materials));
            for (kind, x, y) in [
                (ItemKind::Pot, 13, 55),
                (ItemKind::Blade, 151, 55),
                (ItemKind::HerbalTonic, 13, 75),
                (ItemKind::WayfarerRation, 151, 75),
            ] {
                p.spawn((line("", 14., AQUA, x, y), Field::Product(kind)));
            }
            p.spawn(line("SKILLS   //   LEVEL", 14., LIME, 13, 104));
            for (skill, x, y) in [
                (Skill::Foraging, 13, 108),
                (Skill::Smithing, 151, 108),
                (Skill::Pottery, 13, 130),
                (Skill::Athletics, 151, 130),
                (Skill::Alchemy, 13, 152),
                (Skill::Cooking, 151, 152),
            ] {
                p.spawn((line("", 15., Color::WHITE, x, y + 20), Field::Level(skill)));
            }
        });
    commands
        .spawn(panel(368, 150, 113, Val::Auto, px(32), AQUA))
        .with_children(|p| {
            for (key, field, y) in [
                ("F", Field::Gather, 8),
                ("C", Field::Craft, 31),
                ("G", Field::Gift, 54),
                ("U", Field::Use, 77),
                ("+", Field::Boost, 100),
            ] {
                p.spawn(line(key, 15., LIME, 10, y));
                p.spawn((line("", 14., Color::WHITE, 32, y), field));
            }
            p.spawn(line("R     Cycle cottage recipes", 14., AQUA, 10, 123));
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
            p.spawn((line("", 14., AQUA, 18, 55), Field::Region));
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
            p.spawn((
                Node {
                    position_type: PositionType::Absolute,
                    left: px(0),
                    top: px(41),
                    padding: UiRect::axes(px(12), px(6)),
                    border: UiRect::left(px(6)),
                    ..default()
                },
                BorderColor::all(INK),
                BackgroundColor(LIME),
                TextColor(INK),
                TextFont::from_font_size(15.),
                TextLayout::no_wrap(),
                Text::default(),
                Field::Event,
            ));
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
            p.spawn((line("", 12.5, LIME, 19, 94), Field::Bond));
            p.spawn((line("", 13., Color::WHITE, 19, 116), Field::Story));
            p.spawn((line("", 14., LIME, 19, 178), Field::Order));
            p.spawn((
                Node {
                    position_type: PositionType::Absolute,
                    top: px(206),
                    left: px(2),
                    right: px(0),
                    padding: UiRect::axes(px(12), px(8)),
                    border: UiRect::left(px(5)),
                    ..default()
                },
                BorderColor::all(AQUA),
                BackgroundColor(INK),
                TextColor(Color::WHITE),
                TextFont::from_font_size(14.),
                Text::default(),
                Field::Memories,
            ));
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
                crate::sound::AudioLabel,
                Text::default(),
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

fn event_label(event: Option<LocalEvent>, shortage: u16) -> String {
    match event {
        Some(LocalEvent::SupplyShortage) => format!("!  SUPPLY SHORTAGE   //   {shortage} needed"),
        Some(LocalEvent::DuskGathering) => "DUSK GATHERING   //   Plaza".into(),
        None => String::new(),
    }
}

fn standing(routine: &Routine, day: u64) -> String {
    let Some(person) = routine.people.get(&0) else {
        return "Trust -- / Reputation -- / Unmet".into();
    };
    let status = if !person.met() {
        "Unmet"
    } else if day < person.boundaries.space_until {
        "Needs space"
    } else {
        "Open to talk"
    };
    format!(
        "Trust {} / Reputation {:+} / {status}",
        person.trust, person.reputation
    )
}

fn memories(routine: &Routine, residents: &[elnath_sim::Resident]) -> String {
    let name = |slot: usize| residents[slot].profile.name.as_str();
    let player = |slot| {
        if slot == 0 {
            "you".into()
        } else {
            format!("player #{slot}")
        }
    };
    let describe = |event| match event {
        Event::MetPlayer(by) => format!("Met {}", player(by)),
        Event::HelpedByPlayer(by) => format!("Helped by {}", player(by)),
        Event::Befriended(slot) => format!("Befriended {}", name(slot)),
        Event::ShelteredFromStorm => "Sheltered from the storm".into(),
        Event::GatheredAtPlaza => "Joined the plaza gathering".into(),
        Event::FilledCommission { from, item } => {
            let stamp = item.provenance.expect("validated commission");
            format!(
                "{} delivered {:?} Q{} by {}",
                player(from),
                item.kind,
                stamp.quality,
                maker_label(stamp.maker_id)
            )
        }
        Event::SoldAtMarket { buyer, item, .. } => {
            format!("Sold a {:?} to {}", item.kind, player(buyer))
        }
        Event::ReceivedGift { from, item } => {
            format!("Got a {:?} from {}", item.kind, player(from))
        }
        Event::RelievedShortage => "Brought in supplies".into(),
        Event::RelievedByPlayer(by) => format!("Got supplies from {}", player(by)),
        Event::AskedForSpace(of) => format!("Asked {} for space", player(of)),
    };
    // Episodes have no tick. Show the latest of each kind without guessing their order.
    let mut lines = Vec::new();
    if let Some(person) = routine.people.get(&0) {
        lines.push(format!(
            "Greetings {} / Favours {} / Gifts {}",
            person.greetings, person.favours, person.gifts
        ));
    }
    if let Some(episode) = routine.episodes.last() {
        lines.push(format!("Firsthand   /   {}", describe(episode.event)));
    }
    if let Some(news) = routine.confidences(0).last() {
        lines.push(format!("Heard from {}", name(news.teller)));
        lines.push(format!(
            "{}   /   {}",
            name(news.witness),
            describe(news.episode.event)
        ));
    }
    lines.join("\n")
}

fn bridge_label(board: elnath_sim::BridgeState) -> String {
    use elnath_sim::Repair;
    match board.repair {
        Repair::Open(receipt) => {
            let seal = board.distinct_maker().map_or_else(String::new, |maker| {
                format!(" + P{} seal", maker as usize + 1)
            });
            format!(
                "Bridge open {}/2   /   P{} delivered{seal}   /   Inspection available",
                board.fittings(),
                receipt.carrier as usize + 1
            )
        }
        Repair::Carrying { carrier, .. } => format!(
            "Bridge closed 0/2   /   P{} has the crate",
            carrier as usize + 1
        ),
        Repair::Seeking => "Bridge closed 0/2".into(),
    }
}

pub fn refresh(
    journal: Option<Res<RegionJournal>>,
    snapshot: Option<Res<crate::online::Snapshot>>,
    valley: Res<Valley>,
    feedback: Res<Feedback>,
    controls: Res<Controls>,
    studio: Option<Res<crate::customizer::Studio>>,
    mut fields: Query<(&Field, &mut Text, &mut Node)>,
) {
    let (player, pack, skills, material, task, tick, clock, event) = if let Some(s) = &snapshot {
        let owner = &s.owner;
        let task = owner.task.map(|(t, elapsed)| {
            let total = match t {
                Task::Gather => owner.work_ticks[0],
                Task::Craft(_) => owner.work_ticks[1],
                Task::Barter { .. } => elnath_sim::BARTER_TICKS,
            };
            (t, elapsed, total)
        });
        let others = s
            .poses
            .keys()
            .filter(|w| matches!(w, elnath_net::Who::Actor(slot) if *slot != owner.slot))
            .count();
        (
            s.me,
            &owner.inventory,
            &owner.skills,
            owner.material,
            task,
            s.tick,
            s.clock(),
            format!(
                "ONLINE   /   Player {}   /   {others} nearby\n{}",
                owner.slot + 1,
                bridge_label(s.bridge)
            ),
        )
    } else {
        let sim = journal.as_ref().unwrap().sim();
        let at = sim.actor(0).unwrap();
        let task = sim
            .task(0)
            .map(|(t, elapsed)| (t, elapsed, sim.task_ticks(0, t).unwrap()));
        (
            at,
            sim.inventory(0).unwrap(),
            sim.skills(0).unwrap(),
            sim.material(at),
            task,
            sim.tick(),
            sim.clock(),
            event_label(sim.local_event(), sim.shortage()),
        )
    };
    let pos = Vec3::from_array(player.metres());
    let local = journal.as_ref().and_then(|j| j.nearest());
    let nearest = local
        .map(|(r, d)| (&r.profile, d, interaction(r)))
        .or_else(|| {
            let (slot, d, action) = snapshot.as_ref()?.nearest(&valley)?;
            Some((&valley.houses[slot].resident, d, action))
        });
    let boosts = match &snapshot {
        Some(s) => s.owner.boosts,
        None => journal.as_ref().unwrap().sim().boosts(0).unwrap(),
    };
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
                let label = match kind {
                    ItemKind::HerbalTonic => "Tonic",
                    ItemKind::WayfarerRation => "Ration",
                    ItemKind::Blade => "Blade",
                    _ => "Pot",
                };
                format!("{label} {:02}  {quality}", count(*kind))
            }
            (Field::Level(skill), _) => {
                format!("{:<10} {:02}", format!("{skill:?}"), skills.level(*skill))
            }
            (Field::Gather, _) => format!("Hold to gather {:?}", material),
            (Field::Craft, _) => match workshop(&valley, player, controls.selection) {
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
            (Field::Order, Some((npc, _, _))) => {
                let order = if let Some(j) = &journal {
                    j.sim().slot(npc.id).and_then(|i| j.sim().commission(i))
                } else {
                    let s = snapshot.as_ref().unwrap();
                    s.nearest(&valley)
                        .and_then(|(slot, _, _)| s.owner.commissions.get(slot).copied().flatten())
                };
                order.map_or_else(
                    || "Order filled today".into(),
                    |order| {
                        format!(
                            "Order   /   {:?}  Q{}+   [G]",
                            order.kind, order.minimum_quality
                        )
                    },
                )
            }
            (Field::Order, None) => String::new(),
            (Field::Use, _) if studio.as_ref().is_some_and(|s| s.open) => {
                "Previous customizer row".into()
            }
            (Field::Use, _) => match newest_dose(pack) {
                Some(slot) => format!("Use {:?}", items[slot].kind),
                None => "Use newest tonic or ration".into(),
            },
            (Field::Boost, _) => format!(
                "Half time   /   Gather x{}   Craft x{}",
                boosts.gathers, boosts.crafts
            ),
            (Field::Gift, _) => match newest_craft(pack) {
                Some(slot) => format!("Gift {:?} / within 2 m", items[slot].kind),
                None => "Gift newest craft / within 2 m".into(),
            },
            (Field::Toast, _) => {
                if let Some((task, ticks, total)) = task {
                    let action = match task {
                        Task::Gather => format!("Gathering {:?}", material),
                        Task::Craft(kind) => format!("Crafting {kind:?}"),
                        Task::Barter { wanted, .. } => format!("Bartering for {wanted:?}"),
                    };
                    format!("{action}   {}%", 100 * ticks / total)
                } else if tick < feedback.until_tick {
                    feedback.message.clone()
                } else {
                    String::new()
                }
            }
            (Field::Clock, _) => clock_label(clock),
            (Field::Event, _) => event.clone(),
            (Field::Prompt, Some((_, d, action))) if d <= REACH_SQ_MM => match action {
                RegionIntent::Greet(_) => "[E] Greet",
                _ => "[E] Help",
            }
            .into(),
            (Field::Prompt, _) => String::new(),
            (Field::Bond, _) => {
                local.map_or_else(String::new, |(r, _)| standing(&r.routine, clock.day))
            }
            (Field::Memories, _) => local.map_or_else(String::new, |(r, _)| {
                memories(&r.routine, journal.as_ref().unwrap().sim().residents())
            }),
            (Field::Profile, Some((npc, _, _))) => {
                let goal =
                    local.map_or_else(String::new, |(r, _)| format!("{:?}  /  ", r.routine.goal));
                format!("{goal}{:?}  /  {:?}", npc.personality, npc.secondary_trait)
            }
            (Field::Profile, None) => String::new(),
            (Field::Region, _) => format!(
                "REGION  {} , {}    SEED {}",
                valley.id.x, valley.id.z, valley.id.seed
            ),
            (Field::Position, _) => format!("X {:.1}  Y {:.1}  Z {:.1} m", pos.x, pos.y, pos.z),
            (Field::Name, Some((npc, d, _))) => {
                let distance = (d as f32).sqrt() / 1000.;
                let job = match npc.background {
                    Background::HillFarmer => "Farmer",
                    Background::TravellingSmith => "Smith",
                    Background::RiverPotter => "Potter",
                };
                format!("{} / {job} / {distance:.1}m", npc.name)
            }
            (Field::Story, Some((npc, _, _))) => {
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
        if matches!(field, Field::Toast | Field::Event | Field::Memories) {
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
    use elnath_sim::{Episode, HeardFrom, Simulation};

    #[test]
    fn market_labels_keep_one_slot_marker_and_name_the_buyer() {
        let maker = Maker::Resident(elnath_core::LotId {
            region: REGION,
            slot: 2,
        });
        assert_eq!(maker_label(Maker::Actor(0)), "#0");
        assert_eq!(
            maker_label(maker),
            format!("resident ({}, {}) #2", REGION.x, REGION.z)
        );
        let mut routine = Routine::default();
        let clock = WorldClock::at_second(REGION.seed, 0);
        routine.episodes.push(Episode {
            day: clock.day,
            time: clock.time,
            weather: clock.weather,
            event: Event::SoldAtMarket {
                buyer: 0,
                item: Item::crafted(ItemKind::Pot, maker, 60, 0, 1),
                payment: ItemKind::Reed,
            },
        });
        assert!(memories(&routine, &[]).contains("Sold a Pot to you"));
    }

    #[test]
    fn badge_tracks_shortage_gathering_and_quiet() {
        assert_eq!(
            event_label(Some(LocalEvent::SupplyShortage), 17),
            "!  SUPPLY SHORTAGE   //   17 needed"
        );
        assert_eq!(
            event_label(Some(LocalEvent::DuskGathering), 0),
            "DUSK GATHERING   //   Plaza"
        );
        assert!(event_label(None, 0).is_empty());
    }

    #[test]
    fn only_latest_shared_news_names_both_teller_and_witness() {
        let bundle = elnath_worldgen::generate(REGION).unwrap();
        let sim = Simulation::new(&bundle, 1).unwrap();
        let residents = sim.residents();
        let mut routine = Routine::default();
        let clock = sim.clock();
        let episode = Episode {
            day: clock.day,
            time: clock.time,
            weather: clock.weather,
            event: Event::ShelteredFromStorm,
        };
        let news = HeardFrom {
            teller: 1,
            witness: 2,
            heard: 60,
            hops: 2,
            episode,
        };
        routine.heard.push(news);
        routine.heard.push(HeardFrom {
            heard: 120,
            episode: Episode {
                event: Event::RelievedShortage,
                ..episode
            },
            ..news
        });
        routine.people.entry(1).or_default().boundaries.confides = true;
        assert!(memories(&routine, residents).is_empty());
        let player = routine.people.entry(0).or_default();
        player.trust = elnath_sim::CONFIDE_TRUST;
        player.boundaries.confides = true;
        routine.episodes.push(Episode {
            event: Event::MetPlayer(0),
            ..episode
        });
        let text = memories(&routine, residents);
        assert!(text.contains("Firsthand   /   Met you"));
        assert!(text.contains(&format!("Heard from {}", residents[1].profile.name)));
        assert!(text.contains(&format!(
            "{}   /   Brought in supplies",
            residents[2].profile.name
        )));
        assert!(!text.contains("storm"));
    }

    #[test]
    fn space_ends_on_the_first_allowed_day() {
        let mut routine = Routine::default();
        let person = routine.people.entry(0).or_default();
        person.reputation = 1;
        assert_eq!(standing(&routine, 3), "Trust 0 / Reputation +1 / Unmet");
        let person = routine.people.get_mut(&0).unwrap();
        person.greetings = 1;
        person.boundaries.space_until = 4;
        assert!(standing(&routine, 3).contains("Needs space"));
        assert!(standing(&routine, 4).contains("Open to talk"));
    }

    #[test]
    fn clock_uses_region_weather_and_wraps_at_midnight() {
        let clock = WorldClock::at_second(REGION.seed, DAY_SECONDS);
        assert_eq!(
            clock_label(clock),
            format!("00:00  Dawn / {:?}", clock.weather)
        );
    }
}
