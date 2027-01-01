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
use elnath_sim::{ActorAction, RegionIntent, WorldClock};
use std::{
    collections::{BTreeMap, VecDeque},
    net::SocketAddrV4,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const JOIN_TIMEOUT: Duration = Duration::from_secs(10);
const IDLE: RegionIntent = RegionIntent::Move([0; 3]);

fn seq_newer(seq: u32, previous: u32) -> bool {
    matches!(seq.wrapping_sub(previous), 1..=0x7fff_ffff)
}

#[derive(Resource, Clone)]
pub struct Snapshot {
    pub region: RegionId,
    pub tick: u64,
    /// Live `ZoneStamp::world_generation`, which advances on checkpoints even
    /// after initial `OwnerState` sync.
    pub world_generation: u64,
    pub bridge: elnath_sim::BridgeState,
    pub me: PositionMm,
    /// This player's own public action. Neutral until the server sends one.
    pub action: ActorAction,
    /// Public actions of every player in the region, this one included.
    pub actions: BTreeMap<Who, ActorAction>,
    pub owner: OwnerState,
    pub poses: BTreeMap<Who, PositionMm>,
}

impl Snapshot {
    pub(crate) fn read(client: &mut App) -> Option<Self> {
        let view = ZoneView::read(client);
        let me = view.me()?;
        let owner = view.owner?;
        let action = view.actions.get(&Who::Actor(owner.slot)).copied();
        let stamp = view.stamp?;
        if stamp.world_id != owner.world_id || stamp.world_generation < owner.world_generation {
            return None;
        }
        Some(Self {
            region: owner.region?,
            tick: stamp.tick,
            world_generation: stamp.world_generation,
            bridge: stamp.bridge,
            me,
            action: action.unwrap_or_default(),
            actions: view.actions,
            owner,
            poses: view.poses,
        })
    }

    /// Reject stale, replayed, cross-world, or out-of-bounds transitions before
    /// mutating the client's active snapshot or firing presentation side effects.
    pub(crate) fn accepts(&self, next: &Self, last_crossing_tick: Option<u64>) -> bool {
        if next.tick < self.tick
            || next.owner.world_id != self.owner.world_id
            || next.owner.slot != self.owner.slot
            || next.region.seed != self.region.seed
            || next.world_generation < self.world_generation
            || next.owner.world_generation < self.owner.world_generation
            || next.world_generation < next.owner.world_generation
        {
            return false;
        }
        if next.tick == self.tick {
            if next.owner.seq != self.owner.seq && !seq_newer(next.owner.seq, self.owner.seq) {
                return false;
            }
            if next.owner.seq == self.owner.seq && next.owner.remaining > self.owner.remaining {
                return false;
            }
        }
        if next.region != self.region {
            if last_crossing_tick == Some(next.tick) {
                return false;
            }
            let max_step = next.tick.saturating_sub(self.tick).saturating_add(1);
            return u64::from(next.region.x.abs_diff(self.region.x)) <= max_step
                && u64::from(next.region.z.abs_diff(self.region.z)) <= max_step;
        }
        true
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
    /// Authoritative tick of the last accepted region crossing, blocking
    /// duplicate or stale same-tick region flips.
    last_crossing_tick: Option<u64>,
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
    let sent_tick = snapshot.tick;
    let seq = snapshot.owner.seq;
    app.insert_resource(snapshot).insert_non_send(Connection {
        client,
        sent: IDLE,
        sent_tick,
        seq,
        last_crossing_tick: None,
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
    let next = Snapshot::read(&mut link.client)
        .filter(|next| snapshot.accepts(next, link.last_crossing_tick));
    // An unchanged view stays usable: a paused world sends nothing new.
    let press =
        controls.set_view_usable(next.as_ref().is_some_and(|next| next.region == valley.id));
    let current = next.is_some();
    if let Some(next) = next
        && (next.tick > snapshot.tick
            || next.world_generation > snapshot.world_generation
            || next.owner != snapshot.owner
            || next.actions != snapshot.actions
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
            && next.region == snapshot.region
            && next.region == valley.id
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
        if next.region != snapshot.region {
            link.last_crossing_tick = Some(next.tick);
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
    player: Option<Single<&Transform, With<Player>>>,
    mut conversation: Conversation,
) {
    if snapshot.region != valley.id {
        return;
    }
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
    // A dodge goes first, as in solo play. Only the server can refuse it.
    let facing = player.map_or(Vec3::Z, |transform| transform.rotation * Vec3::Z);
    let intent = match controls.take_dodge(facing) {
        Some(dodge) => dodge,
        None => controls.intent(input, &valley).unwrap_or_else(|reason| {
            conversation.rejection(snapshot.tick, reason);
            controls.end_work();
            IDLE
        }),
    };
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
            // The last one has been answered, so this is a new press.
            RegionIntent::Dodge(_) => {}
            _ => return,
        }
    }
    if let Some(seq) = net::submit(&mut link.client, intent, ticks) {
        if presentation.region == snapshot.region {
            presentation.prediction.submitted(seq, intent, ticks);
        }
        link.sent = intent;
        link.sent_tick = snapshot.tick;
        link.seq = seq;
        link.spending.submitted(seq, intent);
    }
}

#[derive(Resource)]
pub(crate) struct Presentation {
    region: RegionId,
    prediction: net::Prediction,
    remote: net::RemotePoses,
    /// First `present` after a region transition snaps translation without
    /// recomputing facing from the cross-region local-coordinate wrap.
    pending_snap: bool,
}

impl Presentation {
    pub fn new(region: RegionId, prediction: net::Prediction) -> Self {
        Self {
            region,
            prediction,
            remote: default(),
            pending_snap: true,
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

/// Slower travel does not turn the player. A fading correction, as after every
/// dodge, ends in 1 mm steps whose heading is only rounding.
const TURN_MIN_MPS: f32 = 0.5;

/// Move there, facing the way travelled if it is further than `turn_min_m`.
fn place(transform: &mut Transform, position: PositionMm, turn_min_m: f32) {
    let feet = Motion::feet(position);
    let travel = feet - transform.translation;
    if travel.xz().length() > turn_min_m {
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
    if presentation.region != snapshot.region {
        // Never step old-region collision or mix cross-region remote poses.
        presentation.remote = default();
        presentation.pending_snap = true;
        player.translation = Motion::feet(snapshot.me);
        return;
    }
    let at = presentation.prediction.frame(time.delta(), &snapshot.owner);
    if std::mem::take(&mut presentation.pending_snap) {
        player.translation = Motion::feet(at);
    } else {
        place(&mut player, at, TURN_MIN_MPS * time.delta_secs());
    }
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
    if snapshot.region != valley.id || presentation.region != snapshot.region {
        return;
    }
    let mut pending = snapshot.poses.clone();
    pending.remove(&Who::Actor(snapshot.owner.slot));
    for (entity, who, mut transform) in &mut others {
        if let Some(position) = pending.remove(who) {
            place(
                &mut transform,
                presentation.remote.sample(*who).unwrap_or(position),
                0.,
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

#[cfg(test)]
mod tests {
    use super::*;
    use elnath_core::{ItemKind, RegionId};
    use elnath_net::{Pose, WorldInstanceId, ZoneStamp};
    use elnath_sim::Simulation;

    /// A seated client, its server and its snapshot. The client has taken in
    /// the server's last update, so nothing else arrives until the server runs.
    fn seated() -> (App, App, Snapshot) {
        let atlas = elnath_sim::Atlas::new(8, 1, elnath_worldgen::generate).unwrap();
        let (mut client, server, _) = crate::live::tests::seat(atlas);
        client.update();
        let snapshot = Snapshot::read(&mut client).expect("seated client");
        (client, server, snapshot)
    }

    fn test_snapshot(region: RegionId, tick: u64, seq: u32, remaining: u16) -> Snapshot {
        let bundle = elnath_worldgen::generate(region).unwrap();
        let sim = Simulation::new(&bundle, 1).unwrap();
        let body = sim.actor_body(0).unwrap();
        let bridge = elnath_sim::Atlas::new(region.seed, 1, elnath_worldgen::generate)
            .unwrap()
            .bridge();
        let mut poses = BTreeMap::new();
        poses.insert(Who::Actor(0), body.position);
        Snapshot {
            region,
            tick,
            world_generation: 2,
            bridge,
            me: body.position,
            action: ActorAction::default(),
            actions: default(),
            owner: OwnerState {
                slot: 0,
                body,
                seq,
                remaining,
                region: Some(region),
                inventory: Default::default(),
                expedition: None,
                skills: Default::default(),
                disciplines: Default::default(),
                boosts: Default::default(),
                commissions: Vec::new(),
                material: ItemKind::Clay,
                work_ticks: [60, 120],
                met: Vec::new(),
                task: None,
                rejected: None,
                mastery: Default::default(),
                board: Default::default(),
                world_id: WorldInstanceId::from_bytes([7; 16]),
                world_generation: 2,
                plot_sites: vec![],
                help: None,
            },
            poses,
        }
    }

    #[test]
    fn snapshot_accepts_rejects_stale_out_of_order_and_duplicate_crossings() {
        let origin = RegionId {
            seed: 8,
            x: 0,
            z: 0,
        };
        let east = RegionId {
            seed: 8,
            x: 1,
            z: 0,
        };
        let current = test_snapshot(origin, 100, 10, 4);

        // Older tick is always rejected.
        let mut stale_tick = current.clone();
        stale_tick.tick = 99;
        assert!(!current.accepts(&stale_tick, None));

        // Mismatched world_id, slot, seed, or rolled-back generation are rejected.
        let mut wrong_world = current.clone();
        wrong_world.owner.world_id = WorldInstanceId::from_bytes([8; 16]);
        assert!(!current.accepts(&wrong_world, None));

        let mut wrong_slot = current.clone();
        wrong_slot.owner.slot = 1;
        assert!(!current.accepts(&wrong_slot, None));

        let mut wrong_seed = current.clone();
        wrong_seed.tick = 101;
        wrong_seed.region = RegionId { seed: 9, ..east };
        assert!(!current.accepts(&wrong_seed, None));

        let mut rolled_back_owner_gen = current.clone();
        rolled_back_owner_gen.tick = 101;
        rolled_back_owner_gen.owner.world_generation = 1;
        assert!(!current.accepts(&rolled_back_owner_gen, None));

        // Live ZoneStamp generation advancing then regressing on an acceptable tick is rejected.
        let mut checkpointed = current.clone();
        checkpointed.tick = 101;
        checkpointed.world_generation = 3;
        assert!(current.accepts(&checkpointed, None));

        let mut regressed_stamp = checkpointed.clone();
        regressed_stamp.tick = 102;
        regressed_stamp.world_generation = 2;
        assert!(!checkpointed.accepts(&regressed_stamp, None));

        // Same-tick same-region older seq or regressed hold remaining are rejected.
        let mut older_seq = current.clone();
        older_seq.owner.seq = 9;
        assert!(!current.accepts(&older_seq, None));

        let mut regressed_remaining = current.clone();
        regressed_remaining.owner.remaining = 5;
        assert!(!current.accepts(&regressed_remaining, None));

        // Same-tick crossings also enforce seq and remaining-hold monotonicity.
        let mut stale_seq_cross = test_snapshot(east, 100, 9, 4);
        stale_seq_cross.owner.world_id = current.owner.world_id;
        assert!(!current.accepts(&stale_seq_cross, None));

        let mut regressed_rem_cross = test_snapshot(east, 100, 10, 5);
        regressed_rem_cross.owner.world_id = current.owner.world_id;
        assert!(!current.accepts(&regressed_rem_cross, None));

        // Same-tick hold countdown or newer seq is accepted.
        let mut next_remaining = current.clone();
        next_remaining.owner.remaining = 3;
        assert!(current.accepts(&next_remaining, None));

        let mut newer_seq = current.clone();
        newer_seq.owner.seq = 11;
        newer_seq.owner.remaining = 10;
        assert!(current.accepts(&newer_seq, None));

        // Valid adjacent crossing at same tick or next tick is accepted.
        let mut crossed = test_snapshot(east, 100, 10, 3);
        crossed.owner.world_id = current.owner.world_id;
        assert!(current.accepts(&crossed, None));

        // A duplicate/replayed same-tick flip back to origin is rejected.
        let mut stale_back = current.clone();
        stale_back.owner.remaining = 3;
        assert!(!crossed.accepts(&stale_back, Some(100)));

        // Crossing back on the following tick is allowed.
        stale_back.tick = 101;
        assert!(crossed.accepts(&stale_back, Some(100)));
    }

    #[test]
    fn snapshot_accepts_rejects_invalid_out_of_bounds_region_jumps() {
        let origin = RegionId {
            seed: 8,
            x: 0,
            z: 0,
        };
        let current = test_snapshot(origin, 50, 1, 0);

        // Jumping 3 regions in 1 tick exceeds dt_ticks + 1 (= 2) and is rejected.
        let mut far_jump = current.clone();
        far_jump.tick = 51;
        far_jump.region = RegionId {
            seed: 8,
            x: 3,
            z: 0,
        };
        assert!(!current.accepts(&far_jump, None));

        // Extreme coordinate jump is rejected without overflow.
        let mut extreme = current.clone();
        extreme.tick = 51;
        extreme.region = RegionId {
            seed: 8,
            x: 0,
            z: i32::MAX,
        };
        assert!(!current.accepts(&extreme, None));

        // Two regions over two elapsed ticks (dt_ticks + 1 = 3) is valid.
        let mut delayed_two = current.clone();
        delayed_two.tick = 52;
        delayed_two.region = RegionId {
            seed: 8,
            x: 2,
            z: 0,
        };
        assert!(current.accepts(&delayed_two, None));
    }

    #[test]
    fn snapshot_read_rejects_mismatched_stamp_and_owner_world_id() {
        let (mut net_client, _server, _) = seated();

        // Corrupt the replicated ZoneStamp's world_id and confirm Snapshot::read rejects it.
        let mut query = net_client.world_mut().query::<&mut ZoneStamp>();
        for mut stamp in query.iter_mut(net_client.world_mut()) {
            stamp.world_id = WorldInstanceId::from_bytes([0xEE; 16]);
        }
        assert!(Snapshot::read(&mut net_client).is_none());

        // Corrupt the replicated ZoneStamp's world_generation below OwnerState's generation.
        let expected_world = net_client
            .world()
            .resource::<net::Owner>()
            .state
            .as_ref()
            .unwrap()
            .world_id;
        for mut stamp in query.iter_mut(net_client.world_mut()) {
            stamp.world_id = expected_world;
            stamp.world_generation = 0;
        }
        net_client
            .world_mut()
            .resource_mut::<net::Owner>()
            .state
            .as_mut()
            .unwrap()
            .world_generation = 2;
        assert!(Snapshot::read(&mut net_client).is_none());

        // Matching live ZoneStamp generation above OwnerState's initial generation succeeds.
        for mut stamp in query.iter_mut(net_client.world_mut()) {
            stamp.world_generation = 4;
        }
        assert_eq!(Snapshot::read(&mut net_client).unwrap().world_generation, 4);

        // Verify Pose region filtering still works cleanly on the matching world.
        let mut poses = net_client.world_mut().query::<&mut Pose>();
        for mut pose in poses.iter_mut(net_client.world_mut()) {
            pose.1 = [9, 9];
        }
        assert!(Snapshot::read(&mut net_client).is_none());
    }

    #[test]
    fn snapshot_carries_this_players_own_dodge_until_it_ends() {
        use elnath_sim::ActionKind;
        let (mut client, mut server, snapshot) = seated();
        assert_eq!(snapshot.action.kind, ActionKind::Neutral);
        net::submit(&mut client, RegionIntent::Dodge([1_000, 0]), 1).unwrap();
        let mut kinds = vec![snapshot.action.kind];
        for _ in 0..120 {
            client.update();
            server.update();
            let kind = Snapshot::read(&mut client).unwrap().action.kind;
            if kinds.last() != Some(&kind) {
                kinds.push(kind);
            }
        }
        use ActionKind::{Dodge, Neutral};
        assert_eq!(kinds, [Neutral, Dodge, Neutral]);
    }

    #[test]
    fn every_players_action_reaches_both_snapshots() {
        use elnath_sim::ActionKind::{Dodge, Neutral};
        let atlas = elnath_sim::Atlas::new(8, 2, elnath_worldgen::generate).unwrap();
        let (mut first, mut server, _) = crate::live::tests::seat(atlas);
        let (mut second, _) = crate::live::tests::join(&mut server, 1);
        net::submit(&mut second, RegionIntent::Dodge([1_000, 0]), 1).unwrap();
        let mut seen = vec![];
        for _ in 0..120 {
            first.update();
            second.update();
            server.update();
            let [first, second] =
                [&mut first, &mut second].map(|client| Snapshot::read(client).unwrap());
            assert_eq!(first.action, first.actions[&Who::Actor(0)]);
            assert_eq!(second.action, second.actions[&Who::Actor(1)]);
            let now = (first.action.kind, first.actions[&Who::Actor(1)].kind);
            if seen.last() != Some(&now) {
                seen.push(now);
            }
        }
        assert_eq!(
            seen,
            [(Neutral, Neutral), (Neutral, Dodge), (Neutral, Neutral)]
        );
    }

    #[test]
    fn receive_takes_in_an_action_that_changes_alone() {
        use elnath_sim::{ActionKind, StrikeWeight};
        let atlas = elnath_sim::Atlas::new(8, 2, elnath_worldgen::generate).unwrap();
        let (mut client, mut server, _) = crate::live::tests::seat(atlas);
        let _second = crate::live::tests::join(&mut server, 1);
        client.update();
        let initial = Snapshot::read(&mut client).unwrap();
        let bundle = elnath_worldgen::generate(initial.region).unwrap();
        let mut app = App::new();
        app.insert_resource(Valley::new(&bundle.region))
            .init_resource::<crate::hud::Feedback>()
            .insert_resource(crate::dialogue::Speech::new("en-US"))
            .init_resource::<OnboardingScaffold>()
            .init_resource::<Controls>()
            .add_message::<AppExit>()
            .add_message::<crate::expression::Reply>()
            .add_message::<crate::sound::Cue>()
            .add_message::<crate::sound::Feedback>()
            .add_systems(Update, receive);
        attach(&mut app, client, initial);
        app.update();
        let before = app.world().resource::<Snapshot>().clone();
        // The server stands still, so only what is set here can change.
        for (who, kind) in [
            (Who::Actor(1), ActionKind::Startup(StrikeWeight::Heavy)),
            (Who::Actor(0), ActionKind::Guard),
            (Who::Actor(1), ActionKind::Neutral),
        ] {
            let mut link = app.world_mut().non_send_mut::<Connection>();
            let world = link.client.world_mut();
            let mut actions = world.query::<(&Who, &mut ActorAction)>();
            for (_, mut action) in actions.iter_mut(world).filter(|(id, _)| **id == who) {
                action.kind = kind;
                action.seq += 1;
            }
            app.update();
            let now = app.world().resource::<Snapshot>();
            assert_eq!(now.actions[&who].kind, kind);
            assert_eq!(now.action, now.actions[&Who::Actor(0)]);
            assert_eq!((now.tick, &now.poses), (before.tick, &before.poses));
            assert!(now.owner == before.owner);
        }
    }

    #[test]
    fn presentation_reset_is_atomic_and_preserves_facing_across_crossing() {
        let west = RegionId {
            seed: 8,
            x: 0,
            z: 0,
        };
        let east = RegionId {
            seed: 8,
            x: 1,
            z: 0,
        };
        let west_bundle = elnath_worldgen::generate(west).unwrap();
        let east_bundle = elnath_worldgen::generate(east).unwrap();

        let mut snap_west = test_snapshot(west, 10, 1, 0);
        snap_west.me = PositionMm([127_600, 0, 64_000]);
        snap_west.owner.body.position = snap_west.me;
        snap_west
            .poses
            .insert(Who::Actor(1), PositionMm([120_000, 0, 64_000]));

        let pred_west = net::Prediction::new(&west_bundle.region, &snap_west.owner).unwrap();
        let mut app = App::new();
        app.insert_resource(Time::<()>::default());
        app.insert_resource(Presentation::new(west, pred_west));
        app.insert_resource(snap_west.clone());
        let facing_east = Quat::from_rotation_y(std::f32::consts::FRAC_PI_2);
        let player = app
            .world_mut()
            .spawn((
                Player,
                Transform::from_translation(Motion::feet(snap_west.me)).with_rotation(facing_east),
            ))
            .id();
        app.add_systems(Update, present);

        // First present in west region seeds remote poses and preserves facing.
        app.update();
        assert!(
            app.world()
                .resource::<Presentation>()
                .remote
                .sample(Who::Actor(1))
                .is_some()
        );
        assert!(!app.world().resource::<Presentation>().pending_snap);
        assert_eq!(
            app.world().get::<Transform>(player).unwrap().rotation,
            facing_east
        );

        // Region changes in Snapshot before Presentation is rebuilt: remote history must
        // clear immediately and player must snap without spinning 180 degrees backwards.
        let mut snap_east = test_snapshot(east, 11, 1, 0);
        snap_east.me = PositionMm([400, 0, 64_000]);
        snap_east.owner.body.position = snap_east.me;
        snap_east
            .poses
            .insert(Who::Actor(2), PositionMm([2_000, 0, 64_000]));
        *app.world_mut().resource_mut::<Snapshot>() = snap_east.clone();
        app.update();
        assert!(
            app.world()
                .resource::<Presentation>()
                .remote
                .sample(Who::Actor(1))
                .is_none()
        );
        assert!(app.world().resource::<Presentation>().pending_snap);
        let transform = app.world().get::<Transform>(player).unwrap();
        assert_eq!(transform.translation, Motion::feet(snap_east.me));
        assert_eq!(transform.rotation, facing_east);

        // Production Presentation reset path (matching `main.rs::stream`) keeps facing
        // and tracks only east poses.
        let pred_east = net::Prediction::new(&east_bundle.region, &snap_east.owner).unwrap();
        *app.world_mut().resource_mut::<Presentation>() = Presentation::new(east, pred_east);
        app.update();
        let pres = app.world().resource::<Presentation>();
        assert_eq!(pres.region, east);
        assert!(!pres.pending_snap);
        assert!(pres.remote.sample(Who::Actor(1)).is_none());
        assert!(pres.remote.sample(Who::Actor(2)).is_some());
        let transform = app.world().get::<Transform>(player).unwrap();
        assert_eq!(transform.translation, Motion::feet(snap_east.me));
        assert_eq!(transform.rotation, facing_east);
    }

    #[test]
    fn attach_preserves_persisted_seq_and_tick_after_crossing_reconnect() {
        let east = RegionId {
            seed: 8,
            x: 1,
            z: 0,
        };
        let snap = test_snapshot(east, 420, 17, 0);
        let mut client = net::client();
        client.finish();
        client.cleanup();
        let mut app = App::new();
        attach(&mut app, client, snap);
        let conn = app.world().non_send::<Connection>();
        assert_eq!(conn.seq, 17);
        assert_eq!(conn.sent_tick, 420);
        assert_eq!(conn.last_crossing_tick, None);
    }

    #[test]
    fn receive_records_last_crossing_tick_and_blocks_duplicate_same_tick_flip() {
        let origin = RegionId {
            seed: 8,
            x: 0,
            z: 0,
        };
        let east = RegionId {
            seed: 8,
            x: 1,
            z: 0,
        };
        let (net_client, _server, initial) = seated();
        let cross_tick = initial.tick;

        let bundle = elnath_worldgen::generate(origin).unwrap();
        let mut app = App::new();
        app.insert_resource(Valley::new(&bundle.region))
            .init_resource::<crate::hud::Feedback>()
            .insert_resource(crate::dialogue::Speech::new("en-US"))
            .init_resource::<OnboardingScaffold>()
            .init_resource::<Controls>()
            .add_message::<AppExit>()
            .add_message::<crate::expression::Reply>()
            .add_message::<crate::sound::Cue>()
            .add_message::<crate::sound::Feedback>()
            .add_systems(Update, receive);
        attach(&mut app, net_client, initial);

        // Move the replicated client view to east on the same tick and run `receive`.
        {
            let mut conn = app.world_mut().non_send_mut::<Connection>();
            conn.client
                .world_mut()
                .resource_mut::<net::Owner>()
                .state
                .as_mut()
                .unwrap()
                .region = Some(east);
            let mut poses = conn.client.world_mut().query::<&mut Pose>();
            for mut pose in poses.iter_mut(conn.client.world_mut()) {
                pose.1 = [east.x, east.z];
            }
        }
        app.update();
        assert_eq!(app.world().resource::<Snapshot>().region, east);
        assert_eq!(
            app.world().non_send::<Connection>().last_crossing_tick,
            Some(cross_tick)
        );

        // A stale/replayed flip back to origin on the same tick must be rejected by `receive`.
        {
            let mut conn = app.world_mut().non_send_mut::<Connection>();
            conn.client
                .world_mut()
                .resource_mut::<net::Owner>()
                .state
                .as_mut()
                .unwrap()
                .region = Some(origin);
            let mut poses = conn.client.world_mut().query::<&mut Pose>();
            for mut pose in poses.iter_mut(conn.client.world_mut()) {
                pose.1 = [origin.x, origin.z];
            }
        }
        app.update();
        assert_eq!(app.world().resource::<Snapshot>().region, east);
        assert_eq!(
            app.world().non_send::<Connection>().last_crossing_tick,
            Some(cross_tick)
        );
    }

    #[test]
    fn receive_records_same_tick_world_generation_advance_and_rejects_rollback() {
        let origin = RegionId {
            seed: 8,
            x: 0,
            z: 0,
        };
        let (net_client, _server, initial) = seated();
        let base_gen = initial.world_generation;

        let bundle = elnath_worldgen::generate(origin).unwrap();
        let mut app = App::new();
        app.insert_resource(Valley::new(&bundle.region))
            .init_resource::<crate::hud::Feedback>()
            .insert_resource(crate::dialogue::Speech::new("en-US"))
            .init_resource::<OnboardingScaffold>()
            .init_resource::<Controls>()
            .add_message::<AppExit>()
            .add_message::<crate::expression::Reply>()
            .add_message::<crate::sound::Cue>()
            .add_message::<crate::sound::Feedback>()
            .add_systems(Update, receive);
        attach(&mut app, net_client, initial);

        // Same-tick checkpoint advances only ZoneStamp::world_generation.
        {
            let mut conn = app.world_mut().non_send_mut::<Connection>();
            let mut stamps = conn.client.world_mut().query::<&mut ZoneStamp>();
            for mut stamp in stamps.iter_mut(conn.client.world_mut()) {
                stamp.world_generation = base_gen + 1;
            }
        }
        app.update();
        assert_eq!(
            app.world().resource::<Snapshot>().world_generation,
            base_gen + 1
        );

        // A subsequent rollback to base_gen on a later tick must be rejected.
        {
            let mut conn = app.world_mut().non_send_mut::<Connection>();
            let mut stamps = conn.client.world_mut().query::<&mut ZoneStamp>();
            for mut stamp in stamps.iter_mut(conn.client.world_mut()) {
                stamp.tick += 1;
                stamp.world_generation = base_gen;
            }
        }
        let tick_before_rollback = app.world().resource::<Snapshot>().tick;
        app.update();
        let snap = app.world().resource::<Snapshot>();
        assert_eq!(snap.world_generation, base_gen + 1);
        assert_eq!(snap.tick, tick_before_rollback);
    }
}
