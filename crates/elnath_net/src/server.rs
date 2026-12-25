//! The authority. Nothing outside this module steps the zone's `Atlas`.
use crate::persistence::{
    Checkpoint, checkpoint_turn, commit_worker::CommitWorker, repair_commits::RepairCommits,
    seat_numbers::SeatNumbers,
};
use crate::{
    CommitStats, Key, Ordered, OwnerState, PROTOCOL_ID, Pose, Refusal, Rejection, RevocationList,
    SeatKey, SeatKeyRing, SeatToken, Submit, TICK, Who, ZoneStamp, cell, in_interest, protocol,
};
use bevy_app::{App, AppExit, FixedUpdate, Last, Update};
use bevy_ecs::prelude::*;
use elnath_core::{Disciplines, Inventory, ItemKind, PositionMm, RegionId, Skills, WorldBundle};
use elnath_sim::{Atlas, Boosts, Commission, RegionCoord, RegionIntent, Simulation, Task};
use elnath_worldgen::Prefetcher;
use lightyear::netcode::USER_DATA_BYTES;
use lightyear::prelude::server::*;
use lightyear::prelude::*;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fmt::Display;
use std::net::SocketAddr;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

/// How long an exiting server waits for the store. Covers one connection
/// attempt and one statement of `PgStore`, 5 s each.
const COMMIT_FLUSH_LIMIT: Duration = Duration::from_secs(10);

/// A connected player this close to a border has the region behind it
/// prefetched. A quarter of a region, or about 7 s at walking speed.
const PREFETCH_HORIZON_MM: i32 = 32_000;
/// Regions requested and not yet drained, per worker: the one it is on and the
/// next. A player who comes nearer waits behind no more than those.
const PREFETCHES_PER_WORKER: usize = 2;

/// Runs kept by `ZoneServer::frames`. Recording stops there, so what is kept
/// always replays from the first tick. One run is one tick when every tick has
/// new input, which is 136 s.
pub const MAX_RECORDED_FRAMES: usize = 8_192;

/// Steady-state cadence in ticks for full-atlas BLAKE3 `ZoneStamp::digest`
/// recomputation on live servers (1 Hz at 60 Hz simulation rate).
pub const DIGEST_CADENCE_TICKS: u64 = elnath_core::TICKS_PER_SECOND as u64;

/// How long a seat taken with an open token stays reserved after its link ends.
/// A seat named by a token stays reserved for its peer.
pub const OPEN_SEAT_HOLD_TICKS: u64 = 60 * elnath_core::TICKS_PER_SECOND as u64;

fn help_line(
    sim: &Simulation,
    actor: usize,
    resident: usize,
    action: RegionIntent,
) -> Option<crate::HelpLine> {
    use crate::HelpLine;
    use elnath_core::Dialogue;
    let witness = || {
        // The same selection `Simulation::reply` worded below.
        u16::try_from(sim.shared_news(resident, actor)?.witness).ok()
    };
    Some(match sim.reply(actor, action)? {
        Dialogue::Offer {
            kind,
            minimum_quality,
        } => HelpLine::Offer(Commission {
            kind,
            minimum_quality,
        }),
        Dialogue::Help { favours } => HelpLine::Favours(favours),
        Dialogue::NewsCraft { maker, quality, .. } => HelpLine::NewsCraft {
            witness: witness()?,
            maker,
            quality,
        },
        Dialogue::NewsHelp { .. } => HelpLine::NewsHelp(witness()?),
        Dialogue::NewsStorm { .. } => HelpLine::NewsStorm(witness()?),
        Dialogue::NewsSupplies { .. } => HelpLine::NewsSupplies(witness()?),
        Dialogue::NewsSpace { .. } => HelpLine::NewsSpace(witness()?),
        _ => return None,
    })
}

const IDLE: RegionIntent = RegionIntent::Move([0; 3]);
/// Most recent entries kept by `ZoneServer::refusals` and `ZoneServer::closures`.
const ADMISSION_LOG_MAX: usize = 64;

/// Append to a bounded log, dropping the oldest entry when it is full.
fn log_recent<T>(log: &mut VecDeque<T>, entry: T) {
    if log.len() == ADMISSION_LOG_MAX {
        log.pop_front();
    }
    log.push_back(entry);
}

/// A seated link the zone closed because its token was revoked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Closure {
    pub slot: u16,
    pub peer: PeerId,
    /// Zone tick at which the link was closed.
    pub tick: u64,
}

/// Applied frames from the first tick, run-length encoded as `(ticks, one intent per slot)`.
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
/// first one no peer holds.
#[derive(Default)]
struct Seat {
    /// The last peer seated here, kept across disconnects. An open claim ends
    /// `OPEN_SEAT_HOLD_TICKS` after its link does.
    owner: Option<PeerId>,
    /// `owner` came with an open token.
    open_claim: bool,
    /// Zone tick at which the owner's link ended.
    disconnected_at: Option<u64>,
    /// Monotonic disconnect order to break same-tick ties while paused.
    disconnected_seq: u64,
    link: Option<Entity>,
    /// The token that seated `link`, checked again when a revocation is added.
    token: Option<SeatToken>,
    /// The token was revoked. `links` closes the link on its next pass.
    revoked: bool,
    body: Option<Body>,
    hold: Option<Submit>,
    /// Newest accepted submission. Kept across disconnects and peers so a
    /// resent submission stays a duplicate. Saved beside the atlas.
    seq: u32,
    /// Newest submission a tick has started or refused. A disconnect never
    /// gives back this number.
    started: u32,
    rejected: Option<Rejection>,
    sent: Option<OwnerState>,
    help: Option<crate::HelpReply>,
    view: Option<Address>,
}

impl Seat {
    fn reject(&mut self, tick: u64, reason: &'static str) {
        self.hold = None;
        self.rejected = Some(Rejection {
            seq: self.seq,
            tick,
            reason: reason.into(),
        });
    }

    fn accept_submission(&mut self, mut submit: Submit) {
        if !crate::newer(submit.seq, self.seq) {
            return;
        }
        submit.ticks = submit.ticks.min(if submit.intent.is_one_shot() {
            1
        } else {
            crate::MAX_HOLD_TICKS
        });
        self.seq = submit.seq;
        self.help = None;
        self.hold = (submit.ticks > 0).then_some(submit);
    }

    /// The numbers that outlive this link and this process. A hold no tick has
    /// started never happened, so its number is given back and the client can
    /// resend it. Only that one number: whatever the hold replaced stays canceled.
    fn numbers(&self) -> SeatNumbers {
        SeatNumbers {
            seq: match self.hold {
                Some(hold) if hold.seq != self.started => hold.seq.wrapping_sub(1),
                _ => self.seq,
            },
            started: self.started,
        }
    }

