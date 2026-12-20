//! The authority. Nothing outside this module steps the zone's `Atlas`.
use crate::{
    Key, Ordered, OwnerState, PROTOCOL_ID, Pose, Refusal, Rejection, SeatKey, SeatToken, Submit,
    TICK, Who, ZoneStamp, cell, in_interest, protocol,
};
use bevy_app::{App, FixedUpdate, PostUpdate, PreUpdate, Update};
use bevy_ecs::prelude::*;
use elnath_core::{ItemKind, PositionMm, RegionId};
use elnath_sim::{Atlas, RegionCoord, RegionIntent, Simulation, Task};
use lightyear::netcode::USER_DATA_BYTES;
use lightyear::prelude::server::*;
use lightyear::prelude::*;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::net::SocketAddr;

const IDLE: RegionIntent = RegionIntent::Move([0; 3]);
/// Most recent refusals kept for `ZoneServer::refusals`.
const REFUSAL_LOG_MAX: usize = 64;

/// Every applied frame, run-length encoded as `(ticks, one intent per slot)`.
pub type Frames = Vec<(u32, Vec<RegionIntent>)>;

/// Replay from the same initial atlas (new world or restored checkpoint).
pub fn replay(mut atlas: Atlas, frames: &Frames) -> Result<Atlas, &'static str> {
    for (ticks, inputs) in frames {
        for _ in 0..*ticks {
            atlas.step(inputs)?;
        }
    }
    Ok(atlas)
}

/// One actor slot. A verified seat token names it, or an open token takes the
/// first one no peer has held since startup.
#[derive(Default)]
struct Seat {
    /// The last peer seated here, kept across disconnects.
    owner: Option<PeerId>,
    link: Option<Entity>,
    issued_at: u64,
    body: Option<Entity>,
    hold: Option<Submit>,
    seq: u32,
    rejected: Option<Rejection>,
    sent: Option<OwnerState>,
    view: Option<Address>,
}

impl Seat {
    fn vacate(&mut self, world: &mut World) {
        if let Some(body) = self.body {
            world.despawn(body);
        }
        *self = Self {
            owner: self.owner,
            ..Default::default()
        };
    }

    fn accept_submission(&mut self, mut submit: Submit) {
        if !crate::newer(submit.seq, self.seq) {
            return;
        }
        submit.ticks = submit.ticks.min(crate::MAX_HOLD_TICKS);
        self.seq = submit.seq;
        self.hold = (submit.ticks > 0).then_some(submit);
    }
}

/// On a link the server has looked at: seated, or refused with no seat.
#[derive(Component)]
struct Seated;

// Lightyear 0.31's Bevy server exposes no single-peer disconnect. Silence
// this link until netcode times it out, including reliable retransmissions.
#[derive(Component)]
struct Revoked;

fn discard_inbound(mut links: Query<&mut Link, With<Revoked>>) {
    for mut link in &mut links {
        link.recv.drain();
    }
}

fn discard_outbound(mut links: Query<&mut Link, With<Revoked>>) {
    for mut link in &mut links {
        link.send.drain();
    }
}

/// The cell a replicated body was last filed under. Server only.
#[derive(Component)]
struct InCell(Address);

type Address = (RegionCoord, [i32; 2]);

#[derive(Resource)]
pub struct ZoneServer {
    atlas: Atlas,
    pub(crate) meter: crate::metrics::Meter,
    seats: Vec<Seat>,
    residents: BTreeMap<RegionCoord, Vec<Entity>>,
    stamp: Entity,
    stamped: Option<u64>,
    endpoint: Entity,
    everyone: RoomId,
    rooms: HashMap<Address, RoomId>,
    free_rooms: Vec<RoomId>,
    frames: Frames,
    paused: bool,
    fault: Option<&'static str>,
    seat_key: SeatKey,
    revoked_through: BTreeMap<u64, u64>,
    refusals: VecDeque<(PeerId, Refusal)>,
    refused: u64,
}

impl AsRef<Atlas> for ZoneServer {
    fn as_ref(&self) -> &Atlas {
        &self.atlas
    }
}

impl ZoneServer {
    /// Revoke every open or bound token for this client issued through the
    /// given Unix second, inclusive. Returns true if a live seat was evicted.
    /// Reapply these per-process cutoffs at startup, before the first update.
    pub fn revoke_through(world: &mut World, client_id: u64, issued_at: u64) -> bool {
        world.resource_scope(|world, mut zone: Mut<Self>| {
            let cutoff = zone.revoked_through.entry(client_id).or_default();
            *cutoff = (*cutoff).max(issued_at);
            let through = *cutoff;
            let Some(slot) = zone.slot(PeerId::Netcode(client_id)) else {
                return false;
            };
            let seat = &mut zone.seats[slot];
            let Some(link) = seat.link.filter(|_| seat.issued_at <= through) else {
                return false;
            };
            if let Ok(mut entity) = world.get_entity_mut(link) {
                entity
                    .remove::<(ReplicationSender, Rooms)>()
                    .insert(Revoked);
            }
            seat.vacate(world);
            true
        })
    }

