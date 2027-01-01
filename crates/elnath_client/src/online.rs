//! Run the existing headless Lightyear client on the window thread. The
//! renderer gets complete snapshots only, never a second Simulation.
use crate::{
    Player, Resident, Valley,
    avatar::DressingRoom,
    dialogue::Conversation,
    fallback::Avatars,
    live::{
        Controls, GiftTarget, GiftView, InputState, Motion, REACH_SQ_MM, Request, Spending,
        newest_gift, reached, sample,
    },
    scaffold::{OnboardingScaffold, PlayerAction},
};
use bevy::prelude::*;
use elnath_core::{Item, PositionMm, RegionId, Skill, TICKS_PER_SECOND};
use elnath_net::{self as net, OwnerState, Who, ZoneView};
use elnath_sim::{RegionIntent, WorldClock};
use std::{
    collections::{BTreeMap, VecDeque},
    net::SocketAddrV4,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const JOIN_TIMEOUT: Duration = Duration::from_secs(10);
const IDLE: RegionIntent = RegionIntent::Move([0; 3]);

#[derive(Resource, Clone)]
pub struct Snapshot {
    pub region: RegionId,
    pub tick: u64,
    pub bridge: elnath_sim::BridgeState,
    pub me: PositionMm,
    pub owner: OwnerState,
    pub poses: BTreeMap<Who, PositionMm>,
}

impl Snapshot {
    pub(crate) fn read(client: &mut App) -> Option<Self> {
        let view = ZoneView::read(client);
        let me = view.me()?;
        let owner = view.owner?;
        let stamp = view.stamp?;
        Some(Self {
            region: owner.region?,
            tick: stamp.tick,
            bridge: stamp.bridge,
            me,
            owner,
            poses: view.poses,
        })
    }

    pub fn clock(&self) -> WorldClock {
        WorldClock::at(self.region.seed, self.tick)
    }

    pub fn nearest(&self, valley: &Valley) -> Option<(usize, i64, RegionIntent)> {
        self.poses
            .iter()
            .filter_map(|(who, pos)| {
                let Who::Resident(slot) = *who else {
                    return None;
                };
                let id = valley.houses.get(usize::from(slot))?.resident.id;
                let d = crate::live::distance_sq(self.me, *pos);
                let action = if self.owner.met.contains(&slot) {
                    RegionIntent::Help(id)
                } else {
                    RegionIntent::Greet(id)
                };
                (d <= 8_000_i64.pow(2)).then_some((usize::from(slot), d, action))
            })
            .min_by_key(|(_, d, _)| *d)
    }

    /// What G would give `nearest`, and what the server says they asked for.
    /// The order is unknown unless `usable` and the scene is of this region.
    pub(crate) fn offer(
        &self,
        valley: &Valley,
        nearest: Option<(usize, i64, RegionIntent)>,
        usable: bool,
    ) -> GiftView {
        let day = self.clock().day;
        let current = usable && self.region == valley.id;
        let target = nearest.and_then(|(slot, ..)| {
            let npc = &valley.houses.get(slot)?.resident;
            let entry = self.owner.commissions.get(slot).copied();
            Some(GiftTarget {
                slot,
                id: npc.id,
                role: npc.background,
                request: Request::sent(npc.background, day, entry.filter(|_| current)),
            })
        });
        GiftView {
            session: Some(self.owner.world_id),
            region: self.region,
            owner: self.owner.slot,
            day,
            target,
            gift: newest_gift(&self.owner.inventory),
        }
    }
}

struct Connection {
    client: App,
    sent: RegionIntent,
    sent_tick: u64,
    seq: u32,
    /// What was sent that changes the crafts in the pack and has no answer yet.
    spending: Spending,
    // A tick ack can free the next input before the ordered result arrives.
    craft_cues: VecDeque<(u32, RegionIntent)>,
}

impl Drop for Connection {
    fn drop(&mut self) {
        if std::thread::panicking() {
            return;
        }
        net::leave(&mut self.client);
        self.client.update();
    }
}

fn local_credentials(
    addr: SocketAddrV4,
    token: Option<net::SeatToken>,
) -> Result<(net::Authentication, Option<u64>), String> {
    // Without an issued token, sign an open claim with the public loopback
    // seat key. Only a server running on that development key accepts it.
    let (token, dev) = match token {
        Some(token) => (token, false),
        None => {
            let id = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_err(|e| e.to_string())?
                .as_nanos() as u64
                ^ (u64::from(std::process::id()) << 32);
            (net::loopback_token(None, id)?, true)
        }
    };
    let auth = net::credentials(addr.into(), net::LOOPBACK_KEY, &token)?;
    Ok((auth, dev.then_some(token.client_id)))
}

pub fn join(
    app: &mut App,
    addr: SocketAddrV4,
    token: Option<net::SeatToken>,
    connect_token: Option<net::ConnectToken>,
) -> Result<(), String> {
    let mut client = net::client();
    client.finish();
    client.cleanup();
    let (auth, rejoin_id) = match connect_token {
        Some(issued) => (net::Authentication::Token(issued), None),
        None => local_credentials(addr, token)?,
    };
    net::join_udp(&mut client, auth)?;
    let start = Instant::now();
    loop {
        client.update();
        if let Some(snapshot) = Snapshot::read(&mut client) {
            let slot = snapshot.owner.slot;
            println!(
                "Joined {addr}, seed {}, slot {slot}, tick {}",
                snapshot.region.seed, snapshot.tick
            );
            if let Some(id) = rejoin_id
                && let Ok(rejoin) = net::loopback_token(Some(slot), id)
            {
                println!(
                    "Rejoin slot {slot} after a server restart with --token {}",
                    rejoin.to_hex()
                );
            }
            attach(app, client, snapshot);
            return Ok(());
        }
        if net::Owner::disconnected(&client) {
            return Err("zone connection closed before seating (see the server log)".into());
        }
        if start.elapsed() > JOIN_TIMEOUT {
            return Err(
                "no seat received within 10 s (server unavailable or full, or it refused the seat token; see the server log)"
                    .into(),
            );
        }
        std::thread::sleep(net::TICK);
    }
}

pub(crate) fn attach(app: &mut App, client: App, snapshot: Snapshot) {
    app.insert_resource(snapshot).insert_non_send(Connection {
        client,
        sent: IDLE,
        sent_tick: 0,
        seq: 0,
        spending: default(),
        // Reserve one second of submissions outside the receive loop.
        craft_cues: VecDeque::with_capacity(TICKS_PER_SECOND as usize),
    });
}

/// Take in what has arrived, then change what the next frame will read. Stands
/// in for packets that arrive late or out of order, so nothing taken in here
/// counts as confirmed by the ordered channel.
#[cfg(test)]
pub(crate) fn deliver(app: &mut App, change: impl FnOnce(&mut OwnerState)) {
    let mut link = app.world_mut().non_send_mut::<Connection>();
    let settled = link.client.world().resource::<net::Owner>().settled;
    link.client.update();
    let mut owner = link.client.world_mut().resource_mut::<net::Owner>();
    owner.settled = settled;
    change(owner.state.as_mut().expect("a seated client"));
}

/// Whether no spend or craft holds back G.
#[cfg(test)]
pub(crate) fn settled(app: &App) -> bool {
    app.world().non_send::<Connection>().spending.is_empty()
}

pub fn register(app: &mut App) {
    // Flush arrivals and departures before VRMA queues bone initialization
    // in Update. A deferred despawn in the same schedule can invalidate it.
    app.add_systems(PreUpdate, crate::locomotion::react.after(receive))
        .add_systems(PreUpdate, (receive, crate::stream).chain().before(sample))
        .add_systems(
            PreUpdate,
            (send, present, sync_avatars).chain().after(sample),
        );
}

fn help_dialogue(valley: &Valley, line: net::HelpLine) -> Option<elnath_core::Dialogue<'_>> {
    use elnath_core::Dialogue;
    use net::HelpLine;
    let name = |slot: u16| Some(valley.houses.get(usize::from(slot))?.resident.name.as_str());
    Some(match line {
        HelpLine::Favours(favours) => Dialogue::Help { favours },
        HelpLine::Offer(order) => Dialogue::Offer {
            kind: order.kind,
            minimum_quality: order.minimum_quality,
        },
        HelpLine::NewsCraft {
            witness,
            maker,
            quality,
        } => Dialogue::NewsCraft {
            witness: name(witness)?,
            maker,
            quality,
        },
        HelpLine::NewsHelp(slot) => Dialogue::NewsHelp {
            witness: name(slot)?,
        },
        HelpLine::NewsStorm(slot) => Dialogue::NewsStorm {
            witness: name(slot)?,
        },
        HelpLine::NewsSupplies(slot) => Dialogue::NewsSupplies {
            witness: name(slot)?,
        },
        HelpLine::NewsSpace(slot) => Dialogue::NewsSpace {
            witness: name(slot)?,
        },
    })
}