    /// Bring `sent` up to date in place. Returns it if the client needs it,
    /// which is when it changed or this link has received none.
    fn refresh(
        &mut self,
        atlas: &Atlas,
        sim: &Simulation,
        slot: usize,
        (at_region, at): (RegionCoord, PositionMm),
        orders: &[Option<Commission>],
    ) -> Option<&OwnerState> {
        /// Assign `now` and report whether that changed anything.
        fn set<T: PartialEq>(field: &mut T, now: T) -> bool {
            let changed = *field != now;
            if changed {
                *field = now;
            }
            changed
        }
        let now_region = Some(RegionId {
            seed: atlas.seed(),
            x: at_region[0],
            z: at_region[1],
        });
        let now_body = sim.actor_body(slot).unwrap();
        let now_material = sim.material(at);
        let mut changed = self.sent.is_none();
        let state = self.sent.get_or_insert_with(|| OwnerState {
            slot: slot as u16,
            body: now_body,
            seq: 0,
            remaining: 0,
            region: None,
            inventory: Inventory::default(),
            expedition: None,
            skills: Skills::default(),
            disciplines: Disciplines::default(),
            boosts: Boosts::default(),
            commissions: Vec::new(),
            material: now_material,
            work_ticks: [0; 2],
            met: Vec::new(),
            task: None,
            rejected: None,
            help: None,
        });
        // No `..`, so a new field does not compile until it is kept fresh here.
        let OwnerState {
            slot: sent_slot,
            body,
            seq,
            remaining,
            region,
            inventory,
            expedition,
            skills,
            disciplines,
            boosts,
            commissions,
            material,
            work_ticks,
            met,
            task,
            rejected,
            help,
        } = &mut *state;
        changed |= set(sent_slot, slot as u16);
        changed |= set(body, now_body);
        changed |= set(seq, self.seq);
        changed |= set(remaining, self.hold.map_or(0, |hold| hold.ticks));
        changed |= set(region, now_region);
        changed |= set(expedition, atlas.expedition_pack(slot));
        changed |= set(skills, *sim.skills(slot).unwrap());
        changed |= set(boosts, sim.boosts(slot).unwrap());
        changed |= set(material, now_material);
        changed |= set(
            work_ticks,
            [Task::Gather, Task::Craft(ItemKind::Pot)]
                .map(|task| sim.task_ticks(slot, task).unwrap()),
        );
        changed |= set(task, sim.task(slot));
        changed |= set(help, self.help);
        match sim.disciplines(slot) {
            Some(now) if disciplines != now => {
                disciplines.clone_from(now);
                changed = true;
            }
            Some(_) => {}
            None => changed |= set(disciplines, Disciplines::default()),
        }
        match sim.inventory(slot) {
            Some(now) if inventory != now => {
                inventory.clone_from(now);
                changed = true;
            }
            Some(_) => {}
            None => changed |= set(inventory, Inventory::default()),
        }
        if commissions != orders {
            commissions.clear();
            commissions.extend_from_slice(orders);
            changed = true;
        }
        let now_met = || {
            let residents = sim.residents().iter().zip(0..);
            residents.filter_map(|(r, i)| r.routine.has_met(slot).then_some(i))
        };
        if !met.iter().copied().eq(now_met()) {
            met.clear();
            met.extend(now_met());
            changed = true;
        }
        if *rejected != self.rejected {
            rejected.clone_from(&self.rejected);
            changed = true;
        }
        changed.then_some(&*state)
    }

    /// Take the body out of the world and forget the link.
    fn vacate(&mut self, world: &mut World, tick: u64, seq: u64) {
        if let Some(body) = self.body.take() {
            world.despawn(body.entity);
        }
        self.disconnect(tick, seq);
    }

    /// Give up the reservation. The numbers stay, so a submission to an earlier
    /// occupant remains a duplicate.
    fn release(&mut self) {
        (
            self.owner,
            self.open_claim,
            self.disconnected_at,
            self.disconnected_seq,
        ) = (None, false, None, 0);
    }

    /// Forget a dead link, its hold and its replies.
    fn disconnect(&mut self, tick: u64, seq: u64) {
        self.disconnected_at = self.owner.map(|_| tick);
        self.disconnected_seq = if self.owner.is_some() { seq } else { 0 };
        (self.rejected, self.help) = (None, None);
        self.seq = self.numbers().seq;
        self.hold = None;
        (self.link, self.sent, self.view) = (None, None, None);
        (self.token, self.revoked) = (None, false);
    }
}

/// On a link the server has looked at: seated, or refused with no seat.
#[derive(Component)]
pub(crate) struct Seated;

type Address = (RegionCoord, [i32; 2]);

/// A replicated body and where it was last published. Nothing else writes its
/// `Pose` or `Rooms`, so a body that has not moved needs no world access.
#[derive(Clone, Copy)]
struct Body {
    entity: Entity,
    region: RegionCoord,
    at: PositionMm,
}

/// The Lightyear rooms behind area-of-interest cells.
struct Cells {
    everyone: RoomId,
    rooms: HashMap<Address, RoomId>,
    free_rooms: Vec<RoomId>,
}

impl Cells {
    fn room(&mut self, world: &mut World, cell: Address) -> RoomId {
        *self.rooms.entry(cell).or_insert_with(|| {
            self.free_rooms
                .pop()
                .unwrap_or_else(|| world.resource_mut::<RoomAllocator>().allocate())
        })
    }

    fn spawn(&mut self, world: &mut World, who: Who, region: RegionCoord, at: PositionMm) -> Body {
        let room = self.room(world, (region, cell(at)));
        let entity = world
            .spawn((
                who,
                Pose(at, region),
                Rooms::single(room),
                Replicate::to_clients(NetworkTarget::All),
            ))
            .id();
        Body { entity, region, at }
    }