    pub fn atlas(&self) -> &Atlas {
        &self.atlas
    }

    pub fn metrics(&self) -> crate::ServerMetrics {
        self.meter
            .snapshot(self.seats.iter().filter(|s| s.link.is_some()).count())
    }
    /// Read only the simulation where this actor actually stands.
    pub fn sim(&self, slot: usize) -> Option<&Simulation> {
        self.atlas.region(self.atlas.whereabouts(slot)?.0)
    }

    /// The netcode server entity. In-process links attach to it.
    pub fn endpoint(&self) -> Entity {
        self.endpoint
    }
    /// The slot a peer holds, connected or not.
    pub fn slot(&self, peer: PeerId) -> Option<usize> {
        self.seats.iter().position(|seat| seat.owner == Some(peer))
    }
    pub fn connected(&self, slot: usize) -> bool {
        self.seats.get(slot).is_some_and(|seat| seat.link.is_some())
    }
    pub fn frames(&self) -> &Frames {
        &self.frames
    }
    /// Stop or resume stepping. Links, replication and owner state keep flowing.
    pub fn pause(&mut self, paused: bool) {
        self.paused = paused;
    }
    /// Set when the simulation refused a frame. The zone stops stepping.
    pub fn fault(&self) -> Option<&'static str> {
        self.fault
    }
    /// The most recent links refused a seat, oldest first, at most 64.
    pub fn refusals(&self) -> impl ExactSizeIterator<Item = &(PeerId, Refusal)> {
        self.refusals.iter()
    }
    /// Links refused a seat since startup.
    pub fn refused(&self) -> u64 {
        self.refused
    }
    /// The bodies the area-of-interest rule sends to this slot's client.
    pub fn visible_to(&self, slot: usize) -> BTreeMap<Who, PositionMm> {
        let Some((region, position)) = self.atlas.whereabouts(slot) else {
            return BTreeMap::new();
        };
        let from = cell(position);
        let actors = self
            .seats
            .iter()
            .enumerate()
            .filter(|(_, seat)| seat.body.is_some())
            .filter_map(|(i, _)| {
                let (other, at) = self.atlas.whereabouts(i)?;
                (other == region).then_some((Who::Actor(i as u16), at))
            });
        let residents = self
            .sim(slot)
            .unwrap()
            .residents()
            .iter()
            .enumerate()
            .map(|(i, resident)| (Who::Resident(i as u16), resident.position()));
        actors
            .chain(residents)
            .filter(|(_, at)| in_interest(from, cell(*at)))
            .collect()
    }

    fn room(&mut self, world: &mut World, cell: Address) -> RoomId {
        *self.rooms.entry(cell).or_insert_with(|| {
            self.free_rooms
                .pop()
                .unwrap_or_else(|| world.resource_mut::<RoomAllocator>().allocate())
        })
    }

    fn spawn(
        &mut self,
        world: &mut World,
        who: Who,
        region: RegionCoord,
        at: PositionMm,
    ) -> Entity {
        let room = self.room(world, (region, cell(at)));
        world
            .spawn((
                who,
                Pose(at, region),
                InCell((region, cell(at))),
                Rooms::single(room),
                Replicate::to_clients(NetworkTarget::All),
            ))
            .id()
    }

    /// Write a body's pose, and refile it when it crosses a cell boundary.
    fn place(&mut self, world: &mut World, body: Entity, region: RegionCoord, at: PositionMm) {
        if let Some(mut pose) = world.get_mut::<Pose>(body)
            && *pose != Pose(at, region)
        {
            *pose = Pose(at, region);
        }
        let now = (region, cell(at));
        if world.get::<InCell>(body).is_none_or(|was| was.0 != now) {
            let room = self.room(world, now);
            world
                .entity_mut(body)
                .insert((InCell(now), Rooms::single(room)));
        }
    }

    /// Subscribe a link to the cells around its body.
    fn watch(&mut self, world: &mut World, link: Entity, (region, from): Address) {
        let reach = crate::AOI_RADIUS_CELLS;
        let mut rooms = Rooms::single(self.everyone);
        for x in -reach..=reach {
            for z in -reach..=reach {
                rooms.add_room(self.room(world, (region, [from[0] + x, from[1] + z])));
            }
        }
        world.entity_mut(link).insert(rooms);
    }

    /// Seat a newly connected link on the seat its verified token names. A
    /// refused link is marked seen and gets nothing: no body, replication or
    /// owner state. Neither path touches the atlas.
    fn admit(
        &mut self,
        world: &mut World,
        link: Entity,
        peer: PeerId,
        user_data: Option<&[u8; USER_DATA_BYTES]>,
    ) {
        world.entity_mut(link).insert(Seated);
        if let Err(refusal) = self.seat(world, link, peer, user_data) {
            if refusal == Refusal::Revoked {
                world.entity_mut(link).insert(Revoked);
            }
            if self.refusals.len() == REFUSAL_LOG_MAX {
                self.refusals.pop_front();
            }
            self.refusals.push_back((peer, refusal));
            self.refused += 1;
        }
    }

    fn seat(
        &mut self,
        world: &mut World,
        link: Entity,
        peer: PeerId,
        user_data: Option<&[u8; USER_DATA_BYTES]>,
    ) -> Result<usize, Refusal> {
        let PeerId::Netcode(client_id) = peer else {
            return Err(Refusal::WrongClient);
        };
        let token = SeatToken::from_user_data(user_data.ok_or(Refusal::Missing)?)?;
        token.verify(&self.seat_key, client_id, crate::unix_now())?;
        if self
            .revoked_through
            .get(&client_id)
            .is_some_and(|&cutoff| token.issued_at <= cutoff)
        {
            return Err(Refusal::Revoked);
        }
        let slot = match token.seat {
            Some(seat) => usize::from(seat),
            None => self
                .slot(peer)
                .or_else(|| self.seats.iter().position(|seat| seat.owner.is_none()))
                .ok_or(Refusal::ZoneFull)?,
        };
        if self
            .seats
            .get(slot)
            .ok_or(Refusal::NoSuchSeat)?
            .link
            .is_some()
        {
            return Err(Refusal::SeatTaken);
        }
        let (region, at) = self.atlas.whereabouts(slot).ok_or(Refusal::NoSuchSeat)?;
        // One seat per peer: release any other idle seat this peer held.
        for (i, seat) in self.seats.iter_mut().enumerate() {
            if i != slot && seat.owner == Some(peer) && seat.link.is_none() {
                seat.owner = None;
            }
        }
        if self.seats[slot].body.is_none() {
            self.seats[slot].body = Some(self.spawn(world, Who::Actor(slot as u16), region, at));
        }
        world.entity_mut(link).insert(ReplicationSender);
        self.watch(world, link, (region, cell(at)));
        let seat = &mut self.seats[slot];
        *seat = Seat {
            owner: Some(peer),
            link: Some(link),
            issued_at: token.issued_at,
            body: seat.body,
            view: Some((region, cell(at))),
            ..Default::default()
        };
        Ok(slot)
    }

    /// One 60 Hz frame from the held intents. A slot whose intent the
    /// simulation would refuse idles instead and loses the hold.
    fn step(&mut self) {
        let tick = match self
            .atlas
            .tick()
            .checked_add(1)
            .ok_or("Simulation clock exhausted")
        {
            Ok(tick) => tick,
            Err(fault) => {
                self.fault = Some(fault);
                return;
            }
        };
        let atlas = &self.atlas;
        let inputs: Vec<RegionIntent> = self
            .seats
            .iter_mut()
            .enumerate()
            .map(|(slot, seat)| {
                let Some(mut hold) = seat.hold.take() else {
                    return IDLE;
                };
                let sim = atlas.region(atlas.whereabouts(slot).unwrap().0).unwrap();
                if let Err(reason) = sim.check(slot, hold.intent) {
                    seat.rejected = Some(Rejection {
                        seq: hold.seq,
                        tick,
                        reason: reason.to_string(),
                    });
                    return IDLE;
                }
                hold.ticks -= 1;
                seat.hold = (hold.ticks > 0).then_some(hold);
                hold.intent
            })
            .collect();
        let crossings = match self.atlas.step(&inputs) {
            Ok(crossings) => crossings,
            Err(fault) => {
                self.fault = Some(fault);
                return;
            }
        };
        for crossing in crossings {
            if let Err(reason) = crossing.outcome {
                let seat = &mut self.seats[crossing.actor];
                seat.hold = None;
                seat.rejected = Some(Rejection {
                    seq: seat.seq,
                    tick,
                    reason: reason.into(),
                });
            }
        }
        match self.frames.last_mut() {
            Some((ticks, last)) if *last == inputs && *ticks < u32::MAX => *ticks += 1,
            _ => self.frames.push((1, inputs)),
        }
    }

    /// Copy the simulation into the replicated world and the owner channel.
    fn publish(&mut self, world: &mut World) {
        let tick = self.atlas.tick();
        if self.stamped != Some(tick) {
            match self.atlas.digest() {
                Ok(digest) => {
                    world
                        .entity_mut(self.stamp)
                        .insert(ZoneStamp { tick, digest });
                    self.stamped = Some(tick);
                }
                Err(_) => self.fault = Some("Simulation state would not encode"),
            }
        }
        // Lightyear uses u16 room IDs. Recycle only after all links and
        // bodies have left a room, so distant walks cannot exhaust the pool.
        if self.rooms.len() > 4096 && self.free_rooms.is_empty() {
            let used: std::collections::HashSet<_> = world
                .query::<&Rooms>()
                .iter(world)
                .flat_map(Rooms::rooms)
                .collect();
            self.rooms.retain(|_, room| {
                if used.contains(room) {
                    return true;
                }
                self.free_rooms.push(*room);
                false
            });
        }
        // Resident indices are local. Retire bodies when the last actor leaves.
        self.residents.retain(|region, bodies| {
            if self.atlas.status(*region) == Some(elnath_sim::RegionStatus::Active) {
                return true;
            }
            for body in bodies {
                world.despawn(*body);
            }
            false
        });
        let active: std::collections::BTreeSet<_> = (0..self.atlas.actors())
            .map(|i| self.atlas.whereabouts(i).unwrap().0)
            .collect();
        for region in active {
            let count = self.atlas.region(region).unwrap().residents().len();
            for i in 0..count {
                let at = self.atlas.region(region).unwrap().residents()[i].position();
                if let Some(&body) = self.residents.get(&region).and_then(|b| b.get(i)) {
                    self.place(world, body, region, at);
                } else {
                    let body = self.spawn(world, Who::Resident(i as u16), region, at);
                    self.residents.entry(region).or_default().push(body);
                }
            }
        }
        for slot in 0..self.seats.len() {
            let Some((region, at)) = self.atlas.whereabouts(slot) else {
                continue;
            };
            if let Some(body) = self.seats[slot].body {
                self.place(world, body, region, at);
            }
            let Some(link) = self.seats[slot].link else {
                continue;
            };
            if self.seats[slot].view != Some((region, cell(at))) {
                self.watch(world, link, (region, cell(at)));
                self.seats[slot].view = Some((region, cell(at)));
            }
            let sim = self.atlas.region(region).unwrap();
            let seat = &mut self.seats[slot];
            let state = OwnerState {
                slot: slot as u16,
                body: sim.actor_body(slot).unwrap(),
                seq: seat.seq,
                remaining: seat.hold.map_or(0, |hold| hold.ticks),
                region: Some(RegionId {
                    seed: self.atlas.seed(),
                    x: region[0],
                    z: region[1],
                }),
                skills: *sim.skills(slot).unwrap(),
                boosts: sim.boosts(slot).unwrap(),
                commissions: (0..sim.residents().len())
                    .map(|i| sim.commission(i))
                    .collect(),
                material: sim.material(at),
                work_ticks: [Task::Gather, Task::Craft(ItemKind::Pot)]
                    .map(|task| sim.task_ticks(slot, task).unwrap()),
                met: sim
                    .residents()
                    .iter()
                    .enumerate()
                    .filter(|(_, r)| r.routine.people.contains_key(&slot))
                    .map(|(i, _)| i as u16)
                    .collect(),
                inventory: sim.inventory(slot).cloned().unwrap_or_default(),
                task: sim.task(slot),
                rejected: seat.rejected.clone(),
            };
            if seat.sent.as_ref() != Some(&state)
                && let Some(mut sender) = world.get_mut::<MessageSender<OwnerState>>(link)
            {
                sender.send::<Ordered>(state.clone());
                seat.sent = Some(state);
            }
        }
    }
}