pub(crate) fn present_help(
    valley: &Valley,
    old: &Snapshot,
    next: &Snapshot,
    conversation: &mut Conversation,
) -> bool {
    let Some(help) = next.owner.help else {
        return false;
    };
    if next.region != valley.id
        || next.region != old.region
        || old.owner.slot != next.owner.slot
        || (next.owner.seq == old.owner.seq && old.owner.help == Some(help))
        || next
            .owner
            .rejected
            .as_ref()
            .is_some_and(|r| r.seq == next.owner.seq)
    {
        return false;
    }
    let slot = usize::from(help.resident);
    let Some(house) = valley.houses.get(slot) else {
        return false;
    };
    let Some(dialogue) = help_dialogue(valley, help.line) else {
        return false;
    };
    conversation.present_reply(next.tick, slot, &house.resident.name, dialogue);
    true
}

/// The item this update finished. Pack length cannot tell: a craft uses two
/// slots to fill one, and one update can carry both a gather and a gift.
pub(crate) fn finished<'a>(old: &OwnerState, new: &'a OwnerState) -> Option<&'a Item> {
    let item = new.inventory.items().last()?;
    let new_item = if item.provenance.is_some() {
        // The maker and tick make each stamp unique.
        !old.inventory.items().contains(item)
    } else {
        new.skills.xp(Skill::Foraging) > old.skills.xp(Skill::Foraging)
    };
    new_item.then_some(item)
}