    /// Write a body's pose if it moved, and refile it when it crosses a cell
    /// boundary.
    fn place(&mut self, world: &mut World, body: &mut Body, region: RegionCoord, at: PositionMm) {
        let was = std::mem::replace(
            body,
            Body {
                region,
                at,
                ..*body
            },
        );
        if (was.region, was.at) == (region, at) {
            return;
        }
        if let Some(mut pose) = world.get_mut::<Pose>(body.entity) {
            *pose = Pose(at, region);
        }
        let now = (region, cell(at));
        if (was.region, cell(was.at)) != now {
            let room = self.room(world, now);
            world.entity_mut(body.entity).insert(Rooms::single(room));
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

    /// Lightyear uses u16 room IDs. Recycle only after all links and bodies
    /// have left a room, so distant walks cannot exhaust the pool.
    fn recycle(&mut self, world: &mut World) {
        if self.rooms.len() <= 4096 || !self.free_rooms.is_empty() {
            return;
        }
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
}

/// Buffers that keep their capacity between ticks. Their contents never carry
/// over.
#[derive(Default)]
struct Scratch {
    inputs: Vec<RegionIntent>,
    active: Vec<RegionCoord>,
    commissions: Vec<Option<Commission>>,
}

#[derive(Resource)]
pub struct ZoneServer {
    atlas: Atlas,
    pub(crate) meter: crate::metrics::Meter,
    seats: Vec<Seat>,
    residents: BTreeMap<RegionCoord, Vec<Body>>,
    stamp: Entity,
    stamped: Option<u64>,
    cached_digest: Option<String>,
    cached_digest_tick: Option<u64>,
    digest_interval: u64,
    digest_dirty: bool,
    digest_computations: u64,
    endpoint: Entity,
    cells: Cells,
    scratch: Scratch,
    frames: Frames,
    record_frames: bool,
    frames_truncated: bool,
    paused: bool,
    fault: Option<&'static str>,
    seat_keys: SeatKeyRing,
    revocations: RevocationList,
    refusals: VecDeque<(PeerId, Refusal)>,
    refused: u64,
    closures: VecDeque<Closure>,
    closed: u64,
    disconnect_seq: u64,
    /// None unless `commit_repairs` was called.
    commits: Option<RepairCommits>,
    /// None unless `prefetch_regions` was called. The lock only makes the
    /// receiver inside shareable. Nothing ever waits for it.
    prefetch: Option<Mutex<Prefetcher>>,
}

impl ZoneServer {
    pub fn atlas(&self) -> &Atlas {
        &self.atlas
    }

    /// What a checkpoint stores for each seat.
    pub(crate) fn seat_numbers(&self) -> Vec<SeatNumbers> {
        self.seats.iter().map(Seat::numbers).collect()
    }

    /// Continue the numbers of a saved zone. Call before any link is seated.
    pub(crate) fn restore_seat_numbers(&mut self, numbers: &[SeatNumbers]) {
        assert_eq!(numbers.len(), self.seats.len(), "one number pair per seat");
        for (seat, saved) in self.seats.iter_mut().zip(numbers) {
            (seat.seq, seat.started) = (saved.seq, saved.started);
        }
    }

    pub fn metrics(&self) -> crate::ServerMetrics {
        let connected = self.seats.iter().filter(|s| s.link.is_some()).count();
        crate::ServerMetrics {
            revoked_connections: self.closed,
            ..self.meter.snapshot(connected)
        }
    }
    /// Read only the simulation where this actor actually stands.
    pub fn sim(&self, slot: usize) -> Option<&Simulation> {
        self.atlas.region(self.atlas.whereabouts(slot)?.0)
    }

    /// The netcode server entity. In-process links attach to it.
    pub fn endpoint(&self) -> Entity {
        self.endpoint
    }
    /// The slot a peer holds, connected or not. A peer can have reserved several
    /// by name: its connected one comes first, then the one it left last.
    pub fn slot(&self, peer: PeerId) -> Option<usize> {
        let seats = self.seats.iter().enumerate();
        seats
            .filter(|(_, seat)| seat.owner == Some(peer))
            .max_by_key(|(_, seat)| {
                (
                    seat.link.is_some(),
                    seat.disconnected_at,
                    seat.disconnected_seq,
                )
            })
            .map(|(slot, _)| slot)
    }
    pub fn connected(&self, slot: usize) -> bool {
        self.seats.get(slot).is_some_and(|seat| seat.link.is_some())
    }
    /// The applied frames, at most `MAX_RECORDED_FRAMES` runs. Together they
    /// replay the zone from its first tick to its last recorded one.
    pub fn frames(&self) -> &Frames {
        &self.frames
    }
    /// The zone ran on after `frames` was full.
    pub fn frames_truncated(&self) -> bool {
        self.frames_truncated
    }
    /// Steady-state `ZoneStamp::digest` cadence in ticks for live servers (1 Hz).
    pub const DIGEST_CADENCE_TICKS: u64 = DIGEST_CADENCE_TICKS;

    /// Configure the `ZoneStamp::digest` recomputation interval in ticks
    /// (`1` = every tick, `Self::DIGEST_CADENCE_TICKS` = 1 Hz).
    pub fn set_digest_interval(&mut self, interval_ticks: u64) {
        self.digest_interval = interval_ticks.max(1);
    }

    /// Current `ZoneStamp::digest` recomputation interval in ticks.
    pub fn digest_interval(&self) -> u64 {
        self.digest_interval
    }

    /// Number of full-atlas BLAKE3 digests computed by `publish` so far.
    pub fn digest_computations(&self) -> u64 {
        self.digest_computations
    }

    /// Free the recorded frames, record no more, and switch `ZoneStamp::digest`
    /// recomputation to the deterministic 1 Hz cadence (`DIGEST_CADENCE_TICKS`).
    /// A live server calls this.
    pub fn stop_recording(&mut self) {
        self.record_frames = false;
        self.frames = Frames::new();
        self.frames_truncated = false;
        self.digest_interval = DIGEST_CADENCE_TICKS;
    }

    fn record_frame(&mut self) {
        if !self.record_frames || self.frames_truncated {
            return;
        }
        let room = self.frames.len() < MAX_RECORDED_FRAMES;
        match self.frames.last_mut() {
            Some((ticks, last)) if *last == self.scratch.inputs && *ticks < u32::MAX => *ticks += 1,
            _ if room => self.frames.push((1, self.scratch.inputs.clone())),
            // A later tick equal to the last run must not extend it.
            _ => self.frames_truncated = true,
        }
    }
    /// Stop or resume stepping. Links, replication and owner state keep flowing.
    pub fn pause(&mut self, paused: bool) {
        if paused && !self.paused && self.cached_digest_tick != Some(self.atlas.tick()) {
            self.digest_dirty = true;
        }
        self.paused = paused;
    }
    /// Set when the simulation refused a frame. The zone stops stepping.
    pub fn fault(&self) -> Option<&'static str> {
        self.fault
    }
    /// Refuse this token from now on. Like the other revocations, it also covers
    /// a link that is already seated: its held intent is dropped at once and the
    /// zone closes it in its next update. The seat stays reserved for its peer.
    pub fn revoke_token(&mut self, token: &SeatToken) -> Result<(), &'static str> {
        self.revocations.revoke_exact(token)?;
        self.mark_revoked();
        Ok(())
    }

    pub fn revoke_client(&mut self, client_id: u64, not_before: u64) -> Result<(), &'static str> {
        self.revocations.set_client_cutoff(client_id, not_before)?;
        self.mark_revoked();
        Ok(())
    }