/// Every frame: free the seats of dead links, seat new ones and take the
/// latest submission from each. Lightyear clears unread messages each frame.
fn links(world: &mut World) {
    world.resource_scope(|world, mut zone: Mut<ZoneServer>| {
        for seat in &mut zone.seats {
            if seat
                .link
                .is_some_and(|link| world.get::<Connected>(link).is_none())
            {
                seat.vacate(world);
            }
        }
        let mut joining = world.query_filtered::<
            (Entity, &RemoteId, Option<&TokenUserData>),
            (With<ClientOf>, With<Connected>, Without<Seated>),
        >();
        let joining: Vec<(Entity, PeerId, Option<[u8; USER_DATA_BYTES]>)> = joining
            .iter(world)
            .map(|(link, remote, data)| (link, remote.0, data.map(|d| d.0)))
            .collect();
        for (link, peer, data) in joining {
            zone.admit(world, link, peer, data.as_ref());
        }
        for seat in &mut zone.seats {
            let Some(mut inbox) = seat
                .link
                .and_then(|link| world.get_mut::<MessageReceiver<Submit>>(link))
            else {
                continue;
            };
            for submit in inbox.receive() {
                seat.accept_submission(submit);
            }
        }
    });
}

fn tick(world: &mut World) {
    world.resource_scope(|world, mut zone: Mut<ZoneServer>| {
        if !zone.paused && zone.fault.is_none() {
            let start = std::time::Instant::now();
            zone.step();
            zone.publish(world);
            zone.meter.record(start.elapsed());
        } else {
            zone.publish(world);
        }
    });
}