#[expect(clippy::too_many_arguments, reason = "one system, disjoint resources")]
fn receive(
    valley: Res<Valley>,
    mut link: NonSendMut<Connection>,
    mut snapshot: ResMut<Snapshot>,
    mut conversation: Conversation,
    mut exit: MessageWriter<AppExit>,
    mut audio: crate::sound::RegionAudio,
    mut scaffold: ResMut<OnboardingScaffold>,
    mut controls: ResMut<Controls>,
) {
    link.client.update();
    // A paused world can keep the same stamp indefinitely. Netcode keeps
    // checking the link even while owner and pose updates are out of sync.
    if net::Owner::disconnected(&link.client) {
        error!("Lost the zone server");
        exit.write(AppExit::error());
        // The app closes now, so there is no one to tell about a lost G.
        let _ = controls.set_view_usable(false);
        return;
    }
    let next = Snapshot::read(&mut link.client);
    // An unchanged view stays usable: a paused world sends nothing new.
    let press = controls.set_view_usable(next.as_ref().is_some_and(|next| {
        next.tick >= snapshot.tick
            && next.region == valley.id
            && next.owner.world_id == snapshot.owner.world_id
            && next.owner.slot == snapshot.owner.slot
    }));
    let next = next.filter(|next| next.tick >= snapshot.tick);
    let current = next.is_some();
    if let Some(next) = next
        && (next.tick > snapshot.tick
            || next.owner != snapshot.owner
            || next.poses != snapshot.poses)
    {
        if snapshot.owner.world_id == next.owner.world_id && snapshot.owner.slot == next.owner.slot
        {
            let xp = |owner: &net::OwnerState| owner.disciplines.xp(elnath_core::DISCIPLINE_COMBAT);
            audio.impact(xp(&snapshot.owner), xp(&next.owner));
            if next.owner.seq == link.seq
                && next.owner.remaining == 0
                && (snapshot.owner.seq != link.seq || snapshot.owner.remaining != 0)
                && matches!(link.sent, RegionIntent::CraftAction { .. })
            {
                let cue = (link.seq, link.sent);
                link.craft_cues.push_back(cue);
            }
        } else {
            link.craft_cues.clear();
        }
        crate::sound::confirmed_work(&snapshot.owner, &next.owner, &mut audio.cues);
        if let Some(item) = finished(&snapshot.owner, &next.owner) {
            conversation
                .feedback
                .product(next.tick, item, &conversation.speech);
        }
        if let Some(rejected) = &next.owner.rejected
            && Some(rejected) != snapshot.owner.rejected.as_ref()
        {
            conversation.rejection(next.tick, &rejected.reason);
        }
        // Before `send` can put another submission in flight.
        if link.spending.settle(&snapshot.owner, &next.owner) {
            scaffold.record_action(PlayerAction::Interacted);
            scaffold.record_action(PlayerAction::Socialized);
        }
        if let RegionIntent::Gift(id, _) = link.sent
            && next.owner.seq == link.seq
            && snapshot.owner.seq != link.seq
            && next
                .owner
                .rejected
                .as_ref()
                .is_none_or(|r| r.seq != link.seq)
            && let Some(slot) = valley.houses.iter().position(|h| h.resident.id == id)
        {
            conversation.present_reply(
                next.tick,
                slot,
                &valley.houses[slot].resident.name,
                elnath_core::Dialogue::Thanks,
            );
        } else if !present_help(&valley, &snapshot, &next, &mut conversation)
            && next.region == snapshot.region
        {
            // A first gift also adds the resident to met. Keep its thank-you.
            for &slot in &next.owner.met {
                let index = usize::from(slot);
                if !snapshot.owner.met.contains(&slot)
                    && let Some(house) = valley.houses.get(index)
                {
                    let npc = &house.resident;
                    conversation.present_reply(
                        next.tick,
                        index,
                        &npc.name,
                        elnath_core::Dialogue::Greeting(npc.personality),
                    );
                }
            }
        }
        *snapshot = next;
    }
    // Only once `settle` and the G row have the pack this speaks of.
    if current {
        let settled = link.client.world().resource::<net::Owner>().settled;
        link.spending.confirm(settled);
        // Settlement can advance without changing the visible snapshot.
        while let Some(&(seq, intent)) = link.craft_cues.front()
            && settled.is_some_and(|through| reached(through, seq))
        {
            link.craft_cues.pop_front();
            audio.craft(
                intent,
                snapshot
                    .owner
                    .rejected
                    .as_ref()
                    .is_none_or(|r| r.seq != seq),
            );
        }
    }
    // Last, so no other line of this frame hides it.
    if let Err(reason) = press {
        conversation.rejection(snapshot.tick, reason);
    }
}