    pub fn revoke_seat(&mut self, seat: u16, not_before: u64) -> Result<(), &'static str> {
        self.revocations.set_seat_cutoff(seat, not_before)?;
        self.mark_revoked();
        Ok(())
    }

    /// Add a loaded policy. Existing entries are kept or raised, never removed.
    /// Returns how many entries changed, or refuses the whole list if full.
    pub fn merge_revocations(&mut self, list: &RevocationList) -> Result<usize, &'static str> {
        let changed = self.revocations.merge(list)?;
        if changed > 0 {
            self.mark_revoked();
        }
        Ok(changed)
    }

    /// Flag every seated link the policy now refuses and drop its hold, so no
    /// tick can run another intent for it. Called only when the policy grows.
    fn mark_revoked(&mut self) {
        for (slot, seat) in self.seats.iter_mut().enumerate() {
            let Some(token) = &seat.token else {
                continue;
            };
            if self.revocations.check_seated(slot as u16, token).is_err() {
                seat.revoked = true;
                seat.hold = None;
            }
        }
    }

    /// Close the links `mark_revoked` flagged. Lightyear 0.31 has no call to
    /// disconnect one netcode client, so this removes the link the same way its
    /// own timeout does. The client gets no notice and finds out through its
    /// netcode timeout. Netcode drops what it still sends.
    fn close_revoked(&mut self, world: &mut World) {
        let tick = self.atlas.tick();
        for (slot, seat) in self.seats.iter_mut().enumerate() {
            if !seat.revoked {
                continue;
            }
            if let Some(link) = seat.link
                && let Ok(mut link) = world.get_entity_mut(link)
            {
                link.insert(Disconnected {
                    reason: DisconnectedReason::UserRequested(Some(Refusal::Revoked.to_string())),
                });
                link.despawn();
            }
            self.disconnect_seq = self.disconnect_seq.wrapping_add(1);
            let seq = self.disconnect_seq;
            seat.vacate(world, tick, seq);
            if let Some(peer) = seat.owner {
                let slot = slot as u16;
                log_recent(&mut self.closures, Closure { slot, peer, tick });
                self.closed += 1;
            }
        }
    }

    pub fn prune_expired_revocations(&mut self) {
        self.revocations.prune_expired(crate::unix_now());
    }

    pub fn rotate_seat_key(&mut self, new_primary: SeatKey, retain_previous: bool) {
        self.seat_keys.rotate(new_primary, retain_previous);
    }

    pub fn retire_previous_seat_keys(&mut self) {
        self.seat_keys.retire_previous();
    }

    /// The most recent links refused a seat, oldest first, at most 64.
    pub fn refusals(&self) -> impl ExactSizeIterator<Item = &(PeerId, Refusal)> {
        self.refusals.iter()
    }
    /// Links refused a seat since startup.
    pub fn refused(&self) -> u64 {
        self.refused
    }
    /// The most recent seated links closed by a revocation, oldest first, at
    /// most 64.
    pub fn closures(&self) -> impl ExactSizeIterator<Item = &Closure> {
        self.closures.iter()
    }
    /// Seated links closed by a revocation since startup.
    pub fn closed(&self) -> u64 {
        self.closed
    }
    /// None unless `commit_repairs` was called.
    pub fn commit_stats(&self) -> Option<CommitStats> {
        self.commits.as_ref().map(RepairCommits::stats)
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
            log_recent(&mut self.refusals, (peer, refusal));
            self.refused += 1;
        }
    }

    /// Free the seats whose open claim has run out.
    fn expire_open_claims(&mut self) {
        let now = self.atlas.tick();
        for seat in &mut self.seats {
            let ended = seat
                .disconnected_at
                .is_some_and(|at| now.saturating_sub(at) >= OPEN_SEAT_HOLD_TICKS);
            if seat.open_claim && ended {
                seat.release();
            }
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
        let (token, client_rules_digest) =
            SeatToken::from_user_data_with_rules(user_data.ok_or(Refusal::Missing)?)?;
        SeatKeyRing::verify(&self.seat_keys, &token, client_id, crate::unix_now())?;
        self.revocations.check_token(&token)?;
        if client_rules_digest != self.atlas.rules_digest() {
            return Err(Refusal::RulesDigestMismatch);
        }
        let slot = match token.seat {
            Some(seat) => usize::from(seat),
            None => self
                .slot(peer)
                .or_else(|| self.seats.iter().position(|seat| seat.owner.is_none()))
                .ok_or(Refusal::ZoneFull)?,
        };
        if token.seat.is_none() {
            self.revocations.check_seat(slot as u16, token.issued_at)?;
        }
        if self
            .seats
            .get(slot)
            .ok_or(Refusal::NoSuchSeat)?
            .link
            .is_some()
        {
            return Err(Refusal::SeatTaken);
        }
        // One live seat per peer: a live one elsewhere refuses this link, and an
        // idle open claim is released below. An idle named seat stays reserved,
        // or an open token could take its saved actor and pack.
        let elsewhere = |i: usize, seat: &Seat| i != slot && seat.owner == Some(peer);
        if self
            .seats
            .iter()
            .enumerate()
            .any(|(i, seat)| elsewhere(i, seat) && seat.link.is_some())
        {
            return Err(Refusal::SeatTaken);
        }
        let (region, at) = self.atlas.whereabouts(slot).ok_or(Refusal::NoSuchSeat)?;
        for (i, seat) in self.seats.iter_mut().enumerate() {
            if elsewhere(i, seat) && seat.open_claim {
                seat.release();
            }
        }
        if self.seats[slot].body.is_none() {
            self.seats[slot].body =
                Some(self.cells.spawn(world, Who::Actor(slot as u16), region, at));
        }
        world.entity_mut(link).insert(ReplicationSender);
        self.cells.watch(world, link, (region, cell(at)));
        // A peer that once named this seat keeps it for good.
        let seat = &mut self.seats[slot];
        let named = seat.owner == Some(peer) && !seat.open_claim;
        let open_claim = token.seat.is_none() && !named;
        *seat = Seat {
            owner: Some(peer),
            open_claim,
            link: Some(link),
            token: Some(token),
            body: seat.body,
            view: Some((region, cell(at))),
            seq: seat.seq,
            started: seat.started,
            ..Default::default()
        };
        Ok(slot)
    }

    /// Stage the regions the workers have finished and ask for those connected
    /// players approach now. Never waits. A player without a link stands still,
    /// so its neighbours are left out.
    fn prefetch(&mut self) {
        let Some(prefetch) = &mut self.prefetch else {
            return;
        };
        let prefetch = prefetch.get_mut().unwrap_or_else(PoisonError::into_inner);
        let seats = self.seats.iter().enumerate();
        let players = seats.filter_map(|(slot, seat)| seat.link.map(|_| slot));
        let ready = prefetch.drain();
        self.atlas
            .stage_ready_for(ready, players.clone(), PREFETCH_HORIZON_MM);
        let plan = self.atlas.prefetch_plan_for(players, PREFETCH_HORIZON_MM);
        prefetch.request(&plan.wanted, plan.free);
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
        let inputs = &mut self.scratch.inputs;
        inputs.clear();
        inputs.extend(self.seats.iter_mut().enumerate().map(|(slot, seat)| {
            let Some(mut hold) = seat.hold.take() else {
                return IDLE;
            };
            seat.started = hold.seq;
            if let Err(reason) = atlas.check(slot, hold.intent) {
                seat.help = None;
                seat.reject(tick, reason);
                return IDLE;
            }
            hold.ticks -= 1;
            seat.hold = (hold.ticks > 0).then_some(hold);
            hold.intent
        }));
        let crossings = match self.atlas.step_with_replies(inputs, |slot, outcome| {
            if let Err(reason) = outcome {
                self.seats[slot].reject(tick, reason);
            }
        }) {
            Ok(crossings) => crossings,
            Err(fault) => {
                self.fault = Some(fault);
                return;
            }
        };
        for crossing in crossings {
            match crossing.outcome {
                Ok(()) => self.digest_dirty = true,
                Err(reason) => self.seats[crossing.actor].reject(tick, reason),
            }
        }
        for (actor, &action) in self.scratch.inputs.iter().enumerate() {
            if let RegionIntent::Help(id) = action {
                self.seats[actor].help = self.sim(actor).and_then(|sim| {
                    let resident = sim.slot(id)?;
                    let line = help_line(sim, actor, resident, action)?;
                    Some(crate::HelpReply {
                        resident: resident.try_into().ok()?,
                        line,
                    })
                });
            }
        }
        self.record_frame();
        self.expire_open_claims();
    }

    /// Copy the simulation into the replicated world and the owner channel.
    fn publish(&mut self, world: &mut World) {
        let tick = self.atlas.tick();
        let needs_recompute = self.cached_digest.is_none()
            || self.digest_dirty
            || tick == 0
            || tick.is_multiple_of(self.digest_interval);
        let refresh_digest = needs_recompute && self.cached_digest_tick != Some(tick);
        if self.stamped != Some(tick) || refresh_digest {
            let digest = if refresh_digest {
                match self.atlas.digest() {
                    Ok(digest) => {
                        self.cached_digest = Some(digest.clone());
                        self.cached_digest_tick = Some(tick);
                        self.digest_computations = self.digest_computations.saturating_add(1);
                        self.digest_dirty = false;
                        Some(digest)
                    }
                    Err(_) => {
                        self.fault = Some("Simulation state would not encode");
                        None
                    }
                }
            } else {
                self.digest_dirty = false;
                self.cached_digest.clone()
            };
            if let Some(digest) = digest {
                world.entity_mut(self.stamp).insert(ZoneStamp {
                    tick,
                    digest,
                    bridge: self.atlas.bridge(),
                    rules_digest: self.atlas.rules_digest(),
                });
                self.stamped = Some(tick);
            }
        }
        let Self {
            atlas,
            seats,
            residents,
            cells,
            scratch,
            ..
        } = self;
        cells.recycle(world);
        // Resident indices are local. Retire bodies when the last actor leaves.
        residents.retain(|region, bodies| {
            if atlas.status(*region) == Some(elnath_sim::RegionStatus::Active) {
                return true;
            }
            for body in bodies {
                world.despawn(body.entity);
            }
            false
        });
        // Ascending, so rooms and bodies are allocated in a fixed order.
        scratch.active.clear();
        scratch
            .active
            .extend((0..atlas.actors()).map(|i| atlas.whereabouts(i).unwrap().0));
        scratch.active.sort_unstable();
        scratch.active.dedup();
        for &region in &scratch.active {
            let bodies = residents.entry(region).or_default();
            for (i, resident) in atlas.region(region).unwrap().residents().iter().enumerate() {
                let at = resident.position();
                match bodies.get_mut(i) {
                    Some(body) => cells.place(world, body, region, at),
                    None => {
                        bodies.push(cells.spawn(world, Who::Resident(i as u16), region, at));
                    }
                }
            }
        }
        // The orders are public, so every seat in a region receives the same ones.
        let mut listed = None;
        for (slot, seat) in seats.iter_mut().enumerate() {
            let Some((region, at)) = atlas.whereabouts(slot) else {
                continue;
            };
            if let Some(body) = &mut seat.body {
                cells.place(world, body, region, at);
            }
            let Some(link) = seat.link else {
                continue;
            };
            let view = Some((region, cell(at)));
            if seat.view != view {
                cells.watch(world, link, (region, cell(at)));
                seat.view = view;
            }
            // Without a sender nothing is sent, so nothing may count as sent.
            let Some(mut sender) = world.get_mut::<MessageSender<OwnerState>>(link) else {
                continue;
            };
            let sim = atlas.region(region).unwrap();
            if listed != Some(region) {
                listed = Some(region);
                scratch.commissions.clear();
                scratch
                    .commissions
                    .extend((0..sim.residents().len()).map(|i| sim.commission(i)));
            }
            if let Some(state) = seat.refresh(atlas, sim, slot, (region, at), &scratch.commissions)
            {
                sender.send::<Ordered>(state.clone());
            }
        }
    }
}

