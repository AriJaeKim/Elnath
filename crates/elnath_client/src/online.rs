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
use elnath_core::{
    DODGE_COST, Item, PositionMm, RegionId, STAMINA_REGEN_PER_TICK, Skill, TICKS_PER_SECOND,
};
use elnath_net::{self as net, OwnerState, Who, ZoneView};
use elnath_sim::{
    ActorAction, MovementTerrain, RegionIntent, WorldClock, combat::CombatActionState,
    fighter::MELEE_INPUT_BUFFER_TICKS,
};
use std::{
    collections::{BTreeMap, VecDeque},
    net::SocketAddrV4,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const JOIN_TIMEOUT: Duration = Duration::from_secs(10);
const IDLE: RegionIntent = RegionIntent::Move([0; 3]);

/// How much later than the newest server state a press may take effect, in
/// ticks. A dodge that could be accepted by then is sent.
const DODGE_LEAD_TICKS: u8 = 6;
/// How far the private fighter view may trail the server, in ticks.
const FIGHTER_VIEW_LAG_TICKS: u8 = 5;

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

/// Why the server would refuse a dodge that reaches it at any time from now to
/// `DODGE_LEAD_TICKS` later, in the order and words of `Simulation::check`.
/// `None` when it could accept one, or when too little is known to say.
///
/// A strike, guard or flinch on show never holds a dodge back. [`ActorAction`]
/// does not say how long it still lasts, and it may end, or come close enough
/// to its end to buffer the press, before the press arrives. Hitstop and strike
/// recovery are not sent at all. The server alone refuses those.
fn dodge_refusal(
    snapshot: &Snapshot,
    ack: Option<&net::OwnerTickAck>,
    terrain: &MovementTerrain,
    walk: [i16; 3],
) -> Option<&'static str> {
    // The walk may end on the way, so the body has to stay in the air with and
    // without it, and one still on the ground can dodge at once.
    let stays_airborne = |step| {
        let mut body = snapshot.owner.body;
        (0..=DODGE_LEAD_TICKS).all(|_| {
            // Only a body in the air moves without walking.
            let airborne = terrain.predict(body, [0; 3]) != body;
            body = terrain.predict(body, step);
            airborne
        })
    };
    if stays_airborne([0; 3]) && stays_airborne(walk) {
        return Some("Dodge needs footing");
    }
    // A stagger and a guard break cannot be dodged out of early.
    let fixed = DODGE_LEAD_TICKS + FIGHTER_VIEW_LAG_TICKS;
    match snapshot.owner.mastery.fighter.action {
        CombatActionState::Staggered { remaining_ticks } if remaining_ticks > fixed => {
            return Some("Staggered");
        }
        CombatActionState::GuardBroken { remaining_ticks } if remaining_ticks > fixed => {
            return Some("Guard broken");
        }
        _ => {}
    }
    // A living world keeps a press made this early and starts it in time.
    let early = DODGE_LEAD_TICKS
        + if snapshot.owner.board.living_rev >= 1 {
            MELEE_INPUT_BUFFER_TICKS
        } else {
            0
        };
    if ack.is_some_and(|ack| ack.dodge_remaining_ticks() > early) {
        return Some("Still dodging");
    }
    ack.filter(|ack| {
        let regen = DODGE_LEAD_TICKS.saturating_sub(ack.stamina_regen_delay());
        ack.stamina() + STAMINA_REGEN_PER_TICK * u16::from(regen) < DODGE_COST
    })
    .map(|_| "Not enough stamina")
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
    // A dodge goes first, as in solo play. One the server is sure to refuse
    // only shows why, because sending it would stop the walk for a round trip.
    let facing = player.map_or(Vec3::Z, |transform| transform.rotation * Vec3::Z);
    let dodge = controls.take_dodge(facing).filter(|_| {
        let walk = match link.sent {
            RegionIntent::Move([x, _, z]) => [x, 0, z],
            _ => [0; 3],
        };
        let ack = link.client.world().resource::<net::Owner>().last_ack;
        // The old region's collision says nothing about this one.
        let refusal = (presentation.region == snapshot.region)
            .then(|| dodge_refusal(&snapshot, ack.as_ref(), &presentation.terrain, walk))
            .flatten();
        if let Some(reason) = refusal {
            conversation.rejection(snapshot.tick, reason);
        }
        refusal.is_none()
    });
    let intent = match dodge {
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
    /// The region's collision, to tell whether a jump is over in time to dodge.
    terrain: MovementTerrain,
    remote: net::RemotePoses,
    /// First `present` after a region transition snaps translation without
    /// recomputing facing from the cross-region local-coordinate wrap.
    pending_snap: bool,
}

impl Presentation {
    pub fn new(region: RegionId, prediction: net::Prediction, terrain: MovementTerrain) -> Self {
        Self {
            region,
            prediction,
            terrain,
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

/// Nor does a shorter step, in metres. Above 333 fps the limit above is less
/// than the 1 mm that positions are rounded to. Walking then turns the player
/// only on frames that move it further than this.
const TURN_MIN_M: f32 = 0.0015;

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
        let turn_min_m = (TURN_MIN_MPS * time.delta_secs()).max(TURN_MIN_M);
        place(&mut player, at, turn_min_m);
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
    use elnath_sim::{ActionKind, Simulation};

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
    fn a_refused_shift_leaves_the_connected_walk_alone() {
        use crate::live::tests::{connect, frame, press};
        let atlas = elnath_sim::Atlas::new(crate::REGION.seed, 1, elnath_worldgen::generate);
        let (mut app, mut server) = connect(atlas.unwrap(), "en-US");
        // Every frame: what was last sent, where the player is on the server,
        // and how many dodges the server started.
        let mut dodging = false;
        let mut run = |app: &mut App, frames: usize| {
            let (mut sent, mut path, mut dodges) = (vec![], vec![], 0);
            for _ in 0..frames {
                frame(app, 17);
                server.update();
                let zone = server.world().resource::<net::ZoneServer>();
                let sim = zone.sim(0).unwrap();
                dodges += usize::from(sim.dodge(0).is_some() && !dodging);
                dodging = sim.dodge(0).is_some();
                path.push(sim.actor(0).unwrap());
                sent.push(app.world().non_send::<Connection>().sent);
            }
            (sent, path, dodges)
        };
        let shift = |app: &mut App| {
            press(app, KeyCode::ShiftLeft);
        };
        let release = |app: &mut App| {
            app.world_mut()
                .resource_mut::<ButtonInput<KeyCode>>()
                .release(KeyCode::ShiftLeft);
        };
        // What the player reads, which a server refusal would also set.
        let said = |app: &mut App, line: &str| crate::live::tests::lines(app).contains(line);
        let walks = |sent: &[RegionIntent]| {
            sent.iter()
                .all(|i| matches!(i, RegionIntent::Move([x, 0, z]) if [*x, *z] != [0; 2]))
        };
        press(&mut app, KeyCode::KeyD);
        assert_eq!(run(&mut app, 20).2, 0);

        // Again while the first dodge still runs.
        shift(&mut app);
        assert_eq!(run(&mut app, 12).2, 1);
        release(&mut app);
        assert!(!said(&mut app, "Still dodging"));
        shift(&mut app);
        let (sent, _, dodges) = run(&mut app, 20);
        release(&mut app);
        assert!(walks(&sent), "{sent:?}");
        assert_eq!(dodges, 0);
        assert!(said(&mut app, "Still dodging"));

        // Two more as soon as they are allowed leave too little stamina.
        for _ in 0..2 {
            run(&mut app, 20);
            shift(&mut app);
            assert_eq!(run(&mut app, 30).2, 1);
            release(&mut app);
        }
        run(&mut app, 16);
        shift(&mut app);
        let (sent, path, dodges) = run(&mut app, 12);
        release(&mut app);
        assert!(walks(&sent), "{sent:?}");
        assert_eq!(dodges, 0);
        assert!(said(&mut app, "Not enough stamina"));
        // The walk went on, without a tick's pause.
        assert!(path.windows(2).all(|step| step[0] != step[1]), "{path:?}");
        // No refusal came from the server.
        assert!(app.world().resource::<Snapshot>().owner.rejected.is_none());
        // Rested, the same key dodges again.
        run(&mut app, 90);
        shift(&mut app);
        assert_eq!(run(&mut app, 12).2, 1);
    }

    /// Each frame: what the client submitted and the player's own action as the
    /// server replicated it.
    fn fight(
        app: &mut App,
        server: &mut App,
        frames: usize,
    ) -> (Vec<RegionIntent>, Vec<ActionKind>) {
        let (mut sent, mut kinds) = (vec![], vec![]);
        for _ in 0..frames {
            let before = app.world().non_send::<Connection>().seq;
            crate::live::tests::frame(app, 17);
            server.update();
            let link = app.world().non_send::<Connection>();
            if link.seq != before {
                sent.push(link.sent);
            }
            let snapshot = app.world().resource::<Snapshot>();
            kinds.extend(snapshot.actions.get(&Who::Actor(0)).map(|a| a.kind));
        }
        (sent, kinds)
    }

    fn release(app: &mut App, key: KeyCode) {
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .release(key);
    }

    fn skills(sent: &[RegionIntent]) -> Vec<RegionIntent> {
        let used = |i: &&RegionIntent| matches!(i, RegionIntent::UseSkill { .. });
        sent.iter().filter(used).copied().collect()
    }

    #[test]
    fn connected_keys_strike_and_guard_through_the_server_once_a_press() {
        use crate::live::tests::{connect, press};
        use elnath_sim::{
            PRIMITIVE_GUARD_STANCE, PRIMITIVE_HEAVY_STRIKE, PRIMITIVE_LIGHT_STRIKE, StrikeWeight,
        };
        for (key, skill, kind) in [
            (
                KeyCode::KeyJ,
                PRIMITIVE_LIGHT_STRIKE,
                ActionKind::Startup(StrikeWeight::Light),
            ),
            (
                KeyCode::KeyN,
                PRIMITIVE_HEAVY_STRIKE,
                ActionKind::Startup(StrikeWeight::Heavy),
            ),
            (KeyCode::KeyH, PRIMITIVE_GUARD_STANCE, ActionKind::Guard),
        ] {
            // Standing, then along a walk that goes on afterwards.
            for walk in [false, true] {
                let (mut app, mut server) = connect(crate::sound::tests::clearing_atlas(), "en-US");
                if walk {
                    press(&mut app, KeyCode::KeyD);
                }
                let (sent, kinds) = fight(&mut app, &mut server, 20);
                assert_eq!(skills(&sent), []);
                assert!(kinds.iter().all(|kind| *kind == ActionKind::Neutral));
                // A strike wakes the Training Spirit, which hits back. The
                // second press waits until the player is free again.
                for again in [false, true] {
                    let case = format!("{key:?} walk {walk} again {again}");
                    let world = app.world_mut();
                    let player = world
                        .query_filtered::<&Transform, With<Player>>()
                        .single(world);
                    let facing = player.unwrap().rotation * Vec3::Z;
                    press(&mut app, key);
                    let (sent, kinds) = fight(&mut app, &mut server, 14);
                    let used = RegionIntent::UseSkill {
                        skill,
                        target: None,
                        aim: crate::practice::permille(facing),
                    };
                    assert_eq!(skills(&sent), [used], "{case}");
                    assert!(kinds.contains(&kind), "{case} {kinds:?}");
                    release(&mut app, key);
                    let mut later = vec![];
                    let free = (0..300).any(|_| {
                        let (sent, kinds) = fight(&mut app, &mut server, 1);
                        later.extend(sent);
                        kinds == [ActionKind::Neutral]
                    });
                    assert!(free, "{case}");
                    later.extend(fight(&mut app, &mut server, 6).0);
                    assert_eq!(skills(&later), [], "{case}");
                    let walked = later
                        .iter()
                        .any(|i| matches!(i, RegionIntent::Move([x, 0, z]) if [*x, *z] != [0; 2]));
                    assert_eq!(walked, walk, "{case}");
                    let owner = &app.world().resource::<Snapshot>().owner;
                    assert!(owner.rejected.is_none(), "{case} {:?}", owner.rejected);
                }
            }
        }
    }

    #[test]
    fn panels_studio_photo_and_the_village_send_no_strike_or_guard() {
        use crate::live::tests::{connect, press};
        use KeyCode::*;
        let silent = |app: &mut App, server: &mut App| {
            for key in [KeyJ, KeyN, KeyH] {
                press(app, key);
                let (sent, kinds) = fight(app, server, 6);
                release(app, key);
                assert_eq!(skills(&sent), [], "{key:?}");
                assert!(kinds.iter().all(|kind| *kind == ActionKind::Neutral));
            }
        };
        let (mut app, mut server) = connect(crate::sound::tests::clearing_atlas(), "en-US");
        crate::framing::register(&mut app);
        fight(&mut app, &mut server, 10);
        for toggle in [KeyP, KeyK, F10] {
            for open in [true, false] {
                press(&mut app, toggle);
                fight(&mut app, &mut server, 2);
                release(&mut app, toggle);
                let owner = app
                    .world()
                    .resource::<crate::live::input_owner::InputOwner>();
                assert_eq!(owner.gameplay(), !open, "{toggle:?}");
                if open {
                    silent(&mut app, &mut server);
                }
            }
        }
        // Nothing pressed meanwhile was kept, and the keys work again.
        let (sent, _) = fight(&mut app, &mut server, 10);
        assert_eq!(skills(&sent), []);
        press(&mut app, KeyJ);
        let (sent, _) = fight(&mut app, &mut server, 10);
        assert_eq!(skills(&sent).len(), 1);

        let atlas = elnath_sim::Atlas::new(crate::REGION.seed, 1, elnath_worldgen::generate);
        let mut atlas = atlas.unwrap();
        atlas.enable_living();
        let (mut app, mut server) = connect(atlas, "en-US");
        fight(&mut app, &mut server, 10);
        silent(&mut app, &mut server);
    }

    #[test]
    fn only_a_dodge_that_is_sure_to_be_refused_is_held_back() {
        use elnath_core::{MAX_STAMINA, STAMINA_REGEN_DELAY_TICKS, Stamina};
        use elnath_sim::Atlas;
        let start = || Atlas::new(crate::REGION.seed, 1, elnath_worldgen::generate).unwrap();
        let base = test_snapshot(crate::REGION, 100, 1, 0);
        let bundle = elnath_worldgen::generate(crate::REGION).unwrap();
        let terrain = MovementTerrain::new(&bundle.region).unwrap();
        let ask = |snapshot: &Snapshot, ack: Option<&net::OwnerTickAck>| {
            dodge_refusal(snapshot, ack, &terrain, [0; 3])
        };
        assert_eq!(ask(&base, None), None);

        // A real dodge, asked about on each of its ticks. What is held back is
        // still refused when it would arrive, in the same words.
        for living in [false, true] {
            let mut atlas = start();
            let mut snapshot = base.clone();
            if living {
                atlas.enable_living();
                snapshot.owner.board.living_rev = atlas.living_rev();
            }
            let dodge = RegionIntent::Dodge([1_000, 0]);
            let mut held = BTreeMap::new();
            for _ in 0..4 {
                while atlas.check(0, dodge).is_err() {
                    atlas.step(&[IDLE]).unwrap();
                }
                atlas.step(&[dodge]).unwrap();
                // Why each tick's press is held back, and whether the server
                // would refuse one that arrives in that tick.
                let (mut local, mut server) = (vec![], vec![]);
                for _ in 0..50 {
                    let sim = atlas.region([0, 0]).unwrap();
                    snapshot.owner.body = sim.actor_body(0).unwrap();
                    let ack = net::OwnerTickAck::new(
                        1,
                        1,
                        0,
                        snapshot.owner.body,
                        sim.stamina(0),
                        sim.dodge(0),
                        0,
                    );
                    local.push(ask(&snapshot, Some(&ack)));
                    server.push(atlas.check(0, dodge).is_err());
                    atlas.step(&[IDLE]).unwrap();
                }
                let reach = usize::from(DODGE_LEAD_TICKS) + 1;
                for (reason, refused) in local.iter().zip(server.windows(reach)) {
                    if let Some(reason) = *reason {
                        *held.entry(reason).or_insert(0) += 1;
                        assert!(refused.iter().all(|r| *r), "{living} {reason}");
                    }
                }
            }
            assert!(held["Still dodging"] > 60, "{held:?}");
            assert!(held["Not enough stamina"] > 10, "{held:?}");
        }

        // In the air until the last ticks before landing.
        let mut atlas = start();
        let mut snapshot = base.clone();
        atlas.step(&[RegionIntent::Move([0, 75, 0])]).unwrap();
        let (mut air, mut held) = (0, 0);
        loop {
            let sim = atlas.region([0, 0]).unwrap();
            snapshot.owner.body = sim.actor_body(0).unwrap();
            if sim.check(0, RegionIntent::Dodge([1_000, 0])).is_ok() {
                break;
            }
            air += 1;
            held += usize::from(ask(&snapshot, None) == Some("Dodge needs footing"));
            atlas.step(&[IDLE]).unwrap();
        }
        assert!(air > 30, "{air}");
        assert!((air - 8..=air - 5).contains(&held), "{held} of {air}");
        assert_eq!(ask(&snapshot, None), None);

        // Stuns count down in the private view.
        for (long, short, reason) in [
            (
                CombatActionState::Staggered {
                    remaining_ticks: 12,
                },
                CombatActionState::Staggered {
                    remaining_ticks: 11,
                },
                "Staggered",
            ),
            (
                CombatActionState::GuardBroken {
                    remaining_ticks: 12,
                },
                CombatActionState::GuardBroken {
                    remaining_ticks: 11,
                },
                "Guard broken",
            ),
        ] {
            let mut snapshot = base.clone();
            snapshot.owner.mastery.fighter.action = long;
            assert_eq!(ask(&snapshot, None), Some(reason));
            snapshot.owner.mastery.fighter.action = short;
            assert_eq!(ask(&snapshot, None), None);
        }

        // Stamina that comes back before the press arrives counts.
        let mut tired = Stamina::default();
        for _ in 0..3 {
            tired.spend(DODGE_COST).unwrap();
        }
        assert_eq!(tired.current(), MAX_STAMINA - 3 * DODGE_COST);
        for _ in 0..STAMINA_REGEN_DELAY_TICKS {
            tired.recover();
        }
        let missing = DODGE_COST - tired.current();
        let ready = missing.div_ceil(STAMINA_REGEN_PER_TICK);
        for tick in 0..=ready {
            let ack = net::OwnerTickAck::new(1, 1, 0, base.owner.body, Some(tired), None, 0);
            let soon = tick + u16::from(DODGE_LEAD_TICKS) >= ready;
            let expected = (!soon).then_some("Not enough stamina");
            assert_eq!(ask(&base, Some(&ack)), expected, "{tick}");
            tired.recover();
        }
    }

    #[test]
    fn a_dodge_pressed_while_guarding_or_flinching_is_sent() {
        use elnath_sim::{ActionTracker, PRIMITIVE_GUARD_STANCE};
        let bundle = elnath_worldgen::generate(crate::REGION).unwrap();
        let terrain = MovementTerrain::new(&bundle.region).unwrap();
        let guard = RegionIntent::UseSkill {
            skill: PRIMITIVE_GUARD_STANCE,
            target: None,
            aim: [1_000, 0],
        };
        let reach = usize::from(DODGE_LEAD_TICKS) + 1;
        // The training spirit is awake and near. The player guards, or stands
        // still until it hits them.
        for (kind, first) in [(ActionKind::Guard, guard), (ActionKind::Flinch, IDLE)] {
            let mut atlas = crate::sound::tests::missed_atlas();
            while atlas.check(0, first).is_err() {
                atlas.step(&[IDLE]).unwrap();
            }
            let mut snapshot = test_snapshot(crate::REGION, 100, 1, 0);
            snapshot.owner.board.living_rev = atlas.living_rev();
            let mut tracker = ActionTracker::default();
            let (mut shown, mut server) = (vec![], vec![]);
            for tick in 0..200 {
                atlas.step(&[if tick == 0 { first } else { IDLE }]).unwrap();
                let sim = atlas.region([0, 0]).unwrap();
                tracker.observe(sim, 0);
                snapshot.action = tracker.view();
                snapshot.owner.body = sim.actor_body(0).unwrap();
                snapshot.owner.mastery.fighter.action = sim.fighter(0).unwrap().action;
                let ack = net::OwnerTickAck::new(
                    1,
                    1,
                    0,
                    snapshot.owner.body,
                    sim.stamina(0),
                    sim.dodge(0),
                    0,
                );
                let held = dodge_refusal(&snapshot, Some(&ack), &terrain, [0; 3]);
                shown.push((snapshot.action.kind, held));
                server.push(atlas.check(0, RegionIntent::Dodge([1_000, 0])).is_ok());
            }
            // Refused now, accepted by the time the press arrives.
            let (mut seen, mut late) = (0, 0);
            for ((shown, held), accepted) in shown.iter().zip(server.windows(reach)) {
                if *shown == kind {
                    assert_eq!(*held, None, "{kind:?}");
                    seen += 1;
                    late += usize::from(!accepted[0] && accepted.contains(&true));
                }
            }
            assert!(seen > 10 && late > 0, "{kind:?} {seen} {late}");
        }
    }

    #[test]
    fn a_dodge_pressed_mid_strike_is_sent() {
        use elnath_core::{
            RulesRegistry,
            skill_forge::{
                Catalyst, Delivery, FollowUp, Footwork, SkillRecipe, Trigger, compile_skill,
            },
        };
        use elnath_sim::StrikeWeight::{Heavy, Light};
        // Pressed on the last startup tick, a dodge may arrive once the
        // recovery of a quick technique already buffers it.
        let quick = Delivery::ALL.into_iter().any(|delivery| {
            let recipe = SkillRecipe::from_slots(
                delivery,
                Footwork::Planted,
                Trigger::Immediate,
                Catalyst::None,
                FollowUp::None,
            );
            compile_skill(&recipe, RulesRegistry::builtin()).is_ok_and(|skill| {
                let locked = skill
                    .dodge_cancel_lock_ticks
                    .saturating_sub(MELEE_INPUT_BUFFER_TICKS);
                1 + skill.active_ticks + locked <= DODGE_LEAD_TICKS
            })
        });
        assert!(quick);
        let bundle = elnath_worldgen::generate(crate::REGION).unwrap();
        let terrain = MovementTerrain::new(&bundle.region).unwrap();
        let mut snapshot = test_snapshot(crate::REGION, 100, 1, 0);
        for living_rev in [0, 1] {
            snapshot.owner.board.living_rev = living_rev;
            for (kind, action) in [
                (ActionKind::Startup(Light), CombatActionState::Startup),
                (ActionKind::Startup(Heavy), CombatActionState::Startup),
                (ActionKind::Active(Light), CombatActionState::Active),
                (ActionKind::Active(Heavy), CombatActionState::Active),
            ] {
                snapshot.action.kind = kind;
                snapshot.owner.mastery.fighter.action = action;
                let held = dodge_refusal(&snapshot, None, &terrain, [0; 3]);
                assert_eq!(held, None, "{kind:?}");
            }
        }
    }

    #[test]
    fn a_dodge_pressed_before_walking_off_a_ledge_is_sent() {
        // Level ground that falls 40 m within one 8 m cell.
        const EDGE_MM: i32 = 32_000;
        let mut region = elnath_worldgen::generate(crate::REGION).unwrap().region;
        region.scatter.clear();
        region.settlement.buildings.clear();
        region.water_mm.fill(None);
        let (side, spacing) = (usize::from(region.side), region.spacing_mm);
        for (i, height) in region.heights_mm.iter_mut().enumerate() {
            let x = (i % side) as i32 * spacing as i32;
            *height = if x <= EDGE_MM { 40_000 } else { 0 };
        }
        let terrain = MovementTerrain::new(&region).unwrap();
        let mut snapshot = test_snapshot(crate::REGION, 100, 1, 0);
        snapshot.owner.body.position = PositionMm([EDGE_MM - 1_000, 40_000, 20_000]);
        let walk = [elnath_sim::MM_PER_TICK as i16, 0, 0];
        let (mut airborne, mut held) = (vec![], vec![]);
        for _ in 0..60 {
            let body = snapshot.owner.body;
            airborne.push(terrain.predict(body, [0; 3]) != body);
            held.push(dodge_refusal(&snapshot, None, &terrain, walk));
            snapshot.owner.body = terrain.predict(body, walk);
        }
        let lead = usize::from(DODGE_LEAD_TICKS);
        let mut leaving = 0;
        for (held, airborne) in held.iter().zip(airborne.windows(lead + 1)) {
            if held.is_some() {
                assert_eq!(*held, Some("Dodge needs footing"));
                assert!(airborne.iter().all(|a| *a));
            }
            leaving += usize::from(!airborne[0] && airborne[lead]);
        }
        assert!(leaving > 0 && held.iter().any(Option::is_some), "{leaving}");
    }

    #[test]
    fn a_rounding_step_never_turns_the_player_at_any_frame_rate() {
        let bundle = elnath_worldgen::generate(crate::REGION).unwrap();
        let snapshot = test_snapshot(crate::REGION, 10, 1, 0);
        let facing = Quat::from_rotation_y(0.3);
        // 1,000, 500 and 60 fps, and whether a 2 mm step turns the player.
        for (micros, turns) in [(1_000, true), (2_000, true), (16_667, false)] {
            let prediction = net::Prediction::new(&bundle.region, &snapshot.owner).unwrap();
            let terrain = MovementTerrain::new(&bundle.region).unwrap();
            let mut presentation = Presentation::new(crate::REGION, prediction, terrain);
            presentation.pending_snap = false;
            let mut time = Time::<()>::default();
            time.advance_by(Duration::from_micros(micros));
            let at = Motion::feet(snapshot.me);
            let mut app = App::new();
            app.insert_resource(time)
                .insert_resource(presentation)
                .insert_resource(snapshot.clone())
                .add_systems(Update, present);
            let pose = Transform::from_translation(at).with_rotation(facing);
            let player = app.world_mut().spawn((Player, pose)).id();
            for (step_m, turned) in [(0.001, false), (0.002, turns), (0.02, true)] {
                // As if the last frame had drawn it `step_m` to one side.
                let mut pose = app.world_mut().get_mut::<Transform>(player).unwrap();
                *pose = Transform::from_translation(at - Vec3::X * step_m).with_rotation(facing);
                app.update();
                let pose = app.world().get::<Transform>(player).unwrap();
                assert_eq!(pose.translation, at);
                assert_eq!(pose.rotation != facing, turned, "{micros} {step_m}");
            }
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
        app.insert_resource(Presentation::new(
            west,
            pred_west,
            MovementTerrain::new(&west_bundle.region).unwrap(),
        ));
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
        *app.world_mut().resource_mut::<Presentation>() = Presentation::new(
            east,
            pred_east,
            MovementTerrain::new(&east_bundle.region).unwrap(),
        );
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