fn send(
    mut link: NonSendMut<Connection>,
    snapshot: Res<Snapshot>,
    mut controls: ResMut<Controls>,
    mut presentation: ResMut<Presentation>,
    valley: Res<Valley>,
    mut conversation: Conversation,
) {
    let nearest = snapshot.nearest(&valley);
    let nearby = nearest
        .filter(|(_, d, _)| *d <= REACH_SQ_MM)
        .map(|(slot, _, action)| (valley.houses[slot].resident.id, action));
    let input = InputState {
        at: snapshot.me,
        pack: &snapshot.owner.inventory,
        nearby,
        offer: snapshot.offer(&valley, nearest, controls.view_usable()),
        settling: !link.spending.is_empty(),
    };
    // Every frame, also while an earlier action is on its way. A refused G does
    // not interrupt held work.
    if let Err(reason) = controls.review_gift(&input) {
        conversation.rejection(snapshot.tick, reason);
    }
    if (link.seq != snapshot.owner.seq || snapshot.owner.remaining != 0)
        && !matches!(
            link.sent,
            RegionIntent::Move([_, 0, _]) | RegionIntent::Gather | RegionIntent::Craft(_)
        )
    {
        return;
    }
    let intent = controls.intent(input, &valley).unwrap_or_else(|reason| {
        conversation.rejection(snapshot.tick, reason);
        controls.end_work();
        IDLE
    });
    // Movement expires after a short silence. One-shot actions must reach
    // the server's fixed tick before another submission replaces them.
    let ticks = match intent {
        IDLE => 0,
        RegionIntent::Move([_, 0, _]) => (TICKS_PER_SECOND / 4) as u16,
        RegionIntent::Gather => snapshot.owner.work_ticks[0],
        RegionIntent::Craft(_) => snapshot.owner.work_ticks[1],
        _ => 1,
    };
    if link.sent == intent {
        match intent {
            IDLE => return,
            RegionIntent::Gather | RegionIntent::Craft(_) => {
                if snapshot.owner.seq == link.seq && snapshot.owner.remaining == 0 {
                    controls.end_work();
                }
                return;
            }
            RegionIntent::Move([_, 0, _]) if snapshot.tick >= link.sent_tick.saturating_add(2) => {}
            _ => return,
        }
    }
    if let Some(seq) = net::submit(&mut link.client, intent, ticks) {
        presentation.prediction.submitted(seq, intent, ticks);
        link.sent = intent;
        link.sent_tick = snapshot.tick;
        link.seq = seq;
        link.spending.submitted(seq, intent);
    }
}