type Joining = (Entity, &'static RemoteId, Option<&'static TokenUserData>);
type Unseen = (With<ClientOf>, With<Connected>, Without<Seated>);

/// Every frame: free the seats of dead links, close revoked ones, seat new ones
/// and take the latest submission from each. Lightyear clears unread messages
/// each frame, so what a revoked link sent is never read.
pub(crate) fn links(world: &mut World, joining: &mut QueryState<Joining, Unseen>) {
    world.resource_scope(|world, mut zone: Mut<ZoneServer>| {
        let tick = zone.atlas.tick();
        let ZoneServer {
            seats,
            disconnect_seq,
            ..
        } = &mut *zone;
        for seat in seats {
            if seat
                .link
                .is_some_and(|link| world.get::<Connected>(link).is_none())
            {
                *disconnect_seq = disconnect_seq.wrapping_add(1);
                seat.vacate(world, tick, *disconnect_seq);
            }
        }
        zone.close_revoked(world);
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
        let start = std::time::Instant::now();
        if let Some(commits) = &mut zone.commits {
            commits.poll();
        }
        if zone.fault.is_none() {
            zone.prefetch();
        }
        if !zone.paused && zone.fault.is_none() {
            let before = zone.atlas.expedition_revision();
            zone.step();
            if before != zone.atlas.expedition_revision() {
                if let Err(error) = checkpoint_turn(world, &zone) {
                    eprintln!("Could not save expedition: {error}");
                    zone.fault = Some("Expedition checkpoint failed");
                    world.write_message(AppExit::error());
                    return;
                }
                zone.digest_dirty = true;
                let ZoneServer { atlas, commits, .. } = &mut *zone;
                if let Some(commits) = commits {
                    commits.note(atlas);
                }
            }
            zone.publish(world);
            zone.meter.record(start.elapsed());
        } else if zone.fault.is_none() {
            zone.publish(world);
        }
    });
}