/// A headless zone server around `atlas`, one seat per actor slot. `key` is the
/// netcode key. `seat_key` verifies the `SeatToken` each link must carry. With
/// an address it listens on UDP. Without one it takes in-process links only.
/// Add a runner, or call `finish`, `cleanup` and then `update` by hand.
pub fn server(atlas: Atlas, key: Key, seat_key: SeatKey, listen: Option<SocketAddr>) -> App {
    let mut app = App::new();
    app.add_plugins(bevy_state::app::StatesPlugin)
        .add_plugins(ServerPlugins {
            tick_duration: TICK,
        })
        .add_plugins(RoomPlugin);
    protocol(&mut app);
    let world = app.world_mut();
    let everyone = world.resource_mut::<RoomAllocator>().allocate();
    let mut config = NetcodeConfig::default()
        .with_protocol_id(PROTOCOL_ID)
        .with_key(key);
    config.server_addr_check = listen.is_some();
    let endpoint = world.spawn(NetcodeServer::new(config)).id();
    if let Some(addr) = listen {
        world
            .entity_mut(endpoint)
            .insert((ServerUdpIo, LocalAddr(addr)));
    }
    world.trigger(Start { entity: endpoint });
    let stamp = world
        .spawn((
            Rooms::single(everyone),
            Replicate::to_clients(NetworkTarget::All),
        ))
        .id();
    let seats = (0..atlas.actors()).map(|_| Seat::default()).collect();
    let mut zone = ZoneServer {
        atlas,
        meter: Default::default(),
        seats,
        residents: BTreeMap::new(),
        stamp,
        stamped: None,
        endpoint,
        everyone,
        rooms: HashMap::new(),
        free_rooms: Vec::new(),
        frames: Frames::new(),
        paused: false,
        fault: None,
        seat_key,
        revoked_through: BTreeMap::new(),
        refusals: VecDeque::new(),
        refused: 0,
    };
    zone.publish(world);
    app.insert_resource(zone)
        .add_systems(
            PreUpdate,
            (crate::metrics::inbound, discard_inbound)
                .chain()
                .after(LinkSystems::Receive)
                .before(ConnectionSystems::Receive),
        )
        .add_systems(
            PostUpdate,
            (discard_outbound, crate::metrics::outbound)
                .chain()
                .after(ConnectionSystems::Send)
                .before(LinkSystems::Send),
        )
        .add_systems(Update, links)
        .add_systems(FixedUpdate, tick);
    app
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duplicate_and_stale_submissions_cannot_change_a_hold_or_undo_release() {
        let mut seat = Seat::default();
        let input = |seq, ticks| Submit {
            seq,
            ticks,
            intent: RegionIntent::Gather,
        };
        seat.accept_submission(input(1, u16::MAX));
        assert_eq!(seat.hold.unwrap().ticks, crate::MAX_HOLD_TICKS);
        seat.accept_submission(input(2, 4));
        seat.accept_submission(input(2, 40));
        assert_eq!(seat.hold, Some(input(2, 4)));
        seat.accept_submission(input(1, 0));
        assert_eq!(seat.hold, Some(input(2, 4)));
        seat.accept_submission(input(3, 0));
        seat.accept_submission(input(2, 4));
        assert_eq!((seat.seq, seat.hold), (3, None));
        seat.seq = u32::MAX;
        seat.accept_submission(input(0, 2));
        seat.accept_submission(input(u32::MAX, 0));
        assert_eq!(seat.hold, Some(input(0, 2)));
    }
}