#[derive(Resource)]
pub(crate) struct Presentation {
    prediction: net::Prediction,
    remote: net::RemotePoses,
}

impl Presentation {
    pub fn new(prediction: net::Prediction) -> Self {
        Self {
            prediction,
            remote: default(),
        }
    }
}

#[derive(Resource)]
pub struct Cast {
    gaze: Entity,
    avatars: Avatars,
}

impl Cast {
    pub fn new(gaze: Entity, avatars: Avatars) -> Self {
        Self { gaze, avatars }
    }
}

#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct Dressing<'w> {
    cast: Res<'w, Cast>,
    wardrobe: DressingRoom<'w>,
}

impl Dressing<'_> {
    pub fn dress(&self, commands: &mut Commands, entity: Entity, style: usize) {
        self.wardrobe.dress(
            commands,
            entity,
            self.cast.gaze,
            Some(style),
            &self.cast.avatars,
        );
    }
}

fn place(transform: &mut Transform, position: PositionMm) {
    let feet = Motion::feet(position);
    let travel = feet - transform.translation;
    if travel.xz() != Vec2::ZERO {
        transform.rotation = Quat::from_rotation_y(travel.x.atan2(travel.z));
    }
    transform.translation = feet;
}

pub(crate) fn present(
    mut presentation: ResMut<Presentation>,
    snapshot: Res<Snapshot>,
    time: Res<Time>,
    mut player: Single<&mut Transform, With<Player>>,
) {
    let at = presentation.prediction.frame(time.delta(), &snapshot.owner);
    place(&mut player, at);
    presentation.remote.frame(
        time.delta(),
        snapshot.tick,
        Who::Actor(snapshot.owner.slot),
        &snapshot.poses,
    );
}

pub(crate) fn sync_avatars(
    mut commands: Commands,
    snapshot: Res<Snapshot>,
    presentation: Res<Presentation>,
    mut others: Query<(Entity, &Who, &mut Transform), Without<Player>>,
    valley: Res<Valley>,
    dressing: Dressing,
) {
    let mut pending = snapshot.poses.clone();
    pending.remove(&Who::Actor(snapshot.owner.slot));
    for (entity, who, mut transform) in &mut others {
        if let Some(position) = pending.remove(who) {
            place(
                &mut transform,
                presentation.remote.sample(*who).unwrap_or(position),
            );
        } else {
            commands.entity(entity).despawn();
        }
    }
    for (who, position) in pending {
        let (name, style) = match who {
            Who::Actor(slot) => (format!("Player {}", slot + 1), usize::from(slot)),
            Who::Resident(slot) => {
                let Some(house) = valley.houses.get(usize::from(slot)) else {
                    continue;
                };
                (
                    house.resident.name.clone(),
                    usize::from(house.resident.home.slot),
                )
            }
            // No creature model exists yet, and a person's avatar would be wrong.
            Who::Wildlife(_) => continue,
        };
        let mut actor = commands.spawn((
            crate::RegionVisual,
            who,
            Name::new(name),
            Visibility::default(),
            Transform::from_translation(Motion::feet(position)),
        ));
        if let Who::Resident(slot) = who {
            actor.insert(Resident {
                slot: usize::from(slot),
            });
        }
        let entity = actor.id();
        dressing.dress(&mut commands, entity, style);
    }
}