/// Record the zone's repair in the worker's store, starting with one that the
/// restored atlas already holds. Prints the counts when they change. On exit it
/// waits up to `COMMIT_FLUSH_LIMIT` for the store, after the atlas is saved.
pub fn commit_repairs(app: &mut App, worker: CommitWorker) {
    let mut zone = app.world_mut().resource_mut::<ZoneServer>();
    let mut commits = RepairCommits::new(worker);
    commits.note(&zone.atlas);
    zone.commits = Some(commits);
    app.add_systems(Last, report_commits.after(Checkpoint));
}

/// Generate the regions connected players approach on `workers` threads, ahead
/// of their crossings. Without this, or when a region is not ready in time, the
/// crossing generates it inside the tick. The world, its saves, its digests and
/// what clients receive are the same either way.
///
/// `generate` must return the same regions as the atlas's `source`. Dropping the
/// zone waits for no worker. Each ends after the region it is on.
pub fn prefetch_regions<E: Display>(
    app: &mut App,
    workers: usize,
    generate: impl Fn(RegionId) -> Result<WorldBundle, E> + Send + Sync + 'static,
) {
    let prefetcher = Prefetcher::new(workers, PREFETCHES_PER_WORKER * workers, generate);
    app.world_mut().resource_mut::<ZoneServer>().prefetch = Some(Mutex::new(prefetcher));
}

fn report_commits(
    mut zone: ResMut<ZoneServer>,
    exits: Res<Messages<AppExit>>,
    mut reported: Local<CommitStats>,
) {
    let Some(commits) = &mut zone.commits else {
        return;
    };
    if !exits.is_empty() {
        commits.shutdown(COMMIT_FLUSH_LIMIT);
    }
    let stats = commits.stats();
    if stats != *reported {
        println!("{stats}");
        *reported = stats;
    }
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
        cached_digest: None,
        cached_digest_tick: None,
        digest_interval: 1,
        digest_dirty: false,
        digest_computations: 0,
        endpoint,
        cells: Cells {
            everyone,
            rooms: HashMap::new(),
            free_rooms: Vec::new(),
        },
        scratch: Scratch::default(),
        frames: Frames::new(),
        record_frames: true,
        frames_truncated: false,
        paused: false,
        fault: None,
        seat_keys: SeatKeyRing::new(seat_key),
        revocations: RevocationList::default(),
        refusals: VecDeque::new(),
        refused: 0,
        closures: VecDeque::new(),
        closed: 0,
        disconnect_seq: 0,
        commits: None,
        prefetch: None,
    };
    zone.publish(world);
    crate::metrics::register(&mut app);
    app.insert_resource(zone)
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

    #[test]
    fn disconnect_gives_back_only_a_hold_no_tick_has_started() {
        let input = |seq, ticks| Submit {
            seq,
            ticks,
            intent: RegionIntent::Gather,
        };
        let mut seat = Seat::default();
        // Started, with ticks left to run.
        seat.accept_submission(input(1, 9));
        seat.started = 1;
        seat.disconnect(0, 1);
        assert_eq!((seat.seq, seat.hold), (1, None));
        // Accepted, but the link died before a tick.
        seat.accept_submission(input(2, 9));
        seat.disconnect(0, 2);
        assert_eq!((seat.seq, seat.hold), (1, None));
        seat.accept_submission(input(2, 9));
        assert_eq!(seat.hold, Some(input(2, 9)));
        // A release has nothing left to start.
        seat.accept_submission(input(3, 0));
        seat.disconnect(0, 3);
        assert_eq!((seat.seq, seat.hold), (3, None));
        // Giving back a later hold does not give back what a release canceled.
        seat.accept_submission(input(4, 9));
        seat.accept_submission(input(5, 0));
        seat.accept_submission(input(6, 9));
        seat.disconnect(0, 4);
        assert_eq!((seat.seq, seat.hold), (5, None));
        seat.accept_submission(input(4, 9));
        assert_eq!((seat.seq, seat.hold), (5, None));
        // Nor what the hold itself replaced before a tick.
        seat.accept_submission(input(6, 9));
        seat.accept_submission(input(7, 9));
        seat.disconnect(0, 5);
        assert_eq!((seat.seq, seat.hold), (6, None));
        seat.accept_submission(input(6, 9));
        assert_eq!((seat.seq, seat.hold), (6, None));
        seat.accept_submission(input(7, 9));
        assert_eq!(seat.hold, Some(input(7, 9)));
        // The number before zero is the largest one.
        (seat.seq, seat.started, seat.hold) = (u32::MAX, u32::MAX - 1, None);
        seat.accept_submission(input(0, 9));
        seat.disconnect(0, 6);
        assert_eq!((seat.seq, seat.hold), (u32::MAX, None));
    }

    const TEST_KEYS: (Key, SeatKey) = ([7; 32], [9; 32]);

    fn zone(actors: usize) -> (App, ZoneServer) {
        zone_of(Atlas::new(42, actors, elnath_worldgen::generate).unwrap())
    }

    fn zone_of(atlas: Atlas) -> (App, ZoneServer) {
        let mut app = server(atlas, TEST_KEYS.0, TEST_KEYS.1, None);
        let zone = app.world_mut().remove_resource::<ZoneServer>().unwrap();
        (app, zone)
    }

    /// One tick in which every tick's input differs from the one before.
    fn walk(zone: &mut ZoneServer) {
        let step = if zone.atlas.tick().is_multiple_of(2) {
            75
        } else {
            -75
        };
        zone.seats[0].hold = Some(Submit {
            seq: 1,
            ticks: 1,
            intent: RegionIntent::Move([step, 0, 0]),
        });
        zone.step();
        assert_eq!(zone.fault, None);
    }

    /// Generated ground with nobody living on it, so ticks are cheap.
    fn empty_land(id: RegionId) -> Result<WorldBundle, &'static str> {
        let bundle = elnath_worldgen::generate(id).map_err(|_| "no terrain")?;
        let mut region = bundle.region;
        region.settlement.buildings.clear();
        WorldBundle::new(region).map_err(|_| "invalid land")
    }

    #[test]
    fn frames_stay_bounded_over_20000_ticks_and_replay_what_they_kept() {
        const TICKS: u64 = 20_480;
        let (_app, mut zone) = zone_of(Atlas::new(42, 1, empty_land).unwrap());
        let start = zone.atlas.tick();
        let mut at_cap = None;
        for tick in 1..=TICKS {
            walk(&mut zone);
            assert!(zone.frames.len() <= MAX_RECORDED_FRAMES);
            if tick == MAX_RECORDED_FRAMES as u64 {
                assert!(!zone.frames_truncated());
                at_cap = Some(zone.atlas.digest().unwrap());
            }
        }
        assert_eq!(zone.atlas.tick(), start + TICKS);
        assert_eq!(zone.frames().len(), MAX_RECORDED_FRAMES);
        assert!(zone.frames_truncated());
        // Half of the later ticks repeat the last run. None of them extended it.
        assert_eq!(zone.frames().last().unwrap().0, 1);
        let initial = Atlas::new(42, 1, empty_land).unwrap();
        let replayed = replay(initial, zone.frames()).unwrap();
        assert_eq!(replayed.tick(), start + MAX_RECORDED_FRAMES as u64);
        assert_eq!(Some(replayed.digest().unwrap()), at_cap);

        // A live server frees the buffer and never fills it again.
        zone.stop_recording();
        for _ in 0..100 {
            walk(&mut zone);
        }
        assert_eq!(zone.frames.capacity(), 0);
        assert!(!zone.frames_truncated());
    }

    #[test]
    fn a_peer_with_a_live_seat_cannot_take_a_second_one() {
        let (mut app, mut zone) = zone(2);
        let world = app.world_mut();
        let link = world.spawn_empty().id();
        let peer = PeerId::Netcode(5);
        let now = crate::unix_now();
        let token = SeatToken::issue(&TEST_KEYS.1, Some(1), 5, now, 60)
            .unwrap()
            .user_data();
        (zone.seats[0].owner, zone.seats[0].link) = (Some(peer), Some(link));
        zone.seats[0].open_claim = true;
        let rival = world.spawn_empty().id();
        assert_eq!(
            zone.seat(world, rival, peer, Some(&token)),
            Err(Refusal::SeatTaken)
        );
        assert_eq!(zone.seats[0].link, Some(link));
        assert_eq!(zone.seats[1].owner, None);
        // Once that link is gone, the named seat replaces the open claim.
        zone.seats[0].vacate(world, 0, 1);
        assert_eq!(zone.seat(world, rival, peer, Some(&token)), Ok(1));
        assert_eq!(
            (zone.seats[0].owner, zone.seats[0].open_claim),
            (None, false)
        );
        assert_eq!(zone.slot(peer), Some(1));
        assert!(!zone.seats[1].open_claim);
    }

    #[test]
    fn a_peer_that_moves_between_named_seats_keeps_the_first_from_open_tokens() {
        let (mut app, mut zone) = zone(3);
        let world = app.world_mut();
        let now = crate::unix_now();
        let mut join = |zone: &mut ZoneServer, named, id| {
            let token = SeatToken::issue(&TEST_KEYS.1, named, id, now, 60)
                .unwrap()
                .user_data();
            let link = world.spawn_empty().id();
            zone.seat(world, link, PeerId::Netcode(id), Some(&token))
        };
        let mover = PeerId::Netcode(5);
        assert_eq!(join(&mut zone, Some(0), 5), Ok(0));
        zone.seats[0].disconnect(1, 1);
        assert_eq!(join(&mut zone, Some(1), 5), Ok(1));
        assert_eq!(
            (zone.seats[0].owner, zone.seats[0].open_claim),
            (Some(mover), false)
        );
        // The connected seat is the one the peer holds.
        assert_eq!(zone.slot(mover), Some(1));

        // Unrelated open tokens get the seat nobody named, then none.
        assert_eq!(join(&mut zone, None, 6), Ok(2));
        assert_eq!(join(&mut zone, None, 7), Err(Refusal::ZoneFull));
        assert_eq!(zone.seats[0].owner, Some(mover));

        // An open token returns the peer to the seat it left last, and seat 0
        // still answers to its name.
        zone.seats[1].disconnect(2, 2);
        assert_eq!(join(&mut zone, None, 5), Ok(1));
        assert!(!zone.seats[1].open_claim);
        zone.seats[1].disconnect(3, 3);
        assert_eq!(join(&mut zone, Some(0), 5), Ok(0));
        assert_eq!(zone.seats[1].owner, Some(mover));
        assert_eq!(join(&mut zone, None, 7), Err(Refusal::ZoneFull));
        // Same-tick disconnects while paused still return the seat left last,
        // even when its slot index is lower.
        zone.seats[0].disconnect(3, 4);
        assert_eq!(zone.slot(mover), Some(0));
        assert_eq!(join(&mut zone, None, 5), Ok(0));
    }

    /// The state as it was built from nothing before `refresh` existed.
    fn built(seat: &Seat, atlas: &Atlas, slot: usize) -> OwnerState {
        let (region, at) = atlas.whereabouts(slot).unwrap();
        let sim = atlas.region(region).unwrap();
        OwnerState {
            slot: slot as u16,
            body: sim.actor_body(slot).unwrap(),
            seq: seat.seq,
            remaining: seat.hold.map_or(0, |hold| hold.ticks),
            region: Some(RegionId {
                seed: atlas.seed(),
                x: region[0],
                z: region[1],
            }),
            skills: *sim.skills(slot).unwrap(),
            disciplines: sim.disciplines(slot).cloned().unwrap_or_default(),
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
                .filter(|(_, r)| r.routine.has_met(slot))
                .map(|(i, _)| i as u16)
                .collect(),
            expedition: atlas.expedition_pack(slot),
            inventory: sim.inventory(slot).cloned().unwrap_or_default(),
            task: sim.task(slot),
            rejected: seat.rejected.clone(),
            help: seat.help,
        }
    }

    #[test]
    fn refreshed_state_equals_a_built_one_and_is_sent_only_when_it_changed() {
        let mut atlas = Atlas::new(42, 2, elnath_worldgen::generate).unwrap();
        let mut seats = [Seat::default(), Seat::default()];
        let mut sent = [0; 2];
        for tick in 0..900u32 {
            let work = match tick / 100 % 3 {
                0 => RegionIntent::Gather,
                1 => IDLE,
                _ => RegionIntent::Move([75, 0, 0]),
            };
            let inputs = [work, IDLE].map(|i| if atlas.check(0, i).is_ok() { i } else { IDLE });
            atlas.step(&inputs).unwrap();
            for (slot, seat) in seats.iter_mut().enumerate() {
                match tick % 90 {
                    10 => seat.accept_submission(Submit {
                        seq: seat.seq + 1,
                        ticks: 9,
                        intent: work,
                    }),
                    20 => seat.reject(tick.into(), "Inventory full"),
                    30 => seat.rejected = None,
                    _ => {}
                }
                let now = built(seat, &atlas, slot);
                if tick % 50 == 7 {
                    // Another slot's state with odd lists, as if far out of date.
                    seat.sent = Some(OwnerState {
                        slot: 9,
                        seq: !now.seq,
                        region: None,
                        commissions: vec![None; 40],
                        met: vec![7; 40],
                        rejected: Some(Rejection {
                            seq: 1,
                            tick: 1,
                            reason: "old".into(),
                        }),
                        work_ticks: [1, 2],
                        ..built(&Seat::default(), &atlas, 1 - slot)
                    });
                }
                let changed = seat.sent.as_ref() != Some(&now);
                let whereabouts = atlas.whereabouts(slot).unwrap();
                let sim = atlas.region(whereabouts.0).unwrap();
                let orders = now.commissions.clone();
                let state = seat.refresh(&atlas, sim, slot, whereabouts, &orders);
                assert_eq!(state, changed.then_some(&now), "tick {tick}");
                sent[slot] += usize::from(changed);
                assert_eq!(seat.sent.as_ref(), Some(&now));
            }
        }
        // Both answers were exercised.
        assert!(sent.iter().all(|&n| n > 18), "{sent:?}");
        assert!(sent[1] < 900, "{sent:?}");
    }

    #[test]
    fn mismatched_rules_digest_in_handshake_is_refused_before_seating() {
        let (mut app, mut zone) = zone(2);
        let world = app.world_mut();
        let link = world.spawn_empty().id();
        let peer = PeerId::Netcode(11);
        let now = crate::unix_now();
        let token = SeatToken::issue(&TEST_KEYS.1, Some(0), 11, now, 60).unwrap();
        let mut wrong_digest = zone.atlas().rules_digest();
        wrong_digest[0] ^= 0x01;
        let bad_user_data = token.user_data_with_rules(wrong_digest);
        let before = zone.atlas().digest().unwrap();

        assert_eq!(
            zone.seat(world, link, peer, Some(&bad_user_data)),
            Err(Refusal::RulesDigestMismatch)
        );
        assert_eq!(zone.slot(peer), None);
        assert!(!zone.connected(0));
        assert_eq!(zone.atlas().digest().unwrap(), before);

        // Matching rules digest seats cleanly.
        let good_user_data = token.user_data_with_rules(zone.atlas().rules_digest());
        assert_eq!(zone.seat(world, link, peer, Some(&good_user_data)), Ok(0));
        assert!(zone.connected(0));
    }

    #[test]
    fn one_shot_intents_clamp_held_ticks_to_one_and_reject_stubbed_cleanly() {
        let (_app, mut zone) = zone(2);
        let one_shots = [
            RegionIntent::UseSkill {
                skill: elnath_core::PRIMITIVE_LIGHT_STRIKE,
                target: None,
                aim: [1, 0],
            },
            RegionIntent::CraftAction {
                recipe: elnath_core::RECIPE_BLADE,
                step: elnath_core::CraftStep::Start,
            },
            RegionIntent::AdvanceClass {
                class: elnath_core::CLASS_VANGUARD,
            },
            RegionIntent::SetFocus {
                discipline: Some(elnath_core::DISCIPLINE_HAIRSTYLING),
            },
            RegionIntent::DuelAccept {
                challenger: 1,
                duel_id: 1,
            },
            RegionIntent::TogglePvp { enabled: true },
        ];
        for (i, intent) in one_shots.into_iter().enumerate() {
            let seq = (i + 1) as u32;
            zone.seats[0].accept_submission(Submit {
                seq,
                intent,
                ticks: 120,
            });
            // Held key submission is clamped to exactly 1 tick per sequence.
            assert_eq!(zone.seats[0].hold.unwrap().ticks, 1, "{intent:?}");
            zone.step();
            assert_eq!(zone.fault(), None);
            assert_eq!(zone.seats[0].hold, None);
            assert_eq!(
                zone.seats[0].rejected.as_ref().map(|r| r.reason.as_str()),
                Some(elnath_sim::NOT_YET_IMPLEMENTED),
                "{intent:?}"
            );
            // Re-submitting the same sequence cannot refire.
            zone.seats[0].accept_submission(Submit {
                seq,
                intent,
                ticks: 120,
            });
            assert_eq!(zone.seats[0].hold, None);
        }
    }

    #[test]
    fn live_zone_stamp_digest_recomputes_at_1hz_with_exact_60th_tick_parity() {
        let (mut app, mut zone) = zone_of(Atlas::new(42, 1, empty_land).unwrap());
        let world = app.world_mut();
        // Initial `server()` construction computes the tick-0 digest once.
        assert_eq!(zone.atlas().tick(), 0);
        assert_eq!(zone.digest_computations(), 1);
        let tick0_digest = zone.atlas().digest().unwrap();
        assert_eq!(
            world.get::<ZoneStamp>(zone.stamp).unwrap().digest,
            tick0_digest
        );

        // Live servers switch to 1 Hz digest cadence via `stop_recording()`.
        zone.stop_recording();
        assert_eq!(zone.digest_interval(), ZoneServer::DIGEST_CADENCE_TICKS);
        assert_eq!(ZoneServer::DIGEST_CADENCE_TICKS, 60);

        let mut last_recomputed_digest = tick0_digest;
        let mut expected_computations = 1u64;
        for tick in 1..=240u64 {
            walk(&mut zone);
            assert_eq!(zone.atlas().tick(), tick);
            zone.publish(world);
            let stamp = world.get::<ZoneStamp>(zone.stamp).unwrap();
            assert_eq!(stamp.tick, tick);
            if tick.is_multiple_of(ZoneServer::DIGEST_CADENCE_TICKS) {
                expected_computations += 1;
                let exact = zone.atlas().digest().unwrap();
                assert_eq!(stamp.digest, exact, "parity at tick {tick}");
                assert_ne!(
                    stamp.digest, last_recomputed_digest,
                    "digest should advance at tick {tick}"
                );
                last_recomputed_digest = exact;
            } else {
                // Steady-state intermediate ticks reuse the cached digest with zero recomputes.
                assert_eq!(
                    stamp.digest, last_recomputed_digest,
                    "cached digest reused at tick {tick}"
                );
            }
            assert_eq!(
                zone.digest_computations(),
                expected_computations,
                "computation count at tick {tick}"
            );
        }
        // Over 240 ticks (4 s), only tick 0 + 4 boundary ticks = 5 digests computed.
        assert_eq!(zone.digest_computations(), 5);

        // Pausing mid-second triggers an immediate exact refresh without extra churn.
        walk(&mut zone);
        zone.publish(world);
        assert_eq!(zone.atlas().tick(), 241);
        assert_eq!(zone.digest_computations(), 5);
        zone.pause(true);
        zone.publish(world);
        assert_eq!(zone.digest_computations(), 6);
        assert_eq!(
            world.get::<ZoneStamp>(zone.stamp).unwrap().digest,
            zone.atlas().digest().unwrap()
        );
        // Subsequent paused publishes at the same tick do not recompute.
        zone.pause(true);
        zone.publish(world);
        assert_eq!(zone.digest_computations(), 6);
    }
}
