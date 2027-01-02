//! The authority. Nothing outside this module steps the zone's `Atlas`.
use crate::persistence::{
    Checkpoint, checkpoint_turn,
    commit_worker::CommitWorker,
    repair_commits::RepairCommits,
    seat_numbers::{SeatNumbers, saved_revision},
};
use crate::{
    CommitStats, DrainConfig, DrainController, DrainOutcome, DrainPhase, DrainStatus, Key, Ordered,
    OwnerLedgerDelta, OwnerState, OwnerTickAck, PROTOCOL_ID, Pose, Refusal, Rejection,
    RevocationList, SeatKey, SeatKeyRing, SeatToken, Submit, TICK, UnreliableTick, Who,
    WorldInstanceId, WorldRevision, ZoneStamp, cell, in_interest, ledger_dirty, protocol,
};
use bevy_app::{App, AppExit, FixedUpdate, Last, PostUpdate, Update};
use bevy_ecs::prelude::*;
use bevy_replicon::prelude::AppVisibilityExt;
use elnath_core::{Disciplines, Inventory, ItemKind, PositionMm, RegionId, Skills, WorldBundle};
use elnath_sim::{
    ActionTracker, ActorAction, Atlas, Boosts, Commission, FighterView, MasteryView, OwnerMastery,
    PlotSiteView, RegionBoard, RegionCoord, RegionIntent, Simulation, Task,
};
use elnath_worldgen::Prefetcher;
use lightyear::connection::client::Disconnecting;
use lightyear::netcode::USER_DATA_BYTES;
use lightyear::prelude::endpoint::UdpLinkOfIO;
use lightyear::prelude::server::*;
use lightyear::prelude::*;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fmt::Display;
use std::net::SocketAddr;
use std::sync::{
    Arc, Mutex, PoisonError,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;

/// The world every owner state in the tests below belongs to.
#[cfg(test)]
const REVISION: WorldRevision = WorldRevision {
    world_id: WorldInstanceId::from_bytes([9; 16]),
    generation: 4,
};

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

/// One run of equal ticks: how many, and one intent per slot.
type Run = (u32, Vec<RegionIntent>);

/// Applied frames from the first tick, run-length encoded. Reads as the slice
/// of its runs.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Frames {
    runs: Vec<Run>,
    /// Encounters ended by a disconnect, which no intent says: the atlas tick
    /// before the step that saw it, and the slot. In tick order.
    exits: Vec<(u64, u16)>,
    /// Atlas tick immediately before the first step with deferred refunds.
    /// Drain is irreversible and can start inside an otherwise identical run.
    freeze_from: Option<u64>,
}

impl Frames {
    pub fn push(&mut self, run: (u32, Vec<RegionIntent>)) {
        self.runs.push(run);
    }

    /// `(atlas tick, slot)` of every encounter a disconnect ended.
    pub fn exits(&self) -> &[(u64, u16)] {
        &self.exits
    }

    /// The frames and exits of the atlas ticks in `ticks`, to replay from a
    /// checkpoint taken at `ticks.start`. `first` is the atlas tick before the
    /// first frame of `self`. A run that crosses either end is split there. An
    /// exit belongs to the step after its tick, so one at `ticks.end` is left
    /// for the next range.
    pub fn subrange(&self, first: u64, ticks: std::ops::Range<u64>) -> Self {
        let mut end = first;
        let runs = self.runs.iter().filter_map(|(count, inputs)| {
            let start = end;
            end += u64::from(*count);
            let kept = end.min(ticks.end).saturating_sub(start.max(ticks.start));
            // At most `count`, so it fits.
            (kept > 0).then(|| (kept as u32, inputs.clone()))
        });
        Self {
            runs: runs.collect(),
            freeze_from: self.freeze_from.filter(|&tick| tick < ticks.end),
            exits: self
                .exits
                .iter()
                .filter(|exit| ticks.contains(&exit.0))
                .copied()
                .collect(),
        }
    }
}

impl std::ops::Deref for Frames {
    type Target = [Run];
    fn deref(&self) -> &[Run] {
        &self.runs
    }
}

impl<'a> IntoIterator for &'a Frames {
    type Item = &'a Run;
    type IntoIter = std::slice::Iter<'a, Run>;
    fn into_iter(self) -> Self::IntoIter {
        self.runs.iter()
    }
}

/// Replay from the same initial atlas (new world or restored checkpoint).
pub fn replay(mut atlas: Atlas, frames: &Frames) -> Result<Atlas, &'static str> {
    let start = atlas.tick();
    let mut exits = frames.exits.iter().skip_while(|exit| exit.0 < start);
    let mut next = exits.next();
    for (ticks, inputs) in frames {
        for _ in 0..*ticks {
            while let Some(&(_, slot)) = next.filter(|exit| exit.0 == atlas.tick()) {
                atlas.end_encounter(usize::from(slot));
                next = exits.next();
            }
            let frozen = frames
                .freeze_from
                .is_some_and(|start| atlas.tick() >= start);
            atlas.step_with_refund_policy(inputs, frozen, |_, _| {})?;
        }
    }
    Ok(atlas)
}

/// Longest gap in ticks between reliable owner messages to a seated link (~4.6 min).
/// Clients order owner ticks by their low 16 bits, so a gap past the half-range
/// would make every later update look stale. Reliable, because one lost
/// unreliable keepalive would already reach that half-range.
const OWNER_KEEPALIVE_TICKS: u32 = 16_384;
const _: () = assert!(OWNER_KEEPALIVE_TICKS <= 0x7fff / 2 + 1);

/// Fewest ticks between two `OwnerMastery` updates that carry only running
/// counters, so an active craft session costs at most 10 updates a second.
const MASTERY_INTERVAL_TICKS: u32 = elnath_core::TICKS_PER_SECOND / 10;

/// One actor slot. A verified seat token names it, or an open token takes the
/// first one no peer holds.
#[derive(Default)]
struct Seat {
    /// The last peer seated here, kept across disconnects. An open claim ends
    /// `OPEN_SEAT_HOLD_TICKS` after its link does. A named one is saved beside
    /// the atlas and outlives the process.
    owner: Option<PeerId>,
    /// `owner` came with an open token.
    open_claim: bool,
    /// Zone tick at which the owner's link ended.
    disconnected_at: Option<u64>,
    /// Monotonic disconnect order to break same-tick ties while paused.
    disconnected_seq: u64,
    /// Whoever was here has left since the last step, which ends their
    /// Training Spirit encounter. A craft session keeps running.
    left: bool,
    link: Option<Entity>,
    /// The token that seated `link`, checked again when a revocation is added.
    token: Option<SeatToken>,
    /// The token was revoked. `links` closes the link on its next pass.
    revoked: bool,
    body: Option<Body>,
    /// What `body` shows of its fight. It lasts exactly as long as the body.
    action: ActionTracker,
    hold: Option<Submit>,
    /// Newest accepted submission. Kept across disconnects and peers so a
    /// resent submission stays a duplicate. Saved beside the atlas.
    seq: u32,
    /// Newest submission a tick has started or refused. A disconnect never
    /// gives back this number.
    started: u32,
    rejected: Option<Rejection>,
    sent: Option<OwnerState>,
    last_ack: Option<OwnerTickAck>,
    /// Zone tick of the last owner message on `Ordered`, for `OWNER_KEEPALIVE_TICKS`.
    last_reliable_tick: u32,
    /// Exact `Skills` (including `stride_mm`) last confirmed reliably on `Ordered`.
    last_reliable_skills: Option<Skills>,
    /// Zone tick of the last `OwnerMastery` sent, for `MASTERY_INTERVAL_TICKS`.
    last_mastery_tick: u32,
    region_epoch: u8,
    help: Option<crate::HelpReply>,
    view: Option<Address>,
}

/// Wire update emitted by [`Seat::update_owner`] for one owner tick.
enum OwnerUpdate<'a> {
    /// Initial full snapshot for a newly seated link.
    Full(&'a OwnerState),
    /// Fast-path only: `<= 24 B` tick ack (`reliable` when settling to rest
    /// or when a keepalive is due).
    TickAck { ack: OwnerTickAck, reliable: bool },
    /// Slow-path dirty-bit ledger delta sent on `Ordered`.
    LedgerDelta(Box<OwnerLedgerDelta>),
}

/// Whether two views differ by an event. Counters that run on their own every
/// tick are ignored here and wait for `MASTERY_INTERVAL_TICKS`. A field added
/// to either view later counts as an event until it is listed.
fn mastery_event(sent: &OwnerMastery, now: &OwnerMastery) -> bool {
    use elnath_sim::combat::CombatActionState::*;
    fn still(view: &OwnerMastery) -> (MasteryView, FighterView) {
        let mastery = MasteryView {
            temp_dc: 0,
            elapsed_ticks: 0,
            impurity_bp: 0,
            // Drift on their own as the session cools and ages, so a refine or
            // temper step that moves nothing else waits for the interval too.
            // Whether there is a preview at all is still an event.
            window: 0,
            quality_preview: view.mastery.quality_preview.map(|_| 0),
            purity_preview: view.mastery.purity_preview.map(|_| 0),
            ..view.mastery
        };
        let action = match view.fighter.action {
            Guard { .. } => Guard {
                facing: [0; 2],
                guard_ticks: 0,
            },
            Dodge { .. } => Dodge { offset: 0 },
            GuardBroken { .. } => GuardBroken { remaining_ticks: 0 },
            Staggered { .. } => Staggered { remaining_ticks: 0 },
            action @ (Neutral | Startup | Active | Recovery { .. }) => action,
        };
        let fighter = FighterView {
            action,
            poise_damage: 0,
            cooldown_ticks: 0,
            ..view.fighter
        };
        (mastery, fighter)
    }
    still(sent) != still(now) || sent.progression != now.progression || sent.belt != now.belt
}

impl Seat {
    fn reject(&mut self, tick: u64, reason: &'static str) {
        // The client would refuse the whole owner message.
        debug_assert!(reason.len() <= crate::MAX_REJECTION_REASON_BYTES);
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
            named_owner: match self.owner {
                Some(PeerId::Netcode(id)) if !self.open_claim => Some(id),
                _ => None,
            },
        }
    }

    /// Bring `sent` up to date in place and emit the minimal wire message:
    /// - Initial sync: full [`OwnerState`] on `Ordered`.
    /// - Slow-path ledger change: dirty-bit [`OwnerLedgerDelta`] on `Ordered`.
    /// - Fast-path locomotion/combat only: compact `<= 24 B` [`OwnerTickAck`]
    ///   (`UnreliableTick` during motion, `Ordered` when settling to rest).
    /// - Nothing reliable for `OWNER_KEEPALIVE_TICKS`: the same ack on `Ordered`.
    ///
    /// `sent` holds what the client was last told. It equals a fresh build except
    /// for `mastery`, whose running counters wait for `MASTERY_INTERVAL_TICKS`.
    fn update_owner(
        &mut self,
        atlas: &Atlas,
        sim: &Simulation,
        slot: usize,
        (at_region, at): (RegionCoord, PositionMm),
        (orders, now_board, sites): (&[Option<Commission>], &RegionBoard, &mut PlotSites),
        revision: WorldRevision,
    ) -> Option<OwnerUpdate<'_>> {
        /// Assign `now` and report whether that changed anything.
        fn set<T: PartialEq>(field: &mut T, now: T) -> bool {
            let changed = *field != now;
            if changed {
                *field = now;
            }
            changed
        }
        /// True when any visible skill XP counter changed. Sub-XP walking stride
        /// progress (`Skills::stride_mm`) is reconciled reliably on settlement.
        fn skills_xp_changed(previous: &Skills, now: &Skills) -> bool {
            use elnath_core::Skill::*;
            [Foraging, Smithing, Pottery, Athletics, Alchemy, Cooking]
                .iter()
                .any(|&skill| previous.xp(skill) != now.xp(skill))
        }
        /// True when stamina or dodge crosses a terminal or cooldown boundary
        /// that must not be lost on the unreliable fast path.
        fn combat_terminal_transition(prev: OwnerTickAck, now: OwnerTickAck) -> bool {
            let now_full_idle =
                now.stamina() == elnath_core::MAX_STAMINA && now.stamina_regen_delay() == 0;
            let prev_full_idle =
                prev.stamina() == elnath_core::MAX_STAMINA && prev.stamina_regen_delay() == 0;
            (now_full_idle && !prev_full_idle)
                || (now.stamina() == 0 && prev.stamina() > 0)
                || ((prev.stamina_regen_delay() > 0) != (now.stamina_regen_delay() > 0))
                || ((prev.dodge_remaining_ticks() > 0) != (now.dodge_remaining_ticks() > 0))
                || (prev.dodge_invulnerable() != now.dodge_invulnerable())
        }
        let now_region = Some(RegionId {
            seed: atlas.seed(),
            x: at_region[0],
            z: at_region[1],
        });
        let now_body = sim.actor_body(slot)?;
        let now_material = sim.material(at);
        let now_remaining = self.hold.map_or(0, |hold| hold.ticks);
        let now_skills = sim.skills(slot).copied().unwrap_or_default();
        let now_boosts = sim.boosts(slot).unwrap_or_default();
        let now_work_ticks = [Task::Gather, Task::Craft(ItemKind::Pot)]
            .map(|task| sim.task_ticks(slot, task).unwrap_or(0));
        let now_expedition = atlas.expedition_pack(slot);
        let now_task = sim.task(slot);
        let now_stamina = sim.stamina(slot);
        let now_dodge = sim.dodge(slot);
        let now_mastery = sim.owner_mastery(slot).unwrap_or_default();
        let tick = atlas.tick() as u32;

        let initial = self.sent.is_none();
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
            mastery: OwnerMastery::default(),
            board: RegionBoard::default(),
            world_id: revision.world_id,
            world_generation: revision.generation,
            plot_sites: Vec::new(),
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
            mastery,
            board,
            // As of the initial sync. `ZoneStamp` carries every later commit.
            world_id: _,
            world_generation: _,
            plot_sites,
            help,
        } = &mut *state;

        let slot_changed = set(sent_slot, slot as u16);
        let body_changed = set(body, now_body);
        let seq_changed = set(seq, self.seq);
        let remaining_changed = set(remaining, now_remaining);

        let mut dirty: u16 = 0;
        if set(region, now_region) {
            // Sites never move, so only a join or a crossing reads them.
            plot_sites.clear();
            plot_sites.extend_from_slice(sites.of(at_region, sim));
            dirty |= ledger_dirty::REGION;
        }
        if set(expedition, now_expedition) {
            dirty |= ledger_dirty::EXPEDITION;
        }
        if skills_xp_changed(skills, &now_skills) {
            dirty |= ledger_dirty::SKILLS;
        }
        *skills = now_skills;
        if set(boosts, now_boosts) {
            dirty |= ledger_dirty::BOOSTS;
        }
        if set(material, now_material) {
            dirty |= ledger_dirty::MATERIAL;
        }
        if set(work_ticks, now_work_ticks) {
            dirty |= ledger_dirty::WORK_TICKS;
        }
        if set(task, now_task) {
            dirty |= ledger_dirty::TASK;
        }
        if set(help, self.help) {
            dirty |= ledger_dirty::HELP;
        }
        match sim.disciplines(slot) {
            Some(now) if disciplines != now => {
                disciplines.clone_from(now);
                dirty |= ledger_dirty::DISCIPLINES;
            }
            Some(_) => {}
            None => {
                if set(disciplines, Disciplines::default()) {
                    dirty |= ledger_dirty::DISCIPLINES;
                }
            }
        }
        match sim.inventory(slot) {
            Some(now) if inventory != now => {
                inventory.clone_from(now);
                dirty |= ledger_dirty::INVENTORY;
            }
            Some(_) => {}
            None => {
                if set(inventory, Inventory::default()) {
                    dirty |= ledger_dirty::INVENTORY;
                }
            }
        }
        if commissions != orders {
            commissions.clear();
            commissions.extend_from_slice(orders);
            dirty |= ledger_dirty::COMMISSIONS;
        }
        let now_met = || {
            let residents = sim.residents().iter().zip(0..);
            residents.filter_map(|(r, i)| r.routine.has_met(slot).then_some(i))
        };
        if !met.iter().copied().eq(now_met()) {
            met.clear();
            met.extend(now_met());
            dirty |= ledger_dirty::MET;
        }
        if *rejected != self.rejected {
            rejected.clone_from(&self.rejected);
            dirty |= ledger_dirty::REJECTED;
        }
        if board != now_board {
            board.clone_from(now_board);
            dirty |= ledger_dirty::BOARD;
        }
        // Left as last sent while held back, so the difference is still there
        // when the interval ends.
        if *mastery != now_mastery
            && (initial
                || slot_changed
                || tick.wrapping_sub(self.last_mastery_tick) >= MASTERY_INTERVAL_TICKS
                || mastery_event(mastery, &now_mastery))
        {
            *mastery = now_mastery;
            dirty |= ledger_dirty::MASTERY;
        }

        if initial || slot_changed {
            self.region_epoch = 0;
            let ack = OwnerTickAck::new(
                tick,
                self.seq,
                now_remaining,
                now_body,
                now_stamina,
                now_dodge,
                self.region_epoch,
            );
            self.last_ack = Some(ack);
            self.last_reliable_tick = tick;
            self.last_reliable_skills = Some(*skills);
            self.last_mastery_tick = tick;
            return Some(OwnerUpdate::Full(&*state));
        }

        if (dirty & ledger_dirty::REGION) != 0 {
            self.region_epoch = (self.region_epoch + 1) & 0x07;
        }
        let ack = OwnerTickAck::new(
            tick,
            self.seq,
            now_remaining,
            now_body,
            now_stamina,
            now_dodge,
            self.region_epoch,
        );
        let skills_any_changed = self.last_reliable_skills.as_ref() != Some(skills);
        let combat_changed = self
            .last_ack
            .is_some_and(|prev| prev.combat_bits() != ack.combat_bits());
        let combat_terminal = self
            .last_ack
            .is_some_and(|prev| combat_terminal_transition(prev, ack));
        if combat_terminal {
            dirty |= ledger_dirty::COMBAT;
        }
        let prev_remaining = self.last_ack.map_or(0, |prev| prev.remaining());
        let settling = now_remaining == 0
            && ack.dodge_remaining_ticks() == 0
            && (prev_remaining > 0 || seq_changed || body_changed);
        // Send authoritative `Skills` (including exact `stride_mm`) on reliable
        // settlement or region crossing so dropped/reordered updates never lose stride.
        if (settling || (dirty & ledger_dirty::REGION) != 0) && skills_any_changed {
            dirty |= ledger_dirty::SKILLS;
        }

        if dirty != 0 {
            if (dirty & ledger_dirty::SKILLS) != 0 {
                self.last_reliable_skills = Some(*skills);
            }
            if (dirty & ledger_dirty::MASTERY) != 0 {
                self.last_mastery_tick = tick;
            }
            self.last_ack = Some(ack);
            self.last_reliable_tick = tick;
            let delta = OwnerLedgerDelta {
                dirty,
                ack,
                region: ((dirty & ledger_dirty::REGION) != 0).then_some(*region),
                inventory: ((dirty & ledger_dirty::INVENTORY) != 0).then(|| inventory.clone()),
                expedition: ((dirty & ledger_dirty::EXPEDITION) != 0).then_some(*expedition),
                skills: ((dirty & ledger_dirty::SKILLS) != 0).then_some(*skills),
                disciplines: ((dirty & ledger_dirty::DISCIPLINES) != 0)
                    .then(|| disciplines.clone()),
                boosts: ((dirty & ledger_dirty::BOOSTS) != 0).then_some(*boosts),
                commissions: ((dirty & ledger_dirty::COMMISSIONS) != 0)
                    .then(|| commissions.clone()),
                material: ((dirty & ledger_dirty::MATERIAL) != 0).then_some(*material),
                work_ticks: ((dirty & ledger_dirty::WORK_TICKS) != 0).then_some(*work_ticks),
                met: ((dirty & ledger_dirty::MET) != 0).then(|| met.clone()),
                task: ((dirty & ledger_dirty::TASK) != 0).then_some(*task),
                rejected: ((dirty & ledger_dirty::REJECTED) != 0).then(|| rejected.clone()),
                help: ((dirty & ledger_dirty::HELP) != 0).then_some(*help),
                mastery: ((dirty & ledger_dirty::MASTERY) != 0).then(|| mastery.clone()),
                board: ((dirty & ledger_dirty::BOARD) != 0).then(|| board.clone()),
                plot_sites: ((dirty & ledger_dirty::REGION) != 0).then(|| plot_sites.clone()),
            };
            return Some(OwnerUpdate::LedgerDelta(Box::new(delta)));
        }

        let keepalive = tick.wrapping_sub(self.last_reliable_tick) >= OWNER_KEEPALIVE_TICKS;
        if body_changed || seq_changed || remaining_changed || combat_changed || keepalive {
            self.last_ack = Some(ack);
            let reliable = settling || keepalive;
            if reliable {
                self.last_reliable_tick = tick;
            }
            return Some(OwnerUpdate::TickAck { ack, reliable });
        }

        None
    }

    /// `update_owner` with the board read from `sim`, in the world `REVISION`.
    #[cfg(test)]
    fn refresh_update(
        &mut self,
        atlas: &Atlas,
        sim: &Simulation,
        slot: usize,
        whereabouts: (RegionCoord, PositionMm),
        orders: &[Option<Commission>],
    ) -> Option<OwnerUpdate<'_>> {
        let public = (orders, &sim.region_board(), &mut PlotSites::default());
        self.update_owner(atlas, sim, slot, whereabouts, public, REVISION)
    }

    /// Bring `sent` up to date in place. Returns it if the client needs an
    /// update on this tick.
    #[cfg(test)]
    fn refresh(
        &mut self,
        atlas: &Atlas,
        sim: &Simulation,
        slot: usize,
        whereabouts: (RegionCoord, PositionMm),
        orders: &[Option<Commission>],
    ) -> Option<&OwnerState> {
        let changed = self
            .refresh_update(atlas, sim, slot, whereabouts, orders)
            .is_some();
        changed.then_some(self.sent.as_ref()).flatten()
    }

    /// Take the body out of the world and forget the link.
    fn vacate(&mut self, world: &mut World, cells: &mut Cells, tick: u64, seq: u64) {
        if let Some(body) = self.body.take() {
            cells.despawn(world, body);
            self.action = ActionTracker::default();
        }
        if let Some(view) = self.view {
            // The link may already be gone, or may outlive Connected.
            if let Some(link) = self.link
                && let Ok(mut entity) = world.get_entity_mut(link)
            {
                entity.remove::<Rooms>();
            }
            for address in view_cells(view, None) {
                cells.leave(address, Member::Viewer);
            }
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
        self.left = true;
        self.disconnected_at = self.owner.map(|_| tick);
        self.disconnected_seq = if self.owner.is_some() { seq } else { 0 };
        (self.rejected, self.help) = (None, None);
        self.seq = self.numbers().seq;
        self.hold = None;
        (
            self.link,
            self.sent,
            self.last_ack,
            self.last_reliable_skills,
            self.region_epoch,
            self.view,
        ) = (None, None, None, None, 0, None);
        (self.token, self.revoked) = (None, false);
    }
}

/// A connected link that owns a seat.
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

/// The stamp's permanent everyone room never participates in recycling.
struct RoomEntry {
    id: RoomId,
    bodies: usize,
    viewers: usize,
    queued: bool,
}

enum Member {
    Body,
    Viewer,
}

impl RoomEntry {
    fn count(&mut self, member: Member) -> &mut usize {
        match member {
            Member::Body => &mut self.bodies,
            Member::Viewer => &mut self.viewers,
        }
    }
}

/// Cells in one view that are outside the other. Equal local coordinates
/// in different regions never overlap.
fn view_cells((region, [x, z]): Address, except: Option<Address>) -> impl Iterator<Item = Address> {
    let r = crate::AOI_RADIUS_CELLS;
    (-r..=r)
        .flat_map(move |dx| (-r..=r).map(move |dz| (region, [x + dx, z + dz])))
        .filter(move |&(_, at)| {
            !except.is_some_and(|(other, from)| region == other && in_interest(from, at))
        })
}

/// Body positions and seat views are the forward memberships. These counts
/// let us reclaim an empty cell without querying the world.
struct Cells {
    everyone: RoomId,
    rooms: HashMap<Address, RoomEntry>,
    free_rooms: Vec<RoomId>,
    retiring: Vec<(Address, RoomId)>,
}

impl Cells {
    fn enter(&mut self, world: &mut World, address: Address, member: Member) -> RoomId {
        let entry = self.rooms.entry(address).or_insert_with(|| RoomEntry {
            id: self
                .free_rooms
                .pop()
                .unwrap_or_else(|| world.resource_mut::<RoomAllocator>().allocate()),
            bodies: 0,
            viewers: 0,
            queued: false,
        });
        *entry.count(member) += 1;
        entry.id
    }

    fn leave(&mut self, address: Address, member: Member) -> RoomId {
        let entry = self.rooms.get_mut(&address).expect("occupied AOI cell");
        *entry.count(member) -= 1;
        if entry.bodies == 0 && entry.viewers == 0 && !entry.queued {
            entry.queued = true;
            self.retiring.push((address, entry.id));
        }
        entry.id
    }

    /// Wait until all component edits have run. A later mover in this
    /// batch can reclaim a candidate, even multiple times, under the same ID.
    fn recycle(&mut self) {
        for (address, id) in self.retiring.drain(..) {
            if let std::collections::hash_map::Entry::Occupied(mut slot) = self.rooms.entry(address)
                && slot.get().id == id
            {
                let entry = slot.get_mut();
                if entry.bodies == 0 && entry.viewers == 0 {
                    slot.remove();
                    self.free_rooms.push(id);
                } else {
                    entry.queued = false;
                }
            }
        }
    }

    fn spawn(&mut self, world: &mut World, who: Who, region: RegionCoord, at: PositionMm) -> Body {
        let room = self.enter(world, (region, cell(at)), Member::Body);
        let entity = world
            .spawn((
                who,
                Pose(at, region),
                Rooms::single(room),
                Replicate::to_clients(NetworkTarget::All),
            ))
            .id();
        // Residents and wildlife do not fight.
        if matches!(who, Who::Actor(_)) {
            world.entity_mut(entity).insert(ActorAction::default());
        }
        Body { entity, region, at }
    }

    fn despawn(&mut self, world: &mut World, body: Body) {
        world.despawn(body.entity);
        self.leave((body.region, cell(body.at)), Member::Body);
    }

    /// Write a body's pose if it moved, and refile it when it crosses a cell
    /// boundary.
    fn place(&mut self, world: &mut World, body: &mut Body, region: RegionCoord, at: PositionMm) {
        if (body.region, body.at) == (region, at) {
            return;
        }
        let old = (body.region, cell(body.at));
        let now = (region, cell(at));
        (body.region, body.at) = (region, at);
        if let Some(mut pose) = world.get_mut::<Pose>(body.entity) {
            *pose = Pose(at, region);
        }
        if old != now {
            let from = self.leave(old, Member::Body);
            let to = self.enter(world, now, Member::Body);
            world
                .entity_mut(body.entity)
                .modify_component(|rooms: &mut Rooms| {
                    rooms.remove_room(from);
                    rooms.add_room(to);
                })
                .expect("replicated body has rooms");
        }
    }

    fn watch(
        &mut self,
        world: &mut World,
        link: Entity,
        view: &mut Option<Address>,
        next: Address,
    ) {
        // PreUpdate can despawn the link before links() runs in Update.
        // Keep the old subscriptions intact for Seat::vacate in that case.
        if *view == Some(next) || world.get_entity(link).is_err() {
            return;
        }
        let Some(old) = view.replace(next) else {
            let mut rooms = Rooms::single(self.everyone);
            for address in view_cells(next, None) {
                rooms.add_room(self.enter(world, address, Member::Viewer));
            }
            world.entity_mut(link).insert(rooms);
            return;
        };

        // Resolve IDs before borrowing the link. Modify the immutable filter
        // once so Replicon sees the final view and the bitset keeps its storage.
        const WIDTH: usize = (2 * crate::AOI_RADIUS_CELLS + 1) as usize;
        let mut added = [self.everyone; WIDTH * WIDTH];
        let mut len = 0;
        for address in view_cells(next, Some(old)) {
            added[len] = self.enter(world, address, Member::Viewer);
            len += 1;
        }
        world
            .entity_mut(link)
            .modify_component(|rooms: &mut Rooms| {
                for address in view_cells(old, Some(next)) {
                    rooms.remove_room(self.leave(address, Member::Viewer));
                }
                for &id in &added[..len] {
                    rooms.add_room(id);
                }
            })
            .expect("seated link has rooms");
    }
}

/// Buffers that keep their capacity between ticks. Their contents never carry
/// over.
#[derive(Default)]
struct Scratch {
    inputs: Vec<RegionIntent>,
    /// `Frames::exits` of the current step.
    exits: Vec<(u64, u16)>,
    active: Vec<RegionCoord>,
    /// Indexed by this publication's sorted active regions. Keep spare
    /// entries when the active set shrinks so their buffers can be reused.
    listings: Vec<RegionalListing>,
    /// Fast path for consecutive eligible seats in the same region.
    last_listing: Option<(RegionCoord, usize)>,
}

#[derive(Default)]
struct RegionalListing {
    ready: bool,
    commissions: Vec<Option<Commission>>,
    board: RegionBoard,
    #[cfg(test)]
    builds: usize,
}

impl Scratch {
    fn begin_publication(&mut self) {
        self.last_listing = None;
        let count = self.active.len();
        if self.listings.len() < count {
            self.listings.resize_with(count, RegionalListing::default);
        }
        for listing in &mut self.listings[..count] {
            listing.ready = false;
        }
    }

    fn listing(
        &mut self,
        region: RegionCoord,
        sim: &Simulation,
    ) -> (&[Option<Commission>], &RegionBoard) {
        let index = match self.last_listing {
            Some((last, index)) if last == region => index,
            _ => {
                let index = self
                    .active
                    .binary_search(&region)
                    .expect("active seat region");
                let listing = &mut self.listings[index];
                if !listing.ready {
                    listing.refresh(sim);
                }
                self.last_listing = Some((region, index));
                index
            }
        };
        let listing = &self.listings[index];
        (&listing.commissions, &listing.board)
    }
}

impl RegionalListing {
    fn refresh(&mut self, sim: &Simulation) {
        self.commissions.clear();
        self.commissions
            .extend((0..sim.residents().len()).map(|i| sim.commission(i)));
        sim.region_board_into(&mut self.board);
        self.ready = true;
        #[cfg(test)]
        {
            self.builds += 1;
        }
    }
}

/// Regions whose plot sites [`PlotSites`] keeps.
const MAX_CACHED_PLOT_SITE_REGIONS: usize = 64;

/// The plot sites of the regions owners were last sent. They come from the
/// generated land alone, so nothing here goes stale, and a region that was
/// dropped for a newer one derives the same sites again.
#[derive(Default)]
struct PlotSites {
    regions: BTreeMap<RegionCoord, CachedSites>,
    /// Counts reads. No two regions share a `read_at`, so eviction has no ties.
    reads: u64,
    #[cfg(test)]
    builds: usize,
}

struct CachedSites {
    read_at: u64,
    sites: Vec<PlotSiteView>,
}

impl PlotSites {
    /// Turn the living world on before serving. Until then there are no sites,
    /// and that is not remembered.
    fn of(&mut self, region: RegionCoord, sim: &Simulation) -> &[PlotSiteView] {
        if sim.living_rev() == 0 {
            return &[];
        }
        self.reads += 1;
        if self.regions.len() >= MAX_CACHED_PLOT_SITE_REGIONS
            && !self.regions.contains_key(&region)
            && let Some((&oldest, _)) = self.regions.iter().min_by_key(|(_, kept)| kept.read_at)
        {
            self.regions.remove(&oldest);
        }
        let kept = self.regions.entry(region).or_insert_with(|| {
            #[cfg(test)]
            {
                self.builds += 1;
            }
            CachedSites {
                read_at: 0,
                sites: sim.plot_site_views(),
            }
        });
        kept.read_at = self.reads;
        &kept.sites
    }
}

#[derive(Resource)]
pub struct ZoneServer {
    atlas: Atlas,
    pub(crate) meter: crate::metrics::Meter,
    seats: Vec<Seat>,
    residents: BTreeMap<RegionCoord, Vec<Body>>,
    stamp: Entity,
    /// The tick and revision the stamp shows. A checkpoint moves only the latter.
    stamped: Option<(u64, WorldRevision)>,
    /// The save's world and last durable generation. Without a save, an ID for
    /// this process and generation 0.
    revision: WorldRevision,
    cached_digest: Option<(u64, String)>,
    digest_interval: u64,
    digest_dirty: bool,
    digest_computations: u64,
    endpoint: Entity,
    cells: Cells,
    scratch: Scratch,
    plot_sites: PlotSites,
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
    /// Deterministic 60-second graceful shard drain state machine.
    drain: DrainController,
    /// Ensures `AppExit::Success` is emitted at most once when `DrainPhase::Drained` is reached.
    drain_exit_emitted: bool,
}

impl ZoneServer {
    pub fn atlas(&self) -> &Atlas {
        &self.atlas
    }

    /// What a checkpoint stores for each seat.
    pub(crate) fn seat_numbers(&self) -> Vec<SeatNumbers> {
        self.seats.iter().map(Seat::numbers).collect()
    }

    /// Continue the numbers of a saved zone and keep its named seats for their
    /// owners. Call before any link is seated.
    pub(crate) fn restore_seat_numbers(&mut self, numbers: &[SeatNumbers]) {
        assert_eq!(numbers.len(), self.seats.len(), "one entry per seat");
        for (seat, saved) in self.seats.iter_mut().zip(numbers) {
            (seat.seq, seat.started) = (saved.seq, saved.started);
            (seat.owner, seat.open_claim) = (saved.named_owner.map(PeerId::Netcode), false);
        }
    }

    /// Serve the world of a loaded save. Call before any link is seated.
    pub(crate) fn restore_revision(&mut self, revision: WorldRevision) {
        self.revision = revision;
    }

    /// The persistent world this zone serves.
    pub fn world_id(&self) -> WorldInstanceId {
        self.revision.world_id
    }

    /// The last durable checkpoint that clients were told of.
    pub fn world_generation(&self) -> u64 {
        self.revision.generation
    }

    pub fn metrics(&self) -> crate::ServerMetrics {
        let connected = self.seats.iter().filter(|s| s.link.is_some()).count();
        crate::ServerMetrics {
            digest_tick: self.latest_digest().map(|(tick, _)| tick),
            revoked_connections: self.closed,
            ..self.meter.snapshot(connected)
        }
    }
    /// Traffic peaks since the previous call. See [`crate::TrafficPeaks`].
    pub fn take_traffic_peaks(&mut self) -> crate::TrafficPeaks {
        self.meter.take_peaks()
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

    /// Last successful digest and its exact atlas tick, even between publications.
    pub fn latest_digest(&self) -> Option<(u64, &str)> {
        self.cached_digest
            .as_ref()
            .map(|(tick, digest)| (*tick, digest.as_str()))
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
        self.frames = Frames::default();
        self.frames_truncated = false;
        self.digest_interval = DIGEST_CADENCE_TICKS;
    }

    fn record_frame(&mut self) {
        if !self.record_frames || self.frames_truncated {
            return;
        }
        let (frames, exits) = (&mut self.frames, &self.scratch.exits);
        if frames.exits.len() + exits.len() > MAX_RECORDED_FRAMES {
            self.frames_truncated = true;
            return;
        }
        let room = frames.runs.len() < MAX_RECORDED_FRAMES;
        match frames.runs.last_mut() {
            Some((ticks, last)) if *last == self.scratch.inputs && *ticks < u32::MAX => *ticks += 1,
            _ if room => frames.push((1, self.scratch.inputs.clone())),
            // A later tick equal to the last run must not extend it.
            _ => {
                self.frames_truncated = true;
                return;
            }
        }
        frames.exits.extend_from_slice(exits);
        if self.drain.order_book_frozen() {
            frames.freeze_from.get_or_insert(self.atlas.tick() - 1);
        }
    }
    /// Stop or resume stepping. Links, replication and owner state keep flowing.
    pub fn pause(&mut self, paused: bool) {
        if paused && !self.paused {
            self.digest_dirty = true;
        }
        self.paused = paused;
    }
    /// Set when the simulation refused a frame. The zone stops stepping.
    pub fn fault(&self) -> Option<&'static str> {
        self.fault
    }

    /// Initiate the 60-second graceful shard drain (`3_600`-tick budget).
    /// Idempotent: duplicate calls return `false` without resetting progress.
    pub fn begin_drain(&mut self) -> bool {
        self.drain.initiate(self.atlas.tick())
    }

    /// Operational entry point for initiating the 60-second graceful shard drain
    /// from server shutdown handlers. Equivalent to [`Self::begin_drain`].
    pub fn begin_graceful_drain(&mut self) -> bool {
        self.begin_drain()
    }

    /// Initiate graceful shard drain with an explicit pure-integer tick config.
    /// Idempotent: duplicate calls return `false` without resetting progress.
    pub fn begin_drain_with_config(&mut self, config: DrainConfig) -> bool {
        self.drain.initiate_with_config(self.atlas.tick(), config)
    }

    /// Inspect the graceful shard drain controller.
    pub fn drain(&self) -> &DrainController {
        &self.drain
    }

    /// Current phase of the graceful shard drain state machine.
    pub fn drain_phase(&self) -> DrainPhase {
        self.drain.phase()
    }

    /// High-level outcome of the graceful shard drain (`Pending`, `Drained`, or `Failed`).
    pub fn drain_outcome(&self) -> DrainOutcome {
        self.drain.outcome()
    }

    /// True while a graceful shard drain is in progress.
    pub fn is_draining(&self) -> bool {
        self.drain.is_draining()
    }

    /// True once the shard has completed graceful drain cleanly.
    pub fn is_drained(&self) -> bool {
        self.drain.is_drained()
    }

    /// True if graceful drain terminated in an error state due to refused commits or worker fault.
    pub fn is_drain_failed(&self) -> bool {
        self.drain.is_failed()
    }

    /// True once the drain controller has frozen market / order-book mutations.
    pub fn is_order_book_frozen(&self) -> bool {
        self.drain.order_book_frozen()
    }

    /// True once the drain controller has frozen all commit-producing actions.
    pub fn are_commits_frozen(&self) -> bool {
        self.drain.commits_frozen()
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
            seat.vacate(world, &mut self.cells, tick, seq);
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
    /// refused link gets no body, replication or owner state. Neither path
    /// touches the atlas.
    fn admit(
        &mut self,
        world: &mut World,
        link: Entity,
        peer: PeerId,
        user_data: Option<&[u8; USER_DATA_BYTES]>,
    ) {
        if let Err(refusal) = self.seat(world, link, peer, user_data) {
            log_recent(&mut self.refusals, (peer, refusal));
            self.refused += 1;
            // Remove Connected now. Lightyear flushes its handshake queue,
            // then disconnects and despawns this ClientOf in Last this frame.
            world.entity_mut(link).insert(Disconnecting);
        } else {
            world.entity_mut(link).insert(Seated);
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
        if !self.drain.accepts_new_logins() {
            self.drain.record_login_refused();
            return Err(Refusal::ZoneFull);
        }
        let PeerId::Netcode(client_id) = peer else {
            return Err(Refusal::WrongClient);
        };
        let (token, client_rules_digest, fence) =
            SeatToken::from_user_data_with_fence(user_data.ok_or(Refusal::Missing)?)?;
        SeatKeyRing::verify(&self.seat_keys, &token, client_id, crate::unix_now())?;
        self.revocations.check_token(&token)?;
        if client_rules_digest != self.atlas.rules_digest() {
            return Err(Refusal::RulesDigestMismatch);
        }
        fence.check(self.revision)?;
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
        match &mut self.seats[slot].body {
            Some(body) => self.cells.place(world, body, region, at),
            slot_body @ None => {
                *slot_body = Some(self.cells.spawn(world, Who::Actor(slot as u16), region, at));
            }
        }
        world.entity_mut(link).insert(ReplicationSender);
        let mut view = None;
        self.cells.watch(world, link, &mut view, (region, cell(at)));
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
            action: seat.action,
            view,
            seq: seat.seq,
            started: seat.started,
            left: seat.left,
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
        self.scratch.exits.clear();
        for (slot, seat) in self.seats.iter_mut().enumerate() {
            if std::mem::take(&mut seat.left) && self.atlas.end_encounter(slot) {
                self.scratch.exits.push((tick - 1, slot as u16));
                self.digest_dirty = true;
            }
        }
        let atlas = &self.atlas;
        let drain = &mut self.drain;
        let book_frozen = drain.order_book_frozen();
        let inputs = &mut self.scratch.inputs;
        inputs.clear();
        inputs.extend(self.seats.iter_mut().enumerate().map(|(slot, seat)| {
            let Some(mut hold) = seat.hold.take() else {
                return IDLE;
            };
            seat.started = hold.seq;
            let refusal = match hold.intent {
                RegionIntent::Expedition { .. } if drain.commits_frozen() => {
                    Some("Shard draining: commits frozen")
                }
                // Even an unfunded post can prune and refund older cards.
                RegionIntent::Buy { .. }
                | RegionIntent::Barter { .. }
                | RegionIntent::PostNotice { .. }
                | RegionIntent::Gift(..)
                    if book_frozen =>
                {
                    Some("Shard draining: order book frozen")
                }
                _ => None,
            };
            if let Some(reason) = refusal {
                drain.record_frozen_order_rejected();
                seat.help = None;
                seat.reject(tick, reason);
                return IDLE;
            }
            if let Err(reason) = atlas.check(slot, hold.intent) {
                seat.help = None;
                seat.reject(tick, reason);
                return IDLE;
            }
            hold.ticks -= 1;
            seat.hold = (hold.ticks > 0).then_some(hold);
            hold.intent
        }));
        let crossings =
            match self
                .atlas
                .step_with_refund_policy(inputs, book_frozen, |slot, outcome| {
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
                Ok(()) => {
                    self.digest_dirty = true;
                    // Resident indices are region-local; drop any prior region's reply.
                    self.seats[crossing.actor].help = None;
                }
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
        if let Some(saved) = saved_revision(world) {
            self.revision = saved;
        }
        let shown = Some((tick, self.revision));
        let refresh_digest = self.latest_digest().is_none_or(|(at, _)| {
            at != tick && (self.digest_dirty || tick.is_multiple_of(self.digest_interval))
        });
        if refresh_digest {
            let Ok(digest) = self.atlas.digest() else {
                self.fault = Some("Simulation state would not encode");
                return;
            };
            self.cached_digest = Some((tick, digest));
            self.digest_computations = self.digest_computations.saturating_add(1);
        }
        self.digest_dirty = false;
        if self.stamped != shown || refresh_digest {
            // Protocol 15 uses this tick for input pacing. Only send a hash
            // when it describes that tick, including a same-tick checkpoint.
            let digest = self
                .latest_digest()
                .filter(|(at, _)| *at == tick)
                .map_or_else(String::new, |(_, hash)| hash.to_owned());
            world.entity_mut(self.stamp).insert(ZoneStamp {
                tick,
                digest,
                bridge: self.atlas.bridge(),
                rules_digest: self.atlas.rules_digest(),
                world_id: self.revision.world_id,
                world_generation: self.revision.generation,
            });
            self.stamped = shown;
        }
        let Self {
            atlas,
            seats,
            residents,
            cells,
            scratch,
            plot_sites,
            revision,
            ..
        } = self;
        let world_revision = *revision;
        // Resident indices are local. Retire bodies when the last actor leaves.
        residents.retain(|region, bodies| {
            if atlas.status(*region) == Some(elnath_sim::RegionStatus::Active) {
                return true;
            }
            for &body in bodies.iter() {
                cells.despawn(world, body);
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
        // The orders and the board are public, so every seat in a region receives
        // the same ones.
        scratch.begin_publication();
        for (slot, seat) in seats.iter_mut().enumerate() {
            let Some((region, at)) = atlas.whereabouts(slot) else {
                continue;
            };
            if let Some(body) = &mut seat.body {
                cells.place(world, body, region, at);
                // Written only when it changes, so a steady action is not resent.
                if let Some(sim) = atlas.region(region)
                    && seat.action.observe(sim, slot)
                    && let Some(mut shown) = world.get_mut::<ActorAction>(body.entity)
                {
                    *shown = seat.action.view();
                }
            }
            let Some(link) = seat.link else {
                continue;
            };
            cells.watch(world, link, &mut seat.view, (region, cell(at)));
            // Without all owner senders nothing is sent, so nothing may count as sent.
            let has_senders = world.get::<MessageSender<OwnerState>>(link).is_some()
                && world.get::<MessageSender<OwnerTickAck>>(link).is_some()
                && world.get::<MessageSender<OwnerLedgerDelta>>(link).is_some();
            if !has_senders {
                continue;
            }
            let Some(sim) = atlas.region(region) else {
                continue;
            };
            let (orders, board) = scratch.listing(region, sim);
            let public = (orders, board, &mut *plot_sites);
            match seat.update_owner(atlas, sim, slot, (region, at), public, world_revision) {
                Some(OwnerUpdate::Full(state)) => {
                    let cloned = state.clone();
                    if let Some(mut sender) = world.get_mut::<MessageSender<OwnerState>>(link) {
                        sender.send::<Ordered>(cloned);
                    }
                }
                Some(OwnerUpdate::TickAck { ack, reliable }) => {
                    if let Some(mut sender) = world.get_mut::<MessageSender<OwnerTickAck>>(link) {
                        if reliable {
                            sender.send::<Ordered>(ack);
                        } else {
                            sender.send::<UnreliableTick>(ack);
                        }
                    }
                }
                Some(OwnerUpdate::LedgerDelta(delta)) => {
                    if let Some(mut sender) = world.get_mut::<MessageSender<OwnerLedgerDelta>>(link)
                    {
                        sender.send::<Ordered>(*delta);
                    }
                }
                None => {}
            }
        }
        cells.recycle();
    }
    fn commit_drain_snapshot(&self) -> (usize, u64, bool) {
        match &self.commits {
            Some(commits) => {
                let stats = commits.stats();
                (stats.waiting, stats.refused, stats.end.is_some())
            }
            None => (0, 0, false),
        }
    }

    /// Cleanly disconnect remaining seated clients once the drain controller's
    /// commit flush barrier has passed and the disconnect grace window expires.
    fn close_draining(&mut self, world: &mut World) {
        let (pending_commits, refused_commits, commit_worker_stopped) =
            self.commit_drain_snapshot();
        if !self.drain.should_disconnect_clients()
            || pending_commits > 0
            || refused_commits > 0
            || commit_worker_stopped
        {
            return;
        }
        let tick = self.atlas.tick();
        for seat in &mut self.seats {
            let Some(link) = seat.link else {
                continue;
            };
            if let Ok(mut entity) = world.get_entity_mut(link) {
                entity.insert(Disconnected {
                    reason: DisconnectedReason::UserRequested(Some("shard draining".into())),
                });
                entity.despawn();
            }
            self.disconnect_seq = self.disconnect_seq.wrapping_add(1);
            let seq = self.disconnect_seq;
            seat.vacate(world, &mut self.cells, tick, seq);
            self.drain.record_client_disconnected();
        }
        self.cells.recycle();
    }

    /// Advance the deterministic drain state machine by one tick.
    fn advance_drain(&mut self, world: &mut World) {
        if !self.drain.is_draining() {
            return;
        }
        let (pending_commits, refused_commits, commit_worker_stopped) =
            self.commit_drain_snapshot();
        let connected_clients = self.seats.iter().filter(|s| s.link.is_some()).count();
        let phase = self.drain.advance(DrainStatus {
            pending_commits,
            refused_commits,
            pending_order_book_ops: 0,
            connected_clients,
            commit_worker_stopped,
        });
        if self.drain.should_disconnect_clients() {
            self.close_draining(world);
        }
        if phase == DrainPhase::Failed && !self.drain_exit_emitted {
            self.drain_exit_emitted = true;
            self.paused = true;
            self.fault = Some("Shard drain failed: commit refusal or worker fault");
            world.write_message(AppExit::error());
        } else if phase == DrainPhase::Drained
            && !self.drain_exit_emitted
            && pending_commits == 0
            && refused_commits == 0
            && !commit_worker_stopped
        {
            self.drain_exit_emitted = true;
            self.paused = true;
            world.write_message(AppExit::Success);
        }
    }
}

/// Shared signal handle that initiates a 60-second graceful shard drain on the
/// next server `Update` tick. Safe to trigger from OS signal handlers, admin
/// hooks, or tests.
#[derive(Resource, Clone, Default)]
pub struct GracefulShutdownSignal {
    requested: Arc<AtomicBool>,
}

impl GracefulShutdownSignal {
    pub fn new() -> Self {
        Self::default()
    }

    /// Request a graceful shard drain on the next server `Update` pass.
    pub fn request(&self) {
        self.requested.store(true, Ordering::Release);
    }

    /// True once graceful shutdown has been requested.
    pub fn is_requested(&self) -> bool {
        self.requested.load(Ordering::Acquire)
    }
}

/// Install a [`GracefulShutdownSignal`] resource and `Update` poller that invokes
/// [`ZoneServer::begin_graceful_drain`] as soon as the signal is triggered.
pub fn enable_graceful_shutdown(app: &mut App) -> GracefulShutdownSignal {
    let signal = GracefulShutdownSignal::new();
    app.insert_resource(signal.clone())
        .add_systems(Update, poll_graceful_shutdown);
    signal
}

fn poll_graceful_shutdown(signal: Res<GracefulShutdownSignal>, mut zone: ResMut<ZoneServer>) {
    if signal.is_requested() && zone.drain_phase() == DrainPhase::Active {
        zone.begin_graceful_drain();
    }
}

type Joining = (Entity, &'static RemoteId, Option<&'static TokenUserData>);
type Unseen = (With<ClientOf>, With<Connected>, Without<Seated>);
type UnclaimedUdp = (With<UdpLinkOfIO>, Without<Connecting>, Without<ClientOf>);

/// The UDP endpoint opens a link for any datagram from a new address, and nothing
/// else closes one that never starts a handshake: late traffic after a close, a
/// retry while netcode still holds the client id, or a malformed request. Netcode
/// reads new links in the same frame, so after the frame's packets are sent (a
/// denial among them) every link left unclaimed is finished. A client that still
/// wants in resends its request.
fn discard_unclaimed_udp(unclaimed: Query<Entity, UnclaimedUdp>, mut commands: Commands) {
    for link in &unclaimed {
        commands.entity(link).try_despawn();
    }
}

/// Every frame: free the seats of dead links, close revoked ones, seat new ones
/// and take the latest submission from each. Lightyear clears unread messages
/// each frame, so what a revoked link sent is never read.
pub(crate) fn links(world: &mut World, joining: &mut QueryState<Joining, Unseen>) {
    world.resource_scope(|world, mut zone: Mut<ZoneServer>| {
        let tick = zone.atlas.tick();
        let ZoneServer {
            seats,
            cells,
            disconnect_seq,
            ..
        } = &mut *zone;
        for seat in seats {
            if seat
                .link
                .is_some_and(|link| world.get::<Connected>(link).is_none())
            {
                *disconnect_seq = disconnect_seq.wrapping_add(1);
                seat.vacate(world, cells, tick, *disconnect_seq);
            }
        }
        zone.close_revoked(world);
        zone.cells.recycle();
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
            zone.advance_drain(world);
            zone.meter.record(start.elapsed());
        } else if zone.fault.is_none() {
            zone.publish(world);
            zone.advance_drain(world);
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
        // Flat entities only. RoomPlugin also clones every bitset on insert
        // for ReplicateLike hierarchies. Replicon 0.45.11 backfills this same
        // Lightyear filter on ClientVisibility insertion, in either join order.
        .init_resource::<RoomAllocator>()
        .add_visibility_filter::<Rooms>();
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
    // Nobody is linked yet, so an encounter in a restored world has no player.
    let seat = |_| Seat {
        left: true,
        ..Default::default()
    };
    let seats = (0..atlas.actors()).map(seat).collect();
    let mut zone = ZoneServer {
        atlas,
        meter: Default::default(),
        seats,
        residents: BTreeMap::new(),
        stamp,
        stamped: None,
        revision: WorldRevision {
            world_id: WorldInstanceId::fresh().expect("the system has a random source"),
            generation: 0,
        },
        cached_digest: None,
        digest_interval: 1,
        digest_dirty: false,
        digest_computations: 0,
        endpoint,
        cells: Cells {
            everyone,
            rooms: HashMap::new(),
            free_rooms: Vec::new(),
            retiring: Vec::new(),
        },
        scratch: Scratch::default(),
        plot_sites: PlotSites::default(),
        frames: Frames::default(),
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
        drain: DrainController::new(),
        drain_exit_emitted: false,
    };
    zone.publish(world);
    crate::metrics::register(&mut app);
    app.insert_resource(zone)
        .add_systems(Update, links)
        .add_systems(PostUpdate, discard_unclaimed_udp.after(LinkSystems::Send))
        .add_systems(FixedUpdate, tick);
    app
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::WorldFence;

    mod board_cache;
    mod drain_freeze;
    mod protocol15;
    #[allow(dead_code)]
    #[path = "../../../../elnath_sim/tests/support/village.rs"]
    mod village;

    #[test]
    fn aoi_roaming_matches_full_visibility_in_both_join_orders() {
        use bevy_replicon::server::visibility::{
            client_visibility::ClientVisibility, registry::FilterRegistry,
        };
        let (mut app, mut zone) = zone(2);
        let world = app.world_mut();
        let bit = world
            .resource::<FilterRegistry>()
            .get_bit::<Rooms>()
            .unwrap();
        let cells = &mut zone.cells;
        let origin = ([10, 0], [0, 0]);
        let mut bodies = [
            Who::Actor(0),
            Who::Actor(1),
            Who::Resident(0),
            Who::Resident(1),
        ]
        .map(|who| cells.spawn(world, who, origin.0, PositionMm([0; 3])));
        let links = [
            world.spawn(ClientVisibility::default()).id(),
            world.spawn_empty().id(),
        ];
        let mut views = [None; 2];
        for (link, view) in links.into_iter().zip(&mut views) {
            cells.watch(world, link, view, origin);
        }
        world
            .entity_mut(links[1])
            .insert(ClientVisibility::default());

        for tick in 0..192 {
            for (i, body) in bodies.iter_mut().enumerate() {
                let step = tick * (i as i32 + 1);
                let region = [10 + (step / 19) % 2, 0];
                let at = PositionMm([
                    (step % 9 - 4) * crate::AOI_CELL_MM - 1,
                    0,
                    (step / 3 % 5 - 2) * crate::AOI_CELL_MM,
                ]);
                cells.place(world, body, region, at);
                if i < links.len() {
                    cells.watch(world, links[i], &mut views[i], (region, cell(at)));
                }
            }
            cells.recycle();
            for (link, viewer) in links.into_iter().zip(bodies) {
                let visible = world.get::<ClientVisibility>(link).unwrap();
                let rooms = world.get::<Rooms>(link).unwrap();
                assert_eq!(rooms.rooms().count(), 10);
                assert!(rooms.contains_room(cells.everyone));
                assert!(!visible.get(zone.stamp).contains(bit));
                for body in bodies {
                    let expected =
                        viewer.region == body.region && in_interest(cell(viewer.at), cell(body.at));
                    assert_eq!(
                        !visible.get(body.entity).contains(bit),
                        expected,
                        "tick {tick}"
                    );
                }
            }
            for (&(region, at), entry) in &cells.rooms {
                if region[0] < 10 {
                    continue; // The fixture's original residents.
                }
                assert_eq!(
                    entry.bodies,
                    bodies
                        .iter()
                        .filter(|b| (b.region, cell(b.at)) == (region, at))
                        .count()
                );
                assert_eq!(
                    entry.viewers,
                    bodies[..2]
                        .iter()
                        .filter(|b| b.region == region && in_interest(cell(b.at), at))
                        .count()
                );
                assert!(!entry.queued && entry.bodies + entry.viewers > 0);
            }
        }
    }

    #[test]
    fn aoi_ids_stay_bounded_across_2048_region_and_cell_crossings() {
        let (mut app, mut zone) = zone(1);
        let world = app.world_mut();
        let cells = &mut zone.cells;
        let resident_rooms = cells.rooms.len();
        let link = world.spawn_empty().id();
        let mut view = None;
        let mut body = cells.spawn(world, Who::Actor(0), [1, 0], PositionMm([0; 3]));
        cells.watch(world, link, &mut view, ([1, 0], [0, 0]));
        let mut max_id = 0;
        for i in 1..=2_048 {
            // Alternate an adjacent step (six shared cells) and a new region.
            let region = [1 + i / 2, 0];
            let at = PositionMm([i * crate::AOI_CELL_MM, 0, 0]);
            cells.place(world, &mut body, region, at);
            cells.watch(world, link, &mut view, (region, cell(at)));
            let delta = if i % 2 == 1 { 3 } else { 9 };
            assert_eq!(cells.retiring.len(), delta);
            assert_eq!(cells.rooms.len(), resident_rooms + 9 + delta);
            cells.recycle();
            assert_eq!(cells.rooms.len(), resident_rooms + 9);
            assert!(cells.rooms.len() + cells.free_rooms.len() <= resident_rooms + 18);
            let rooms = world.get::<Rooms>(link).unwrap();
            for address in view_cells(view.unwrap(), None) {
                let entry = &cells.rooms[&address];
                assert!(rooms.contains_room(entry.id));
                assert_eq!(entry.viewers, 1);
                assert_eq!(entry.bodies, usize::from(address == view.unwrap()));
                max_id = max_id.max(entry.id.as_usize());
            }
        }
        // ID zero belongs to everyone. At most two disjoint views coexist.
        assert_eq!(max_id, resident_rooms + 18);
        eprintln!(
            "AOI resident rooms {resident_rooms}, peak ID {max_id}, live rooms {}",
            cells.rooms.len()
        );
    }

    #[test]
    fn aoi_reoccupied_candidate_keeps_its_id_until_the_last_body_leaves() {
        let (mut app, mut zone) = zone(1);
        let world = app.world_mut();
        let cells = &mut zone.cells;
        let address = ([2, 0], [0, 0]);
        let spawn = |cells: &mut Cells, world: &mut World| {
            cells.spawn(world, Who::Resident(0), address.0, PositionMm([0; 3]))
        };
        let body = spawn(cells, world);
        let id = cells.rooms[&address].id;
        cells.despawn(world, body);
        let replacement = spawn(cells, world);
        cells.recycle();
        assert_eq!(cells.rooms[&address].id, id);
        assert!(!cells.free_rooms.contains(&id));
        // Publishing drops the last resident in an inactive region.
        zone.residents.insert(address.0, vec![replacement]);
        zone.publish(world);
        assert!(world.get_entity(replacement.entity).is_err());
        assert!(!zone.cells.rooms.contains_key(&address));
        assert_eq!(zone.cells.free_rooms, [id]);
    }

    fn room_counts(cells: &Cells) -> BTreeMap<Address, (usize, usize)> {
        cells
            .rooms
            .iter()
            .map(|(&address, entry)| (address, (entry.bodies, entry.viewers)))
            .collect()
    }

    #[test]
    fn aoi_despawn_during_cell_crossing_preserves_view_until_vacate() {
        let (mut app, mut zone) = zone(1);
        let world = app.world_mut();
        let link = world.spawn_empty().id();
        let token = SeatToken::issue(&TEST_KEYS.1, Some(0), 5, crate::unix_now(), 60)
            .unwrap()
            .user_data();
        assert_eq!(
            zone.seat(world, link, PeerId::Netcode(5), Some(&token)),
            Ok(0)
        );
        let view = zone.seats[0].view.unwrap();
        world.despawn(link);
        for _ in 0..120 {
            zone.atlas.step(&[RegionIntent::Move([-75, 0, 0])]).unwrap();
            if cell(zone.atlas.whereabouts(0).unwrap().1) != view.1 {
                break;
            }
        }
        let (region, at) = zone.atlas.whereabouts(0).unwrap();
        assert_eq!(region, view.0);
        assert_ne!(cell(at), view.1);

        zone.publish(world);
        assert_eq!(zone.seats[0].view, Some(view));
        for address in view_cells(view, None) {
            assert_eq!(zone.cells.rooms[&address].viewers, 1);
        }
        let mut joining = world.query_filtered::<Joining, Unseen>();
        world.insert_resource(zone);
        links(world, &mut joining);
        let zone = world.resource::<ZoneServer>();
        assert!(!zone.connected(0));
        // Residents can also change cells during the walk.
        let mut residents = BTreeMap::new();
        for resident in zone.atlas.region(region).unwrap().residents() {
            let address = (region, cell(resident.position()));
            residents.entry(address).or_insert((0, 0)).0 += 1;
        }
        assert_eq!(room_counts(&zone.cells), residents);
        assert!(zone.cells.retiring.is_empty());
    }

    #[test]
    fn aoi_disconnect_and_rejoin_restore_only_resident_memberships() {
        let (mut app, mut zone) = zone(1);
        let world = app.world_mut();
        let token = SeatToken::issue(&TEST_KEYS.1, Some(0), 5, crate::unix_now(), 60)
            .unwrap()
            .user_data();
        let residents = room_counts(&zone.cells);
        let mut joining = world.query_filtered::<Joining, Unseen>();
        for already_despawned in [true, false] {
            let link = world.spawn_empty().id();
            assert_eq!(
                zone.seat(world, link, PeerId::Netcode(5), Some(&token)),
                Ok(0)
            );
            let body = zone.seats[0].body.unwrap().entity;
            assert_eq!(
                zone.cells.rooms.values().map(|r| r.viewers).sum::<usize>(),
                9
            );
            if already_despawned {
                world.despawn(link);
            }
            world.insert_resource(zone);
            links(world, &mut joining);
            zone = world.remove_resource::<ZoneServer>().unwrap();
            assert!(world.get::<Rooms>(link).is_none());
            assert!(world.get_entity(body).is_err());
            assert!(!zone.connected(0));
            assert_eq!(room_counts(&zone.cells), residents);
            assert!(zone.cells.retiring.is_empty());
        }
    }

    #[test]
    fn aoi_warmed_ticks_and_crossings() {
        use bevy_replicon::server::visibility::client_visibility::ClientVisibility;
        use std::{hint::black_box, time::Instant};

        const TICKS: i32 = 10_000;
        let (mut app, mut zone) = zone(1);
        let world = app.world_mut();
        let cells = &mut zone.cells;
        let region = [0, 0];
        let link = world.spawn(ClientVisibility::default()).id();
        let mut body = cells.spawn(world, Who::Actor(0), region, PositionMm([0; 3]));
        let mut view = None;
        cells.watch(world, link, &mut view, (region, [0, 0]));
        for stride in [1, crate::AOI_CELL_MM] {
            let mut tick = |i: i32| {
                let at = PositionMm([(i % 2) * stride, 0, 0]);
                cells.place(world, &mut body, region, at);
                cells.watch(world, link, &mut view, (region, cell(at)));
                cells.recycle();
                black_box(world.get::<Rooms>(link));
            };
            for i in 0..256 {
                tick(i);
            }
            let start = Instant::now();
            let allocations = crate::tx_store::count_allocations(|| {
                for i in 0..TICKS {
                    tick(black_box(i));
                }
            });
            assert_eq!(allocations, 0, "stride {stride} mm");
            eprintln!(
                "AOI stride {stride} mm: {:.3} us/tick",
                start.elapsed().as_secs_f64() * 1e6 / f64::from(TICKS)
            );
        }
    }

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
        assert_eq!(zone.frames.runs.capacity(), 0);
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
        zone.seats[0].vacate(world, &mut zone.cells, 0, 1);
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
            mastery: sim.owner_mastery(slot).unwrap(),
            board: sim.region_board(),
            world_id: REVISION.world_id,
            world_generation: REVISION.generation,
            plot_sites: sim.plot_site_views(),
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

    /// `atlas` saved, edited as text, sealed again and restored. The simulation
    /// cannot start a craft session or a duel yet, but a save can hold one.
    fn edited<E: 'static>(
        atlas: &Atlas,
        land: fn(RegionId) -> Result<WorldBundle, E>,
        edits: &[(String, String)],
    ) -> Atlas {
        let saved = String::from_utf8(atlas.save().unwrap()).unwrap();
        // `["<64 hex digits>",<payload>]`
        let mut payload = saved[68..saved.len() - 1].to_string();
        for (from, to) in edits {
            assert!(payload.contains(from), "{from} is not in {payload}");
            payload = payload.replacen(from, to, 1);
        }
        let digest = blake3::hash(payload.as_bytes()).to_hex();
        Atlas::restore(land, format!("[\"{digest}\",{payload}]").as_bytes()).unwrap()
    }

    /// The edit that gives the first actor who has done nothing this session.
    fn in_session(session: &elnath_core::craft_session::CraftSession) -> (String, String) {
        let idle = elnath_sim::Crafter::default();
        let mut busy = serde_json::to_value(&idle).unwrap();
        busy["session"] = serde_json::to_value(session).unwrap();
        // A save holds the inputs of a running session in the pack.
        let registry = elnath_core::RulesRegistry::builtin();
        let mut pack = elnath_core::Inventory::default();
        for &kind in &registry.recipe(session.recipe_id).unwrap().inputs {
            pack.add(elnath_core::Item::raw_with_purity(kind, 60))
                .unwrap();
        }
        busy["inventory"] = serde_json::to_value(pack).unwrap();
        // Through the type again, for the field order of a real save.
        let busy: elnath_sim::Crafter = serde_json::from_value(busy).unwrap();
        (
            serde_json::to_string(&idle).unwrap(),
            serde_json::to_string(&busy).unwrap(),
        )
    }

    fn blade_session(tick: u64) -> elnath_core::craft_session::CraftSession {
        session_of(elnath_core::RECIPE_BLADE, tick)
    }

    fn session_of(
        recipe_id: elnath_core::RecipeId,
        tick: u64,
    ) -> elnath_core::craft_session::CraftSession {
        use elnath_core::craft_session::{
            Catalyst, CraftSession, CraftSessionConfig, InputPurities,
        };
        CraftSession::start(
            CraftSessionConfig {
                recipe_id,
                maker_id: elnath_core::Maker::Actor(0),
                started_tick: tick,
                // What the unpractised crafter of `in_session` starts with.
                dedication_level: 0,
                input_purities: InputPurities::new(&[60, 60]).unwrap(),
                streak: 0,
                catalyst: Catalyst::None,
            },
            elnath_core::RulesRegistry::builtin(),
        )
        .unwrap()
    }

    /// One owner tick for slot 0, delivered to `client` as `client::receive`
    /// would. Returns the dirty mask, 0 for a tick ack, `None` for nothing sent.
    fn deliver(seat: &mut Seat, atlas: &Atlas, client: &mut crate::Owner) -> Option<u16> {
        let whereabouts = atlas.whereabouts(0).unwrap();
        let sim = atlas.region(whereabouts.0).unwrap();
        let orders: Vec<_> = (0..sim.residents().len())
            .map(|i| sim.commission(i))
            .collect();
        match seat.refresh_update(atlas, sim, 0, whereabouts, &orders)? {
            OwnerUpdate::Full(state) => {
                client.state = Some(state.clone());
                Some(u16::MAX)
            }
            OwnerUpdate::TickAck { ack, .. } => {
                client.apply_tick_ack(ack);
                Some(0)
            }
            OwnerUpdate::LedgerDelta(delta) => {
                let dirty = delta.dirty;
                client.apply_ledger_delta(*delta);
                Some(dirty)
            }
        }
    }

    #[test]
    fn owner_update_matches_a_fresh_build_for_every_field() {
        use crate::ledger_dirty::*;
        type Spoil = fn(&mut OwnerState);

        let mut atlas = Atlas::new(8, 2, elnath_worldgen::generate).unwrap();
        atlas.enable_living();
        for _ in 0..10 {
            atlas.step(&[IDLE; 2]).unwrap();
        }
        let living = elnath_sim::LivingRegion {
            rev: elnath_sim::LIVING_REV,
            duels: elnath_sim::Duels {
                next_duel_id: 1,
                active: vec![elnath_sim::ActiveDuel {
                    duel_id: 1,
                    challenger: 0,
                    opponent: 1,
                    started_tick: atlas.tick(),
                }],
                ..Default::default()
            },
            ..Default::default()
        };
        let atlas = edited(
            &atlas,
            elnath_worldgen::generate,
            &[
                in_session(&blade_session(atlas.tick())),
                (
                    "}]],\"living_rev\":1}".into(),
                    format!(
                        ",\"living\":{}}}]],\"living_rev\":1}}",
                        serde_json::to_string(&living).unwrap()
                    ),
                ),
            ],
        );

        // A linked seat with something in each field it owns.
        let linked = || {
            let mut seat = Seat::default();
            seat.accept_submission(Submit {
                seq: 7,
                ticks: 9,
                intent: RegionIntent::Gather,
            });
            // After the submission, which clears the last answer.
            seat.help = Some(crate::HelpReply {
                resident: 0,
                line: crate::HelpLine::Favours(3),
            });
            seat.rejected = Some(Rejection {
                seq: 6,
                tick: 3,
                reason: "Inventory full".into(),
            });
            let mut client = crate::Owner::default();
            assert_eq!(deliver(&mut seat, &atlas, &mut client), Some(u16::MAX));
            (seat, client)
        };
        let now = built(&linked().0, &atlas, 0);
        assert!(now.mastery.mastery.active_recipe.is_some());
        assert_eq!(now.board.duels.active.len(), 1);
        let mut listing = RegionalListing::default();
        listing.refresh(atlas.region([0, 0]).unwrap());
        assert_eq!(listing.board, now.board);
        let active = listing.board.duels.active.as_ptr();
        listing.refresh(atlas.region([0, 0]).unwrap());
        assert_eq!(listing.board.duels.active.as_ptr(), active);
        assert_eq!((now.seq, now.remaining), (7, 9));
        assert!(now.help.is_some());

        // Exhaustive, so a new field does not compile until it has a case here.
        let OwnerState {
            slot: _,
            body: _,
            seq: _,
            remaining: _,
            region: _,
            inventory: _,
            expedition: _,
            skills: _,
            disciplines: _,
            boosts: _,
            commissions: _,
            material: _,
            work_ticks: _,
            met: _,
            task: _,
            rejected: _,
            mastery: _,
            board: _,
            // Fixed for the link, as `update_owner` says.
            world_id: _,
            world_generation: _,
            plot_sites: _,
            help: _,
        } = &now;
        // The dirty mask each stale field must produce. 0 is a tick ack.
        let cases: [(&str, u16, Spoil); 19] = [
            ("slot", u16::MAX, |s| s.slot = 9),
            ("body", 0, |s| s.body.position.0[1] += 5),
            ("seq", 0, |s| s.seq = 5),
            ("remaining", 0, |s| s.remaining = 30),
            // Its plot sites only ever go out with it.
            ("region", REGION, |s| {
                s.region = None;
                s.plot_sites.clear();
            }),
            ("inventory", INVENTORY, |s| {
                s.inventory
                    .add(elnath_core::Item::raw_with_purity(ItemKind::Ore, 77))
                    .unwrap();
            }),
            ("expedition", EXPEDITION, |s| s.expedition = None),
            ("skills", SKILLS, |s| {
                s.skills.practise(elnath_core::Skill::Smithing)
            }),
            ("disciplines", DISCIPLINES, |s| {
                s.disciplines
                    .practise(
                        elnath_core::DISCIPLINE_SMITHING,
                        4,
                        elnath_core::RulesRegistry::builtin(),
                    )
                    .unwrap();
            }),
            ("boosts", BOOSTS, |s| s.boosts.gathers += 1),
            ("commissions", COMMISSIONS, |s| s.commissions.push(None)),
            ("material", MATERIAL, |s| s.material = ItemKind::Pot),
            ("work_ticks", WORK_TICKS, |s| s.work_ticks[1] += 1),
            ("met", MET, |s| s.met.push(300)),
            ("task", TASK, |s| s.task = Some((Task::Gather, 4))),
            ("rejected", REJECTED, |s| s.rejected = None),
            ("mastery", MASTERY, |s| s.mastery = OwnerMastery::default()),
            ("board", BOARD, |s| s.board = RegionBoard::default()),
            ("help", HELP, |s| s.help = None),
        ];
        let every_ledger_field = cases[1..].iter().fold(0, |bits, case| bits | case.1);
        assert_eq!(every_ledger_field, !COMBAT);

        let check = |name: &str, dirty: u16, spoil: &dyn Fn(&mut OwnerState)| {
            let (mut seat, mut client) = linked();
            for state in [&mut seat.sent, &mut client.state] {
                let state = state.as_mut().unwrap();
                spoil(state);
                assert_ne!(*state, now, "{name}");
            }
            assert_eq!(
                deliver(&mut seat, &atlas, &mut client),
                Some(dirty),
                "{name}"
            );
            assert_eq!(client.state.as_ref(), Some(&now), "{name}: client");
            assert_eq!(seat.sent.as_ref(), Some(&now), "{name}: server");
            assert_eq!(deliver(&mut seat, &atlas, &mut client), None, "{name}");
        };
        for (name, dirty, spoil) in cases {
            check(name, dirty, &spoil);
        }
        check("every ledger field", every_ledger_field, &|state| {
            cases[1..].iter().for_each(|(_, _, spoil)| spoil(state));
        });
    }

    /// The simulation does not advance craft sessions yet, so this test does.
    #[test]
    fn craft_session_owner_updates_stay_at_or_below_10_hz() {
        const PAUSE: std::ops::Range<u32> = 62..72;
        const CANCEL: u32 = 141;
        let mut idle = Atlas::new(42, 1, empty_land).unwrap();
        idle.enable_living();
        idle.step(&[IDLE]).unwrap();
        let mut session = blade_session(idle.tick());
        let (mut seat, mut client) = (Seat::default(), crate::Owner::default());
        let mut previous = None;
        let mut sent = Vec::new();
        for tick in 0..160 {
            idle.step(&[IDLE]).unwrap();
            if !PAUSE.contains(&tick) {
                session.tick_one();
            }
            if tick == CANCEL {
                session.cancel();
            }
            let atlas = edited(&idle, empty_land, &[in_session(&session)]);
            let now = built(&seat, &atlas, 0);
            let changed = previous.as_ref() != Some(&now.mastery);
            assert_eq!(changed, !PAUSE.contains(&tick) && tick <= CANCEL);
            previous = Some(now.mastery.clone());

            match deliver(&mut seat, &atlas, &mut client) {
                None => {}
                Some(u16::MAX) => assert_eq!(tick, 0),
                Some(dirty) => {
                    assert_eq!(dirty, crate::ledger_dirty::MASTERY, "tick {tick}");
                    sent.push(tick);
                }
            }
            let known = client.state.as_ref().unwrap();
            let behind = now.mastery.mastery.elapsed_ticks - known.mastery.mastery.elapsed_ticks;
            assert!(behind < MASTERY_INTERVAL_TICKS, "tick {tick}: {behind}");
            // Counters that stop are caught up on, and an event does not wait.
            if tick + 1 == PAUSE.end || tick >= CANCEL {
                assert_eq!(known, &now, "tick {tick}");
            }
        }
        assert_eq!(sent.last(), Some(&CANCEL));
        let routine = &sent[..sent.len() - 1];
        // The event came between two routine updates, not on one.
        assert!(CANCEL - routine[routine.len() - 1] < MASTERY_INTERVAL_TICKS);
        for start in 0..CANCEL {
            let second = start..start + elnath_core::TICKS_PER_SECOND;
            let updates = routine.iter().filter(|&tick| second.contains(tick)).count();
            assert!(
                updates <= 10,
                "{updates} updates from tick {start}: {sent:?}"
            );
        }
        assert!(routine.len() >= 20, "{sent:?}");
    }

    /// A steeping tonic changes its previews on ticks when nobody does anything.
    #[test]
    fn an_idle_tonic_updates_its_owner_at_most_ten_times_a_second() {
        const SECOND: u32 = elnath_core::TICKS_PER_SECOND;
        let mut idle = Atlas::new(42, 1, empty_land).unwrap();
        idle.enable_living();
        idle.step(&[IDLE]).unwrap();
        let mut session = session_of(elnath_core::RECIPE_HERBAL_TONIC, idle.tick());
        // Hot enough to steep on its own for the rest of the test.
        for _ in 0..4 {
            let heat = elnath_core::craft_session::StepOption::TargetTempDc(900);
            let registry = elnath_core::RulesRegistry::builtin();
            let work = elnath_core::CraftStep::Work;
            session.apply_step(work, heat, registry).unwrap();
        }
        let (mut seat, mut client) = (Seat::default(), crate::Owner::default());
        let (mut sent, mut previews) = (Vec::new(), Vec::new());
        for tick in 0..3 * SECOND {
            idle.step(&[IDLE]).unwrap();
            session.tick_one();
            let atlas = edited(&idle, empty_land, &[in_session(&session)]);
            let now = built(&seat, &atlas, 0).mastery.mastery;
            assert!(now.is_active(), "tick {tick}");
            previews.push((now.quality_preview.unwrap(), now.purity_preview.unwrap()));
            match deliver(&mut seat, &atlas, &mut client) {
                None | Some(u16::MAX) => {}
                Some(dirty) => {
                    assert_eq!(dirty, crate::ledger_dirty::MASTERY, "tick {tick}");
                    sent.push(tick);
                }
            }
        }
        previews.dedup();
        assert!(previews.len() > 1, "{previews:?}");
        for start in 0..2 * SECOND {
            let second = start..start + SECOND;
            let updates = sent.iter().filter(|&tick| second.contains(tick)).count();
            assert!(updates <= 10, "{updates} from tick {start}: {sent:?}");
        }

        // A preview that comes or goes does not wait.
        let known = client.state.unwrap().mastery;
        for gone in [
            MasteryView {
                quality_preview: None,
                ..known.mastery
            },
            MasteryView {
                purity_preview: None,
                ..known.mastery
            },
        ] {
            let gone = OwnerMastery {
                mastery: gone,
                ..known.clone()
            };
            assert!(mastery_event(&known, &gone) && mastery_event(&gone, &known));
        }
    }

    /// A living world whose two actors stand outside the sanctuary.
    fn land() -> Atlas {
        let mut atlas = Atlas::new(42, 2, empty_land).unwrap();
        atlas.enable_living();
        // Out of the sanctuary around the flooded road.
        let sheltered = |atlas: &Atlas| {
            (0..2).any(|slot| {
                let at = atlas.whereabouts(slot).unwrap().0;
                let sim = atlas.region(at).unwrap();
                let at = sim.actor(slot).unwrap().0;
                sim.in_sanctuary([at[0], at[2]])
            })
        };
        for _ in 0..600 {
            if sheltered(&atlas) {
                atlas.step(&[RegionIntent::Move([-75, 0, 0]); 2]).unwrap();
            }
        }
        assert!(!sheltered(&atlas));
        atlas
    }

    #[test]
    fn a_checkpoint_replay_keeps_a_disconnect_inside_an_idle_run() {
        let (_app, mut zone) = zone_of(land());
        let first = zone.atlas.tick();
        zone.seats[0].hold = Some(Submit {
            seq: 1,
            ticks: 1,
            intent: RegionIntent::UseSkill {
                skill: elnath_core::PRIMITIVE_LIGHT_STRIKE,
                target: None,
                aim: [1_000, 0],
            },
        });
        let left = first + 10;
        let end = left + 60;
        // Around the strike, inside the idle run, at the exit and after it.
        let splits = [first, first + 1, left - 4, left, left + 1, left + 20, end];
        let mut checkpoints = Vec::new();
        loop {
            let tick = zone.atlas.tick();
            if splits.contains(&tick) {
                checkpoints.push((tick, zone.atlas.save().unwrap()));
            }
            if tick == end {
                break;
            }
            if tick == left {
                zone.seats[0].disconnect(tick, 1);
            }
            zone.step();
            assert_eq!(zone.fault, None);
        }
        let frames = zone.frames();
        let lengths: Vec<_> = frames.iter().map(|run| run.0).collect();
        assert_eq!(lengths, [1, 69], "one idle run spans the disconnect");
        assert_eq!(frames.exits(), [(left, 0)]);
        assert_eq!(&frames.subrange(first, first..end), frames);

        let digest = zone.atlas.digest().unwrap();
        let resume = |(_, saved): &(u64, Vec<u8>)| Atlas::restore(empty_land, saved).unwrap();
        for (i, from) in checkpoints.iter().enumerate() {
            for to in &checkpoints[i..] {
                let part = frames.subrange(first, from.0..to.0);
                let kept = (from.0..to.0).contains(&left);
                assert_eq!(part.exits().len(), usize::from(kept));
                let replayed = replay(resume(from), &part).unwrap();
                assert_eq!(replayed.tick(), to.0);
                assert_eq!(
                    replayed.digest().unwrap(),
                    resume(to).digest().unwrap(),
                    "{} to {}",
                    from.0,
                    to.0
                );
            }
        }
        // The exit is what the digest depends on.
        let mut lossy = frames.subrange(first, left..end);
        lossy.exits.clear();
        let lossy = replay(resume(&checkpoints[3]), &lossy).unwrap();
        assert_ne!(lossy.digest().unwrap(), digest);
    }

    /// MECHANICS_LOCK.md: an encounter ends on disconnect.
    #[test]
    fn a_disconnect_ends_the_encounter_and_replays() {
        use elnath_sim::fighter::SpiritPhase;
        let spirit = |zone: &ZoneServer, slot| {
            let sim = zone.sim(slot).unwrap();
            sim.training_spirit(slot).map(|spirit| spirit.phase)
        };
        let hp = |zone: &ZoneServer| zone.sim(1).unwrap().fighter(1).unwrap().hp;
        // The bystander is hurt if the player stays, and not if they leave.
        for leaves in [false, true] {
            let (_app, mut zone) = zone_of(land());
            zone.step();
            zone.seats[0].owner = Some(PeerId::Netcode(1));
            zone.seats[0].hold = Some(Submit {
                seq: 1,
                ticks: 1,
                intent: RegionIntent::UseSkill {
                    skill: elnath_core::PRIMITIVE_LIGHT_STRIKE,
                    target: None,
                    aim: [1_000, 0],
                },
            });
            for _ in 0..10 {
                zone.step();
            }
            assert!(
                matches!(spirit(&zone, 0), Some(SpiritPhase::Telegraph { .. })),
                "{:?}",
                spirit(&zone, 0)
            );
            let unhurt = hp(&zone);
            if leaves {
                let tick = zone.atlas.tick();
                zone.seats[0].disconnect(tick, 1);
                // Someone else may take the seat before the next step.
                zone.seats[0].hold = Some(Submit {
                    seq: 2,
                    ticks: 1,
                    intent: IDLE,
                });
                zone.step();
                assert_eq!(spirit(&zone, 0), None);
                assert_eq!(zone.frames().exits(), [(tick, 0)]);
            }
            for _ in 0..3 * elnath_core::TICKS_PER_SECOND {
                zone.step();
            }
            assert_eq!(zone.fault, None);
            assert_eq!(spirit(&zone, 0).is_none(), leaves);
            assert_eq!(hp(&zone) == unhurt, leaves, "{} of {unhurt}", hp(&zone));
            let replayed = replay(land(), zone.frames()).unwrap();
            assert_eq!(replayed.digest().unwrap(), zone.atlas.digest().unwrap());

            // A restored world has nobody linked, so nobody to fight.
            if !leaves {
                let saved = zone.atlas.save().unwrap();
                let (_app, mut zone) = zone_of(Atlas::restore(empty_land, &saved).unwrap());
                assert!(spirit(&zone, 0).is_some());
                zone.step();
                assert_eq!(spirit(&zone, 0), None);
                let replayed = Atlas::restore(empty_land, &saved).unwrap();
                let replayed = replay(replayed, zone.frames()).unwrap();
                assert_eq!(replayed.digest().unwrap(), zone.atlas.digest().unwrap());
            }
        }
    }

    /// Level ground 16 m wide with a forge beside the spawn.
    fn smithy(id: RegionId) -> Result<WorldBundle, &'static str> {
        use elnath_core::{Building, BuildingKind, LotId, Region, Settlement};
        let bundle = elnath_worldgen::generate(RegionId { x: 0, z: 0, ..id });
        let region = bundle.map_err(|_| "no terrain")?.region;
        let lot = LotId {
            region: id,
            slot: 0,
        };
        let mut resident = region.settlement.buildings[0].resident.clone();
        resident.npc.id = elnath_core::NpcId::Resident(lot);
        resident.npc.memories = vec![elnath_core::Memory::Settled(lot)];
        (resident.home, resident.workplace) = (lot, lot);
        WorldBundle::new(Region {
            id,
            side: 5,
            spacing_mm: 4_000,
            water_mm: vec![None; 25],
            heights_mm: vec![0; 25],
            biome_weights: vec![[255, 0, 0, 0]; 25],
            scatter: Vec::new(),
            settlement: Settlement {
                centre: PositionMm([8_000, 0, 8_000]),
                plaza: None,
                roads: Vec::new(),
                buildings: vec![Building {
                    id: lot,
                    base: PositionMm([8_000, 0, 10_200]),
                    kind: BuildingKind::Forge,
                    size_mm: [2_000, 3_000, 2_000],
                    layers: Vec::new(),
                    resident,
                }],
            },
            ..region
        })
        .map_err(|_| "invalid smithy")
    }

    #[test]
    fn a_disconnect_leaves_a_craft_session_running() {
        let mut atlas = Atlas::new(42, 2, smithy).unwrap();
        atlas.enable_living();
        atlas.step(&[IDLE; 2]).unwrap();
        let atlas = edited(&atlas, smithy, &[in_session(&blade_session(atlas.tick()))]);
        let saved = atlas.save().unwrap();
        let (_app, mut zone) = zone_of(atlas);
        zone.seats[0].owner = Some(PeerId::Netcode(1));
        zone.step();
        let mastery = |zone: &ZoneServer| {
            let sim = zone.sim(0).unwrap();
            sim.owner_mastery(0).unwrap().mastery
        };
        let before = mastery(&zone);
        assert!(before.is_active());
        zone.seats[0].disconnect(zone.atlas.tick(), 1);
        for _ in 0..elnath_core::TICKS_PER_SECOND {
            zone.step();
        }
        let after = mastery(&zone);
        assert!(after.is_active());
        assert_eq!(
            after.elapsed_ticks - before.elapsed_ticks,
            elnath_core::TICKS_PER_SECOND
        );
        assert!(zone.frames().exits().is_empty());
        let replayed = Atlas::restore(smithy, &saved).unwrap();
        let replayed = replay(replayed, zone.frames()).unwrap();
        assert_eq!(replayed.digest().unwrap(), zone.atlas.digest().unwrap());
    }

    /// Nothing gives wildlife a position yet, so this test spawns the body.
    #[test]
    fn a_wildlife_body_is_replicated_to_a_client_that_can_see_it() {
        use crate::{ZoneView, client, credentials_with_rules, join_local};
        use bevy_time::TimeUpdateStrategy;

        let atlas = Atlas::new(42, 1, elnath_worldgen::generate).unwrap();
        let rules = atlas.rules_digest();
        let (region, at) = atlas.whereabouts(0).unwrap();
        let mut srv = server(atlas, TEST_KEYS.0, TEST_KEYS.1, None);
        let mut cli = client();
        for app in [&mut srv, &mut cli] {
            app.insert_resource(TimeUpdateStrategy::ManualDuration(TICK));
            app.finish();
            app.cleanup();
        }
        let token = SeatToken::issue(&TEST_KEYS.1, Some(0), 77, crate::unix_now(), 3_600).unwrap();
        let address = SocketAddr::from(([127, 0, 0, 1], 4000));
        let auth = credentials_with_rules(address, TEST_KEYS.0, &token, rules).unwrap();
        join_local(&mut cli, &mut srv, auth).unwrap();

        let far = PositionMm([
            at.0[0] + 4 * crate::AOI_CELL_MM * crate::AOI_RADIUS_CELLS,
            0,
            at.0[2],
        ]);
        srv.world_mut()
            .resource_scope(|world, mut zone: Mut<ZoneServer>| {
                zone.cells.spawn(world, Who::Wildlife(3), region, at);
                zone.cells.spawn(world, Who::Wildlife(4), region, far);
            });
        for _ in 0..30 {
            srv.update();
            cli.update();
        }
        let poses = ZoneView::read(&mut cli).poses;
        assert_eq!(poses.get(&Who::Wildlife(3)), Some(&at));
        assert_eq!(poses.get(&Who::Wildlife(4)), None);
        assert!(poses.contains_key(&Who::Actor(0)));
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
                option: elnath_core::craft_session::StepOption::None,
                catalyst: elnath_core::craft_session::Catalyst::None,
            },
            RegionIntent::AdvanceClass {
                class: elnath_core::CLASS_VANGUARD,
                confirm: false,
            },
            RegionIntent::SetFocus {
                slot: 0,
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

    fn wire_len(v: &impl serde::Serialize) -> usize {
        let mut buf = [0u8; 4096];
        bevy_replicon::postcard::to_slice(v, &mut buf)
            .unwrap()
            .len()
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
        let (mut previous_bytes, mut sampled_bytes) = (0, 0);
        for tick in 1..=240u64 {
            walk(&mut zone);
            assert_eq!(zone.atlas().tick(), tick);
            zone.publish(world);
            let stamp = world.get::<ZoneStamp>(zone.stamp).unwrap();
            assert_eq!(stamp.tick, tick);
            let sampled = tick - tick % ZoneServer::DIGEST_CADENCE_TICKS;
            assert_eq!(zone.metrics().digest_tick, Some(sampled));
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
                assert!(stamp.digest.is_empty(), "stale digest at tick {tick}");
            }
            assert_eq!(
                zone.latest_digest(),
                Some((sampled, last_recomputed_digest.as_str()))
            );
            previous_bytes += wire_len(&ZoneStamp {
                digest: last_recomputed_digest.clone(),
                ..stamp.clone()
            });
            sampled_bytes += wire_len(stamp);
            assert_eq!(
                zone.digest_computations(),
                expected_computations,
                "computation count at tick {tick}"
            );
        }
        // Over 240 ticks (4 s), only tick 0 + 4 boundary ticks = 5 digests computed.
        assert_eq!(zone.digest_computations(), 5);
        assert_eq!(previous_bytes - sampled_bytes, (240 - 4) * 64);
        eprintln!("240 stamps in bytes: {previous_bytes} -> {sampled_bytes}");

        // Pausing mid-second triggers an immediate exact refresh without extra churn.
        walk(&mut zone);
        zone.publish(world);
        assert_eq!(zone.atlas().tick(), 241);
        assert_eq!(zone.digest_computations(), 5);
        zone.pause(true);
        zone.publish(world);
        assert_eq!(zone.digest_computations(), 6);
        assert_eq!(zone.metrics().digest_tick, Some(241));
        assert_eq!(
            world.get::<ZoneStamp>(zone.stamp).unwrap().digest,
            zone.atlas().digest().unwrap()
        );
        // Subsequent paused publishes at the same tick do not recompute.
        zone.pause(true);
        zone.publish(world);
        assert_eq!(zone.digest_computations(), 6);
    }

    #[test]
    fn off_cadence_digest_tick_survives_resume_until_the_next_sample() {
        let (mut app, mut zone) = zone_of(Atlas::new(42, 1, empty_land).unwrap());
        zone.stop_recording();
        walk(&mut zone);
        zone.pause(true);
        zone.publish(app.world_mut());
        let exact = zone.atlas().digest().unwrap();
        zone.pause(false);
        for tick in 2..ZoneServer::DIGEST_CADENCE_TICKS {
            walk(&mut zone);
            zone.publish(app.world_mut());
            let stamp = app.world().get::<ZoneStamp>(zone.stamp).unwrap();
            assert_eq!(stamp.tick, tick);
            assert!(stamp.digest.is_empty());
            assert_eq!(zone.metrics().digest_tick, Some(1));
            assert_eq!(zone.latest_digest(), Some((1, exact.as_str())));
        }
        walk(&mut zone);
        zone.publish(app.world_mut());
        assert_eq!(zone.metrics().digest_tick, Some(60));
        assert_eq!(zone.digest_computations(), 3);
    }

    #[test]
    fn owner_tick_ack_size_and_60_tick_walking_egress_reduction_with_client_parity() {
        use crate::{
            MAX_OWNER_TICK_ACK_BYTES, Owner, OwnerLedgerDelta, OwnerTickAck, ZoneView, client,
            credentials_with_rules, join_local, submit,
        };
        use bevy_time::TimeUpdateStrategy;

        fn assert_owner_parity(client: &OwnerState, server: &OwnerState, context: &str) {
            use elnath_core::Skill::*;
            assert_eq!(client.slot, server.slot, "{context}: slot");
            assert_eq!(client.body, server.body, "{context}: body");
            assert_eq!(client.seq, server.seq, "{context}: seq");
            assert_eq!(client.remaining, server.remaining, "{context}: remaining");
            assert_eq!(client.region, server.region, "{context}: region");
            assert_eq!(client.inventory, server.inventory, "{context}: inventory");
            assert_eq!(
                client.expedition, server.expedition,
                "{context}: expedition"
            );
            for skill in [Foraging, Smithing, Pottery, Athletics, Alchemy, Cooking] {
                assert_eq!(
                    client.skills.xp(skill),
                    server.skills.xp(skill),
                    "{context}: skill {skill:?} xp"
                );
                assert_eq!(
                    client.skills.level(skill),
                    server.skills.level(skill),
                    "{context}: skill {skill:?} level"
                );
            }
            assert_eq!(
                client.disciplines, server.disciplines,
                "{context}: disciplines"
            );
            assert_eq!(client.boosts, server.boosts, "{context}: boosts");
            assert_eq!(
                client.commissions, server.commissions,
                "{context}: commissions"
            );
            assert_eq!(client.material, server.material, "{context}: material");
            assert_eq!(
                client.work_ticks, server.work_ticks,
                "{context}: work_ticks"
            );
            assert_eq!(client.met, server.met, "{context}: met");
            assert_eq!(client.task, server.task, "{context}: task");
            assert_eq!(client.rejected, server.rejected, "{context}: rejected");
            assert_eq!(client.help, server.help, "{context}: help");
        }

        // 1. Verify OwnerTickAck bit-packing round-trip and <= 24 B serialized budget
        //    across realistic high-tick, mid-dodge, and walking payloads.
        //    Warm up 600 ticks of gathering (matching `net_perf::owner_state`) so the
        //    player carries a realistic multi-item pack before walking.
        let mut atlas = Atlas::new(42, 2, elnath_worldgen::generate).unwrap();
        for _ in 0..600 {
            atlas
                .step(&[RegionIntent::Gather, RegionIntent::Move([0, 0, 0])])
                .unwrap();
        }
        // Trigger a dodge so stamina & dodge fields are non-default.
        atlas
            .step(&[RegionIntent::Dodge([1, 0]), RegionIntent::Move([0, 0, 0])])
            .unwrap();
        let (region, _at) = atlas.whereabouts(0).unwrap();
        let sim = atlas.region(region).unwrap();
        let dodge_ack = OwnerTickAck::new(
            216_000,
            1_024,
            599,
            sim.actor_body(0).unwrap(),
            sim.stamina(0),
            sim.dodge(0),
            5,
        );
        assert_eq!(dodge_ack.stamina(), sim.stamina(0).unwrap().current());
        assert_eq!(
            dodge_ack.stamina_regen_delay(),
            sim.stamina(0).unwrap().regen_delay()
        );
        assert_eq!(
            dodge_ack.dodge_remaining_ticks(),
            sim.dodge(0).unwrap().remaining_ticks()
        );
        assert_eq!(
            dodge_ack.dodge_invulnerable(),
            sim.dodge(0).unwrap().invulnerable_ticks() > 0
        );
        assert_eq!(dodge_ack.region_epoch(), 5);
        assert!(
            wire_len(&dodge_ack) <= MAX_OWNER_TICK_ACK_BYTES,
            "dodge OwnerTickAck wire size {} > {MAX_OWNER_TICK_ACK_BYTES}",
            wire_len(&dodge_ack)
        );

        // Let dodge and stamina recovery finish so actor 0 can walk steadily for 60 ticks.
        for _ in 0..120 {
            atlas.step(&[IDLE, IDLE]).unwrap();
        }
        // Prime initial seat state (initial full OwnerState sync).
        let mut seat = Seat::default();
        let orders = |atlas: &Atlas, region: RegionCoord| -> Vec<Option<Commission>> {
            let sim = atlas.region(region).unwrap();
            (0..sim.residents().len())
                .map(|i| sim.commission(i))
                .collect()
        };
        let (r0, p0) = atlas.whereabouts(0).unwrap();
        let init_orders = orders(&atlas, r0);
        let init_update = seat
            .refresh_update(&atlas, atlas.region(r0).unwrap(), 0, (r0, p0), &init_orders)
            .unwrap();
        assert!(matches!(init_update, OwnerUpdate::Full(_)));
        let mut client_owner = Owner::default();
        client_owner.state = seat.sent.clone();

        // 2. Measure 60 ticks of walking S->C bytes: split vs full OwnerState every tick.
        seat.accept_submission(Submit {
            seq: 1,
            intent: RegionIntent::Move([75, 0, 0]),
            ticks: 60,
        });
        let mut split_bytes: usize = 0;
        let mut full_bytes: usize = 0;
        let mut tick_acks: usize = 0;
        let mut unreliable_acks: usize = 0;
        let mut ledger_deltas: usize = 0;
        for step_idx in 0..60u32 {
            // Alternate direction every 15 ticks so the actor stays on the same material patch.
            let dx = if (step_idx / 15) % 2 == 0 { 75 } else { -75 };
            let hold = seat.hold.as_mut().unwrap();
            hold.ticks -= 1;
            if hold.ticks == 0 {
                seat.hold = None;
            }
            atlas.step(&[RegionIntent::Move([dx, 0, 0]), IDLE]).unwrap();
            let (r, p) = atlas.whereabouts(0).unwrap();
            let sim = atlas.region(r).unwrap();
            let ord = orders(&atlas, r);
            let expected_full = built(&seat, &atlas, 0);
            full_bytes += wire_len(&expected_full);

            match seat.refresh_update(&atlas, sim, 0, (r, p), &ord) {
                Some(OwnerUpdate::TickAck { ack, reliable }) => {
                    let bytes = wire_len(&ack);
                    assert!(
                        bytes <= MAX_OWNER_TICK_ACK_BYTES,
                        "tick {step_idx}: OwnerTickAck serialized to {bytes} B (> {MAX_OWNER_TICK_ACK_BYTES})"
                    );
                    split_bytes += bytes;
                    tick_acks += 1;
                    if !reliable {
                        unreliable_acks += 1;
                    }
                    client_owner.apply_tick_ack(ack);
                }
                Some(OwnerUpdate::LedgerDelta(delta)) => {
                    split_bytes += wire_len(&*delta);
                    ledger_deltas += 1;
                    client_owner.apply_ledger_delta(*delta);
                }
                Some(OwnerUpdate::Full(full)) => {
                    split_bytes += wire_len(full);
                    client_owner.state = Some(full.clone());
                }
                None => {}
            }
            // Full observable OwnerState parity on every single tick!
            assert_owner_parity(
                client_owner.state.as_ref().unwrap(),
                &expected_full,
                &format!("walking tick {step_idx}"),
            );
        }
        assert_eq!(
            tick_acks, 59,
            "expected 59 compact unreliable OwnerTickAcks"
        );
        assert_eq!(unreliable_acks, 59, "expected 59 unreliable walking acks");
        assert_eq!(
            ledger_deltas, 1,
            "expected 1 reliable settling OwnerLedgerDelta carrying authoritative stride"
        );
        // Require >= 85% S->C byte reduction vs full OwnerState every tick.
        assert!(
            split_bytes * 100 <= full_bytes * 15,
            "walking egress reduction < 85%: split={split_bytes} B vs full={full_bytes} B ({:.1}% cut)",
            100.0 * (1.0 - split_bytes as f64 / full_bytes as f64)
        );
        let _ = std::hint::black_box(OwnerLedgerDelta {
            dirty: 0,
            ack: dodge_ack,
            region: None,
            inventory: None,
            expedition: None,
            skills: None,
            disciplines: None,
            boosts: None,
            commissions: None,
            material: None,
            work_ticks: None,
            met: None,
            task: None,
            rejected: None,
            help: None,
            mastery: None,
            board: None,
            plot_sites: None,
        });

        // 3. Live Lightyear server + client integration parity check across walking + gather.
        let live_atlas = Atlas::new(42, 2, elnath_worldgen::generate).unwrap();
        let rules = live_atlas.rules_digest();
        let mut srv = server(live_atlas, TEST_KEYS.0, TEST_KEYS.1, None);
        let mut live_zone = srv.world_mut().resource_mut::<ZoneServer>();
        live_zone.restore_revision(REVISION);
        srv.insert_resource(TimeUpdateStrategy::ManualDuration(TICK));
        srv.finish();
        srv.cleanup();

        let mut cli = client();
        cli.insert_resource(TimeUpdateStrategy::ManualDuration(TICK));
        cli.finish();
        cli.cleanup();

        let tok = SeatToken::issue(&TEST_KEYS.1, Some(0), 77, crate::unix_now(), 3_600).unwrap();
        let auth = credentials_with_rules(
            SocketAddr::from(([127, 0, 0, 1], 4000)),
            TEST_KEYS.0,
            &tok,
            rules,
        )
        .unwrap();
        join_local(&mut cli, &mut srv, auth).unwrap();
        for _ in 0..30 {
            srv.update();
            cli.update();
        }
        assert!(ZoneView::read(&mut cli).owner.is_some());

        // Walk 60 ticks over Lightyear, then verify exact client OwnerState parity with server.
        let walk_seq = submit(&mut cli, RegionIntent::Move([75, 0, 0]), 60).unwrap();
        for _ in 0..80 {
            srv.update();
            cli.update();
        }
        let view = ZoneView::read(&mut cli);
        let client_state = view.owner.as_ref().unwrap();
        let zone = srv.world().resource::<ZoneServer>();
        let server_state = built(&zone.seats[0], zone.atlas(), 0);
        assert_eq!(client_state.seq, walk_seq);
        assert_eq!(client_state.remaining, 0);
        assert_owner_parity(client_state, &server_state, "live Lightyear walk");
        assert_eq!(
            client_state.skills, server_state.skills,
            "settled walk must match exact authoritative Skills including stride_mm"
        );
        assert!(cli.world().resource::<Owner>().last_ack.is_some());

        // Now trigger a ledger change (Gather) and confirm OwnerLedgerDelta syncs exact parity.
        let gather_seq = submit(&mut cli, RegionIntent::Gather, 200).unwrap();
        for _ in 0..220 {
            srv.update();
            cli.update();
        }
        let view_after = ZoneView::read(&mut cli);
        let client_after = view_after.owner.as_ref().unwrap();
        let zone_after = srv.world().resource::<ZoneServer>();
        let server_after = built(&zone_after.seats[0], zone_after.atlas(), 0);
        assert_eq!(client_after.seq, gather_seq);
        assert_eq!(client_after, &server_after);
        assert!(
            !client_after.inventory.items().is_empty(),
            "inventory delta should have replicated gathered item"
        );
    }

    #[test]
    fn zone_server_graceful_60s_drain_rejects_logins_freezes_orders_and_flushes_commits() {
        use crate::persistence::{
            commit_worker::{CommitWorker, CommitWorkerConfig},
            tx_store::{Delivery, Snapshot, StoreError, TransactionalStore},
        };
        use crate::{DRAIN_BUDGET_TICKS, DrainConfig, DrainPhase, commit_repairs};
        use bevy_time::TimeUpdateStrategy;
        use elnath_core::{Actor, Command, Intent, Receipt};
        use std::num::{NonZeroU32, NonZeroUsize};
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
            mpsc,
        };

        struct GatedStore {
            committed: Arc<AtomicUsize>,
            entered: mpsc::Sender<u64>,
            gate: Mutex<mpsc::Receiver<()>>,
        }
        impl TransactionalStore for GatedStore {
            fn commit(&self, delivery: Delivery) -> Result<Receipt, StoreError> {
                let _ = self.entered.send(delivery.command.id);
                let _ = self
                    .gate
                    .lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(10));
                self.committed.fetch_add(1, Ordering::SeqCst);
                Ok(delivery.receipt)
            }
            fn reverse(&self, _: u64) -> Result<u64, StoreError> {
                unreachable!()
            }
            fn snapshot(&self) -> Result<Snapshot, StoreError> {
                unreachable!()
            }
        }

        // Build a server with a seated client and a gated CommitWorker with 1 pending repair.
        let mut app = server(
            Atlas::new(42, 2, empty_land).unwrap(),
            TEST_KEYS.0,
            TEST_KEYS.1,
            None,
        );
        app.insert_resource(TimeUpdateStrategy::ManualDuration(TICK));
        app.finish();
        app.cleanup();

        let committed = Arc::new(AtomicUsize::new(0));
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let store = GatedStore {
            committed: committed.clone(),
            entered: entered_tx,
            gate: Mutex::new(release_rx),
        };
        let mut worker = CommitWorker::spawn(
            store,
            CommitWorkerConfig {
                queue: NonZeroUsize::new(8).unwrap(),
                max_attempts: NonZeroU32::new(1).unwrap(),
                retry_pause: Duration::ZERO,
            },
        )
        .unwrap();
        // Queue a pending transaction before attaching to ZoneServer so FlushCommitWorker
        // must wait on a real in-flight CommitWorker commit.
        worker
            .try_submit(crate::persistence::commit_worker::CommitRequest {
                delivery: Delivery {
                    command: Command {
                        actor: Actor::A,
                        id: 1,
                        action: Intent::Deliver,
                    },
                    crate_id: 1,
                    receipt: Receipt {
                        carrier: Actor::A,
                        maker: None,
                        tick: 1,
                    },
                },
            })
            .unwrap();
        assert_eq!(entered_rx.recv_timeout(Duration::from_secs(5)).unwrap(), 1);
        commit_repairs(&mut app, worker);

        // Seat client 0 before drain starts.
        let now = crate::unix_now();
        let tok0 = SeatToken::issue(&TEST_KEYS.1, Some(0), 10, now, 3_600)
            .unwrap()
            .user_data();
        let link0 = app
            .world_mut()
            .spawn((Connected, RemoteId(PeerId::Netcode(10))))
            .id();
        {
            let mut zone = app.world_mut().remove_resource::<ZoneServer>().unwrap();
            assert_eq!(
                zone.seat(app.world_mut(), link0, PeerId::Netcode(10), Some(&tok0)),
                Ok(0)
            );
            // Begin drain with standard 60 s (3,600-tick) budget; duplicate call is idempotent.
            assert!(zone.begin_drain());
            assert!(!zone.begin_drain());
            assert!(!zone.begin_drain_with_config(DrainConfig {
                total_budget_ticks: 10,
                ..DrainConfig::default()
            }));
            assert_eq!(zone.drain_phase(), DrainPhase::StopNewLogins);
            assert_eq!(zone.drain().config().total_budget_ticks, DRAIN_BUDGET_TICKS);

            // New login during drain is rejected cleanly.
            let tok1 = SeatToken::issue(&TEST_KEYS.1, Some(1), 11, now, 3_600)
                .unwrap()
                .user_data();
            let link1 = app.world_mut().spawn_empty().id();
            assert_eq!(
                zone.seat(app.world_mut(), link1, PeerId::Netcode(11), Some(&tok1)),
                Err(Refusal::ZoneFull)
            );
            assert_eq!(zone.drain().refused_logins(), 1);
            assert!(!zone.connected(1));
            app.world_mut().insert_resource(zone);
        }

        // Advance through StopNewLogins (300 fixed ticks; frame 0 has delta=0 in Bevy ManualDuration).
        for _ in 0..301 {
            app.update();
        }
        {
            let mut zone = app.world_mut().resource_mut::<ZoneServer>();
            assert_eq!(zone.drain_phase(), DrainPhase::FreezeOrderBook);
            assert!(zone.is_order_book_frozen());
            // Order-book / market mutation intent is rejected while frozen.
            zone.seats[0].accept_submission(Submit {
                seq: 1,
                ticks: 1,
                intent: RegionIntent::Barter {
                    payment: [0, 1],
                    wanted: ItemKind::Ore,
                },
            });
        }
        app.update();
        {
            let zone = app.world().resource::<ZoneServer>();
            assert_eq!(zone.drain().frozen_orders_rejected(), 1);
            assert_eq!(
                zone.seats[0].rejected.as_ref().map(|r| r.reason.as_str()),
                Some("Shard draining: order book frozen")
            );
        }

        // Advance remaining FreezeOrderBook ticks -> enters FlushCommitWorker and holds
        // because the gated commit is still in flight (pending_commits == 1).
        for _ in 0..350 {
            app.update();
        }
        {
            let zone = app.world().resource::<ZoneServer>();
            assert_eq!(zone.drain_phase(), DrainPhase::FlushCommitWorker);
            assert!(!zone.drain().commits_flushed());
            assert_eq!(zone.commit_stats().unwrap().waiting, 1);
            assert!(
                zone.connected(0),
                "must not disconnect before commits flush"
            );
        }

        // Release the commit store gate: transaction commits with 0 lost items.
        release_tx.send(()).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while app.world().resource::<ZoneServer>().drain_phase() == DrainPhase::FlushCommitWorker {
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for CommitWorker flush"
            );
            app.update();
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(committed.load(Ordering::SeqCst), 1);
        {
            let zone = app.world().resource::<ZoneServer>();
            assert_eq!(zone.drain_phase(), DrainPhase::DisconnectClean);
            assert!(zone.drain().commits_flushed());
            assert_eq!(zone.commit_stats().unwrap().waiting, 0);
        }

        // Advance through DisconnectClean grace window -> forces clean disconnect -> Drained.
        for _ in 0..305 {
            if app.world().resource::<ZoneServer>().is_drained() {
                break;
            }
            app.update();
        }
        let zone = app.world().resource::<ZoneServer>();
        assert_eq!(zone.drain_phase(), DrainPhase::Drained);
        assert!(zone.is_drained());
        assert!(!zone.connected(0));
        assert_eq!(zone.drain().disconnected_clients(), 1);
        assert!(zone.drain().elapsed_ticks() <= DRAIN_BUDGET_TICKS);
        assert!(!zone.drain().budget_exceeded());
        assert_eq!(zone.commit_stats().unwrap().waiting, 0);
        assert_eq!(committed.load(Ordering::SeqCst), 1);
        assert_eq!(app.should_exit(), Some(AppExit::Success));
    }

    #[test]
    fn a_zone_refuses_links_fenced_to_another_world_or_a_later_generation() {
        let (mut app, mut zone) = zone(2);
        let world = app.world_mut();
        assert!(!zone.world_id().is_unbound());
        zone.restore_revision(REVISION);
        let rules = zone.atlas().rules_digest();
        let now = crate::unix_now();
        let mut join = |client: u64, fence| {
            let token = SeatToken::issue(&TEST_KEYS.1, None, client, now, 60).unwrap();
            let link = world.spawn_empty().id();
            let data = token.user_data_with_fence(rules, fence);
            zone.seat(world, link, PeerId::Netcode(client), Some(&data))
        };
        let exact = WorldFence::at_least(REVISION);
        let later = WorldFence {
            min_generation: REVISION.generation + 1,
            ..exact
        };
        let other = WorldFence {
            world_id: WorldInstanceId::from_bytes([8; 16]),
            min_generation: 0,
        };
        assert_eq!(join(1, later), Err(Refusal::StaleWorld));
        assert_eq!(join(1, other), Err(Refusal::WrongWorld));
        // Neither refusal took a seat from the two that fit.
        assert_eq!(join(1, exact), Ok(0));
        assert_eq!(join(2, WorldFence::default()), Ok(1));
    }

    #[test]
    fn protocol_14_token_and_handshake_are_refused_by_protocol_15_server() {
        assert_eq!(PROTOCOL_ID, 0x454C_4E41_5448_000F);
        let (mut app, mut zone) = zone(2);
        let world = app.world_mut();
        let now = crate::unix_now();
        // A token that claims Protocol 14 fails the MAC, which covers the protocol.
        let p14_bytes = {
            let mut b = SeatToken::issue(&TEST_KEYS.1, Some(0), 91, now, 3_600)
                .unwrap()
                .to_bytes();
            b[..8].copy_from_slice(&0x454C_4E41_5448_000Eu64.to_le_bytes());
            b
        };
        let p14_tampered = SeatToken::from_bytes(&p14_bytes).unwrap();
        assert_eq!(
            p14_tampered.verify(&TEST_KEYS.1, 91, now),
            Err(Refusal::Forged)
        );
        // The handshake refuses it too, before any seat is taken.
        let rules = zone.atlas().rules_digest();
        let refused = world.spawn_empty().id();
        assert_eq!(
            zone.seat(
                world,
                refused,
                PeerId::Netcode(91),
                Some(&p14_tampered.user_data_with_rules(rules))
            ),
            Err(Refusal::Forged)
        );
        assert!(zone.seats.iter().all(|seat| seat.owner.is_none()));
        // Validly signed Protocol 15 token admits cleanly.
        let p15 = SeatToken::issue(&TEST_KEYS.1, Some(0), 91, now, 3_600).unwrap();
        let link = world.spawn_empty().id();
        assert_eq!(
            zone.seat(
                world,
                link,
                PeerId::Netcode(91),
                Some(&p15.user_data_with_rules(rules))
            ),
            Ok(0)
        );
    }

    #[test]
    fn dropped_and_reordered_direction_reversal_converges_authoritative_stride() {
        use crate::Owner;

        let mut atlas = Atlas::new(42, 1, empty_land).unwrap();
        let mut seat = Seat::default();
        let orders = |atlas: &Atlas, region: RegionCoord| -> Vec<Option<Commission>> {
            let sim = atlas.region(region).unwrap();
            (0..sim.residents().len())
                .map(|i| sim.commission(i))
                .collect()
        };
        let (r0, p0) = atlas.whereabouts(0).unwrap();
        let init_ord = orders(&atlas, r0);
        let init = seat
            .refresh_update(&atlas, atlas.region(r0).unwrap(), 0, (r0, p0), &init_ord)
            .unwrap();
        assert!(matches!(init, OwnerUpdate::Full(_)));
        let mut client_owner = Owner::default();
        client_owner.state = seat.sent.clone();
        let start_pos = client_owner.state.as_ref().unwrap().body.position;

        // Walk 10 ticks east (+75 mm) then 10 ticks west (-75 mm) back to start X/Z,
        // dropping all intermediate unreliable OwnerTickAcks and replaying a stale
        // out-of-order ack AFTER reliable settlement.
        seat.accept_submission(Submit {
            seq: 1,
            intent: RegionIntent::Move([75, 0, 0]),
            ticks: 20,
        });
        let mut dropped_early_ack: Option<OwnerTickAck> = None;
        let mut settled_deltas = 0usize;
        for step_idx in 0..20u32 {
            let dx = if step_idx < 10 { 75 } else { -75 };
            let hold = seat.hold.as_mut().unwrap();
            hold.ticks -= 1;
            if hold.ticks == 0 {
                seat.hold = None;
            }
            atlas.step(&[RegionIntent::Move([dx, 0, 0])]).unwrap();
            let (r, p) = atlas.whereabouts(0).unwrap();
            let sim = atlas.region(r).unwrap();
            let ord = orders(&atlas, r);
            match seat.refresh_update(&atlas, sim, 0, (r, p), &ord) {
                Some(OwnerUpdate::TickAck { ack, reliable }) => {
                    assert!(!reliable);
                    // Simulate 100% unreliable packet loss during reversal; save one to reorder later.
                    if step_idx == 5 {
                        dropped_early_ack = Some(ack);
                    }
                }
                Some(OwnerUpdate::LedgerDelta(delta)) => {
                    assert_ne!(delta.dirty & ledger_dirty::SKILLS, 0);
                    settled_deltas += 1;
                    client_owner.apply_ledger_delta(*delta);
                }
                Some(OwnerUpdate::Full(full)) => {
                    client_owner.state = Some(full.clone());
                }
                None => {}
            }
        }
        assert_eq!(settled_deltas, 1);
        let server_state = built(&seat, &atlas, 0);
        // Actor returned to start horizontal [X, Z] (0 mm endpoint displacement), yet
        // authoritative stride recorded all 1,500 mm walked.
        assert_eq!(
            [
                server_state.body.position.0[0],
                server_state.body.position.0[2]
            ],
            [start_pos.0[0], start_pos.0[2]]
        );
        assert_ne!(server_state.skills, Skills::default());
        assert_eq!(
            client_owner.state.as_ref().unwrap(),
            &server_state,
            "reliable settling OwnerLedgerDelta must restore exact authoritative stride_mm"
        );
        // A late, reordered unreliable ack arriving after settlement must be ignored.
        client_owner.apply_tick_ack(dropped_early_ack.unwrap());
        assert_eq!(client_owner.state.as_ref().unwrap(), &server_state);
    }

    #[test]
    fn owner_updates_are_accepted_after_more_than_32768_idle_ticks() {
        use crate::Owner;

        /// Step once, deliver what the server sends, and count
        /// `[unreliable acks, reliable acks, deltas]`.
        fn step(
            (atlas, seat, client): (&mut Atlas, &mut Seat, &mut Owner),
            intent: RegionIntent,
            drop_unreliable: bool,
            sent: &mut [u32; 3],
        ) {
            if let Some(mut hold) = seat.hold.take() {
                hold.ticks -= 1;
                seat.hold = (hold.ticks > 0).then_some(hold);
            }
            atlas.step(&[intent]).unwrap();
            let whereabouts = atlas.whereabouts(0).unwrap();
            let sim = atlas.region(whereabouts.0).unwrap();
            match seat.refresh_update(atlas, sim, 0, whereabouts, &[]) {
                Some(OwnerUpdate::TickAck { ack, reliable }) => {
                    sent[usize::from(reliable)] += 1;
                    if reliable || !drop_unreliable {
                        client.apply_tick_ack(ack);
                    }
                }
                Some(OwnerUpdate::LedgerDelta(delta)) => {
                    sent[2] += 1;
                    client.apply_ledger_delta(*delta);
                }
                Some(OwnerUpdate::Full(full)) => client.state = Some(full.clone()),
                None => {}
            }
        }

        const IDLE_TICKS: u32 = 33_000;
        let mut atlas = Atlas::new(42, 1, empty_land).unwrap();
        let (mut seat, mut client) = (Seat::default(), Owner::default());
        let mut idle = [0; 3];
        // Round 0 sets the client's tick. Round 1 must accept the first
        // unreliable ack after the idle span, round 2 only the reliable settlement.
        for round in 0..3u32 {
            let drop_unreliable = round == 2;
            let intent = RegionIntent::Move([75, 0, 0]);
            if round == 0 {
                step(
                    (&mut atlas, &mut seat, &mut client),
                    IDLE,
                    false,
                    &mut [0; 3],
                );
            }
            seat.accept_submission(Submit {
                seq: round + 1,
                intent,
                ticks: 2,
            });
            let before = client.state.clone().unwrap().body.position;
            let mut sent = [0; 3];
            step(
                (&mut atlas, &mut seat, &mut client),
                intent,
                drop_unreliable,
                &mut sent,
            );
            assert_eq!(
                sent,
                [1, 0, 0],
                "round {round}: the first step is unreliable"
            );
            let state = client.state.as_ref().unwrap();
            if drop_unreliable {
                assert_eq!(state.body.position, before);
            } else {
                assert_ne!(state.body.position, before, "round {round}");
                assert_eq!(state.body, built(&seat, &atlas, 0).body, "round {round}");
            }
            step(
                (&mut atlas, &mut seat, &mut client),
                intent,
                drop_unreliable,
                &mut sent,
            );
            assert_eq!(sent, [1, 0, 1], "round {round}: settlement is a delta");
            assert_eq!(client.state, Some(built(&seat, &atlas, 0)), "round {round}");
            assert_eq!(client.last_ack, seat.last_ack, "round {round}");

            for _ in 0..IDLE_TICKS {
                step((&mut atlas, &mut seat, &mut client), IDLE, true, &mut idle);
            }
        }
        // Two keepalives per idle span, and otherwise still silent.
        assert_eq!(idle, [0, 3 * (IDLE_TICKS / OWNER_KEEPALIVE_TICKS), 0]);
    }

    #[test]
    fn terminal_stamina_and_combat_transitions_converge_under_unreliable_packet_loss() {
        use crate::Owner;

        let mut atlas = Atlas::new(42, 1, empty_land).unwrap();
        let mut seat = Seat::default();
        let orders = |atlas: &Atlas, region: RegionCoord| -> Vec<Option<Commission>> {
            let sim = atlas.region(region).unwrap();
            (0..sim.residents().len())
                .map(|i| sim.commission(i))
                .collect()
        };
        let (r0, p0) = atlas.whereabouts(0).unwrap();
        let init_ord = orders(&atlas, r0);
        let _ = seat
            .refresh_update(&atlas, atlas.region(r0).unwrap(), 0, (r0, p0), &init_ord)
            .unwrap();
        let mut client_owner = Owner::default();
        client_owner.state = seat.sent.clone();

        // Trigger a dodge, then idle until stamina completely regenerates to MAX_STAMINA.
        // Drop EVERY unreliable OwnerTickAck; deliver ONLY reliable OwnerLedgerDelta messages.
        seat.accept_submission(Submit {
            seq: 1,
            intent: RegionIntent::Dodge([1, 0]),
            ticks: 1,
        });
        let mut dropped_unreliable = 0usize;
        let mut reliable_combat_deltas = 0usize;
        for step_idx in 0..120u32 {
            let intent = if step_idx == 0 {
                seat.hold = None;
                RegionIntent::Dodge([1, 0])
            } else {
                IDLE
            };
            atlas.step(&[intent]).unwrap();
            let (r, p) = atlas.whereabouts(0).unwrap();
            let sim = atlas.region(r).unwrap();
            let ord = orders(&atlas, r);
            match seat.refresh_update(&atlas, sim, 0, (r, p), &ord) {
                Some(OwnerUpdate::TickAck {
                    reliable: false, ..
                }) => {
                    // Simulate total loss on UnreliableTick.
                    dropped_unreliable += 1;
                }
                Some(OwnerUpdate::TickAck {
                    ack,
                    reliable: true,
                }) => {
                    client_owner.apply_tick_ack(ack);
                }
                Some(OwnerUpdate::LedgerDelta(delta)) => {
                    if (delta.dirty & ledger_dirty::COMBAT) != 0 {
                        reliable_combat_deltas += 1;
                    }
                    client_owner.apply_ledger_delta(*delta);
                }
                Some(OwnerUpdate::Full(full)) => {
                    client_owner.state = Some(full.clone());
                }
                None => {}
            }
        }
        assert!(
            dropped_unreliable > 0,
            "intermediate regen/dodge ticks should stay unreliable"
        );
        assert!(
            reliable_combat_deltas >= 3,
            "dodge start/end, regen delay end, and stamina full must send reliable COMBAT deltas"
        );
        let final_ack = client_owner
            .last_ack
            .expect("client must receive terminal combat ack reliably");
        assert_eq!(final_ack.stamina(), elnath_core::MAX_STAMINA);
        assert_eq!(final_ack.stamina_regen_delay(), 0);
        assert_eq!(final_ack.dodge_remaining_ticks(), 0);
        assert!(!final_ack.dodge_invulnerable());
    }

    #[test]
    fn drain_freezes_expedition_repairs_and_rejects_commit_producing_actions() {
        use crate::{DrainConfig, DrainPhase};
        use bevy_time::TimeUpdateStrategy;

        let mut app = server(
            Atlas::new(42, 2, empty_land).unwrap(),
            TEST_KEYS.0,
            TEST_KEYS.1,
            None,
        );
        app.insert_resource(TimeUpdateStrategy::ManualDuration(TICK));
        app.finish();
        app.cleanup();

        let now = crate::unix_now();
        let tok0 = SeatToken::issue(&TEST_KEYS.1, Some(0), 20, now, 3_600)
            .unwrap()
            .user_data();
        let link0 = app
            .world_mut()
            .spawn((Connected, RemoteId(PeerId::Netcode(20))))
            .id();
        {
            let mut zone = app.world_mut().remove_resource::<ZoneServer>().unwrap();
            assert_eq!(
                zone.seat(app.world_mut(), link0, PeerId::Netcode(20), Some(&tok0)),
                Ok(0)
            );
            assert!(zone.begin_drain_with_config(DrainConfig {
                total_budget_ticks: 60,
                stop_logins_ticks: 2,
                freeze_order_book_ticks: 3,
                disconnect_grace_ticks: 5,
            }));
            app.world_mut().insert_resource(zone);
        }
        // Advance into FreezeOrderBook.
        for _ in 0..3 {
            app.update();
        }
        let rev_before = app
            .world()
            .resource::<ZoneServer>()
            .atlas()
            .expedition_revision();
        {
            let mut zone = app.world_mut().resource_mut::<ZoneServer>();
            assert_eq!(zone.drain_phase(), DrainPhase::FreezeOrderBook);
            assert!(zone.are_commits_frozen());
            zone.seats[0].accept_submission(Submit {
                seq: 1,
                ticks: 1,
                intent: RegionIntent::Expedition {
                    id: 1,
                    action: elnath_core::Intent::Join,
                },
            });
        }
        app.update();
        {
            let zone = app.world().resource::<ZoneServer>();
            assert_eq!(zone.atlas().expedition_revision(), rev_before);
            assert_eq!(
                zone.seats[0].rejected.as_ref().map(|r| r.reason.as_str()),
                Some("Shard draining: commits frozen")
            );
        }
        // Advance into DisconnectClean and try another expedition repair during disconnect grace.
        for _ in 0..4 {
            app.update();
        }
        {
            let mut zone = app.world_mut().resource_mut::<ZoneServer>();
            assert_eq!(zone.drain_phase(), DrainPhase::DisconnectClean);
            zone.seats[0].accept_submission(Submit {
                seq: 2,
                ticks: 1,
                intent: RegionIntent::Expedition {
                    id: 2,
                    action: elnath_core::Intent::Deliver,
                },
            });
        }
        app.update();
        {
            let zone = app.world().resource::<ZoneServer>();
            assert_eq!(zone.atlas().expedition_revision(), rev_before);
            assert_eq!(
                zone.seats[0].rejected.as_ref().map(|r| r.reason.as_str()),
                Some("Shard draining: commits frozen")
            );
        }
    }

    #[test]
    fn permanent_store_refusal_during_drain_fails_instead_of_reporting_drained() {
        use crate::persistence::{
            commit_worker::{CommitWorker, CommitWorkerConfig},
            tx_store::{Delivery, Snapshot, StoreError, TransactionalStore},
        };
        use crate::{DrainConfig, DrainOutcome, DrainPhase, commit_repairs};
        use bevy_time::TimeUpdateStrategy;
        use elnath_core::{Actor, Command, Intent, Receipt};
        use std::num::{NonZeroU32, NonZeroUsize};

        struct RefusingStore;
        impl TransactionalStore for RefusingStore {
            fn commit(&self, _: Delivery) -> Result<Receipt, StoreError> {
                Err(StoreError::Rejected("constraint-violation".into()))
            }
            fn reverse(&self, _: u64) -> Result<u64, StoreError> {
                unreachable!()
            }
            fn snapshot(&self) -> Result<Snapshot, StoreError> {
                unreachable!()
            }
        }

        let mut app = server(
            Atlas::new(42, 1, empty_land).unwrap(),
            TEST_KEYS.0,
            TEST_KEYS.1,
            None,
        );
        app.insert_resource(TimeUpdateStrategy::ManualDuration(TICK));
        app.finish();
        app.cleanup();

        let mut worker = CommitWorker::spawn(
            RefusingStore,
            CommitWorkerConfig {
                queue: NonZeroUsize::new(4).unwrap(),
                max_attempts: NonZeroU32::new(1).unwrap(),
                retry_pause: Duration::ZERO,
            },
        )
        .unwrap();
        worker
            .try_submit(crate::persistence::commit_worker::CommitRequest {
                delivery: Delivery {
                    command: Command {
                        actor: Actor::A,
                        id: 9,
                        action: Intent::Deliver,
                    },
                    crate_id: 1,
                    receipt: Receipt {
                        carrier: Actor::A,
                        maker: None,
                        tick: 9,
                    },
                },
            })
            .unwrap();
        commit_repairs(&mut app, worker);
        assert!(
            app.world_mut()
                .resource_mut::<ZoneServer>()
                .begin_drain_with_config(DrainConfig {
                    total_budget_ticks: 60,
                    stop_logins_ticks: 2,
                    freeze_order_book_ticks: 2,
                    disconnect_grace_ticks: 2,
                })
        );

        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while app.should_exit().is_none() {
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for drain failure exit"
            );
            app.update();
            std::thread::sleep(Duration::from_millis(1));
        }

        let zone = app.world().resource::<ZoneServer>();
        assert_eq!(zone.drain_phase(), DrainPhase::Failed);
        assert_eq!(zone.drain_outcome(), DrainOutcome::Failed);
        assert!(zone.is_drain_failed());
        assert!(!zone.is_drained());
        assert!(!zone.drain().commits_flushed());
        assert_eq!(zone.commit_stats().unwrap().refused, 1);
        assert_eq!(zone.commit_stats().unwrap().waiting, 0);
        assert!(zone.fault().is_some());
        assert!(
            app.should_exit().is_some_and(|e| e.is_error()),
            "refused commit during drain must exit with AppExit::error(), not Success"
        );
    }

    #[test]
    fn crossing_clears_help_reconciles_skills_and_advances_epoch_without_duplicates() {
        let (mut app, mut zone) = zone_of(Atlas::new(8, 1, village::village).unwrap());
        let world = app.world_mut();
        let link = world.spawn_empty().id();
        let token = SeatToken::issue(&TEST_KEYS.1, Some(0), 5, crate::unix_now(), 60)
            .unwrap()
            .user_data();
        assert_eq!(
            zone.seat(world, link, PeerId::Netcode(5), Some(&token)),
            Ok(0)
        );
        // Initial full sync at region_epoch 0.
        let initial_where = zone.atlas.whereabouts(0).unwrap();
        let initial_sim = zone.atlas.region(initial_where.0).unwrap();
        let initial = zone.seats[0].refresh_update(&zone.atlas, initial_sim, 0, initial_where, &[]);
        assert!(matches!(initial, Some(OwnerUpdate::Full(_))));
        assert_eq!(zone.seats[0].region_epoch, 0);

        // Start walking north with a live hold, then attach a region-local help
        // reply *after* `accept_submission` (which clears `help` on new input)
        // so that only the crossing clear in `ZoneServer::step` can remove it.
        zone.seats[0].accept_submission(Submit {
            seq: 1,
            intent: RegionIntent::Move([0, 0, -75]),
            ticks: crate::MAX_HOLD_TICKS,
        });
        let stale_help = crate::HelpReply {
            resident: 0,
            line: crate::HelpLine::Favours(2),
        };
        zone.seats[0].help = Some(stale_help);
        let where_now = zone.atlas.whereabouts(0).unwrap();
        let sim_now = zone.atlas.region(where_now.0).unwrap();
        assert!(
            zone.seats[0]
                .refresh_update(&zone.atlas, sim_now, 0, where_now, &[])
                .is_some()
        );
        assert_eq!(zone.seats[0].help, Some(stale_help));

        let mut crossed_at = None;
        for _ in 0..500 {
            zone.step();
            let whereabouts = zone.atlas.whereabouts(0).unwrap();
            if whereabouts.0 != [0, 0] {
                crossed_at = Some(whereabouts);
                break;
            }
        }
        let crossed_where = crossed_at.expect("actor crossed north border");
        assert_eq!(crossed_where.0, [0, -1]);
        assert!(
            zone.seats[0].hold.is_some(),
            "hold should still be active across crossing"
        );
        assert_eq!(
            zone.seats[0].help, None,
            "crossing must clear prior region's help reply"
        );

        let sim = zone.atlas.region(crossed_where.0).unwrap();
        let update = zone.seats[0].refresh_update(&zone.atlas, sim, 0, crossed_where, &[]);
        let Some(OwnerUpdate::LedgerDelta(delta)) = update else {
            panic!("crossing must emit an OwnerLedgerDelta");
        };
        assert_ne!(delta.dirty & ledger_dirty::REGION, 0);
        assert_ne!(delta.dirty & ledger_dirty::HELP, 0);
        assert_ne!(
            delta.dirty & ledger_dirty::SKILLS,
            0,
            "crossing must reconcile authoritative stride_mm even while hold is active"
        );
        assert_eq!(
            delta.region,
            Some(Some(RegionId {
                seed: 8,
                x: 0,
                z: -1,
            }))
        );
        assert_eq!(delta.help, Some(None));
        assert_eq!(delta.ack.region_epoch(), 1);
        assert_eq!(zone.seats[0].region_epoch, 1);

        // Next tick in the new region must not re-emit REGION or bump epoch again.
        zone.step();
        let next_where = zone.atlas.whereabouts(0).unwrap();
        assert_eq!(next_where.0, [0, -1]);
        let next_sim = zone.atlas.region(next_where.0).unwrap();
        match zone.seats[0].refresh_update(&zone.atlas, next_sim, 0, next_where, &[]) {
            Some(OwnerUpdate::LedgerDelta(next_delta)) => {
                assert_eq!(next_delta.dirty & ledger_dirty::REGION, 0);
                assert_eq!(next_delta.ack.region_epoch(), 1);
            }
            Some(OwnerUpdate::TickAck { ack, .. }) => assert_eq!(ack.region_epoch(), 1),
            Some(OwnerUpdate::Full(_)) => panic!("unexpected full sync"),
            None => {}
        }
        assert_eq!(zone.seats[0].region_epoch, 1);
    }

    #[test]
    fn reconnect_after_crossing_seats_in_new_region_and_blocks_replayed_seq() {
        let (mut app, mut zone) = zone_of(Atlas::new(8, 1, village::village).unwrap());
        let world = app.world_mut();
        let token = SeatToken::issue(&TEST_KEYS.1, Some(0), 5, crate::unix_now(), 60)
            .unwrap()
            .user_data();
        let link1 = world.spawn_empty().id();
        assert_eq!(
            zone.seat(world, link1, PeerId::Netcode(5), Some(&token)),
            Ok(0)
        );
        zone.seats[0].accept_submission(Submit {
            seq: 7,
            intent: RegionIntent::Move([0, 0, -75]),
            ticks: crate::MAX_HOLD_TICKS,
        });
        for _ in 0..500 {
            zone.step();
            if zone.atlas.whereabouts(0).unwrap().0 == [0, -1] {
                break;
            }
        }
        let (new_region, new_at) = zone.atlas.whereabouts(0).unwrap();
        assert_eq!(new_region, [0, -1]);

        // Disconnect right after the crossing (even before publish) and reconnect.
        zone.seats[0].vacate(world, &mut zone.cells, zone.atlas.tick(), 1);
        zone.cells.recycle();
        let link2 = world.spawn_empty().id();
        assert_eq!(
            zone.seat(world, link2, PeerId::Netcode(5), Some(&token)),
            Ok(0)
        );
        assert_eq!(zone.seats[0].region_epoch, 0);
        assert_eq!(zone.seats[0].view, Some((new_region, cell(new_at))));
        assert_eq!(zone.seats[0].body.unwrap().region, new_region);
        assert_eq!(zone.seats[0].seq, 7);

        // Initial update on the new link is a Full snapshot in the new region at epoch 0.
        let sim = zone.atlas.region(new_region).unwrap();
        let update = zone.seats[0].refresh_update(&zone.atlas, sim, 0, (new_region, new_at), &[]);
        let Some(OwnerUpdate::Full(full)) = update else {
            panic!("reconnect must emit Full owner state");
        };
        assert_eq!(
            full.region,
            Some(RegionId {
                seed: 8,
                x: 0,
                z: -1,
            })
        );
        assert_eq!(full.seq, 7);
        assert_eq!(full.remaining, 0);

        // Replaying the crossing submission (seq <= 7) must be ignored.
        zone.seats[0].accept_submission(Submit {
            seq: 7,
            intent: RegionIntent::Move([-75, 0, 0]),
            ticks: 10,
        });
        assert_eq!(zone.seats[0].hold, None);
        zone.seats[0].accept_submission(Submit {
            seq: 6,
            intent: RegionIntent::Move([-75, 0, 0]),
            ticks: 10,
        });
        assert_eq!(zone.seats[0].hold, None);
    }

    #[test]
    fn refused_border_crossing_preserves_region_epoch_and_clears_hold() {
        let atlas = Atlas::new(8, 1, |id| {
            if id.x == 0 && id.z == 0 {
                village::village(id).map_err(|_| "encode")
            } else {
                Err("barred neighbour")
            }
        })
        .unwrap();
        let (mut app, mut zone) = zone_of(atlas);
        let world = app.world_mut();
        let link = world.spawn_empty().id();
        let token = SeatToken::issue(&TEST_KEYS.1, Some(0), 5, crate::unix_now(), 60)
            .unwrap()
            .user_data();
        assert_eq!(
            zone.seat(world, link, PeerId::Netcode(5), Some(&token)),
            Ok(0)
        );
        let initial_where = zone.atlas.whereabouts(0).unwrap();
        let initial_sim = zone.atlas.region(initial_where.0).unwrap();
        assert!(matches!(
            zone.seats[0].refresh_update(&zone.atlas, initial_sim, 0, initial_where, &[]),
            Some(OwnerUpdate::Full(_))
        ));

        zone.seats[0].accept_submission(Submit {
            seq: 1,
            intent: RegionIntent::Move([0, 0, -75]),
            ticks: crate::MAX_HOLD_TICKS,
        });
        for _ in 0..500 {
            zone.step();
            if zone.seats[0].rejected.is_some() {
                break;
            }
        }
        assert!(zone.seats[0].rejected.is_some());
        assert_eq!(zone.seats[0].hold, None);
        assert_eq!(zone.atlas.whereabouts(0).unwrap().0, [0, 0]);
        let now_where = zone.atlas.whereabouts(0).unwrap();
        let now_sim = zone.atlas.region(now_where.0).unwrap();
        let update = zone.seats[0].refresh_update(&zone.atlas, now_sim, 0, now_where, &[]);
        let Some(OwnerUpdate::LedgerDelta(delta)) = update else {
            panic!("refusal must emit LedgerDelta");
        };
        assert_eq!(delta.dirty & ledger_dirty::REGION, 0);
        assert_ne!(delta.dirty & ledger_dirty::REJECTED, 0);
        assert_eq!(delta.ack.region_epoch(), 0);
        assert_eq!(zone.seats[0].region_epoch, 0);
    }

    #[test]
    fn reseating_with_retained_body_moves_body_and_aoi_to_post_crossing_region() {
        let (mut app, mut zone) = zone_of(Atlas::new(8, 1, village::village).unwrap());
        let world = app.world_mut();
        let token = SeatToken::issue(&TEST_KEYS.1, Some(0), 5, crate::unix_now(), 60)
            .unwrap()
            .user_data();
        let link1 = world.spawn_empty().id();
        assert_eq!(
            zone.seat(world, link1, PeerId::Netcode(5), Some(&token)),
            Ok(0)
        );
        let original_body = zone.seats[0].body.expect("body spawned in origin");
        assert_eq!(original_body.region, [0, 0]);

        // Walk across the north border into [0, -1] without calling `publish`,
        // so `seat.body` still sits at [0, 0] while the atlas is at [0, -1].
        zone.seats[0].accept_submission(Submit {
            seq: 1,
            intent: RegionIntent::Move([0, 0, -75]),
            ticks: crate::MAX_HOLD_TICKS,
        });
        for _ in 0..500 {
            zone.step();
            if zone.atlas.whereabouts(0).unwrap().0 == [0, -1] {
                break;
            }
        }
        let (new_region, new_at) = zone.atlas.whereabouts(0).unwrap();
        assert_eq!(new_region, [0, -1]);
        assert_eq!(zone.seats[0].body.unwrap().region, [0, 0]);

        // Disconnect the link while retaining `seat.body` so `ZoneServer::seat`
        // exercises the `Some(body) => self.cells.place(...)` branch on rejoin.
        if let Some(view) = zone.seats[0].view.take() {
            world.entity_mut(link1).remove::<Rooms>();
            for address in view_cells(view, None) {
                zone.cells.leave(address, Member::Viewer);
            }
        }
        zone.seats[0].disconnect(zone.atlas.tick(), 1);
        zone.cells.recycle();
        assert!(zone.seats[0].body.is_some());

        let link2 = world.spawn_empty().id();
        assert_eq!(
            zone.seat(world, link2, PeerId::Netcode(5), Some(&token)),
            Ok(0)
        );
        zone.cells.recycle();
        let moved_body = zone.seats[0].body.expect("retained body still present");
        assert_eq!(moved_body.entity, original_body.entity);
        assert_eq!(moved_body.region, new_region);
        assert_eq!(moved_body.at, new_at);
        assert_eq!(
            *world.get::<Pose>(moved_body.entity).unwrap(),
            Pose(new_at, new_region)
        );
        assert_eq!(zone.seats[0].view, Some((new_region, cell(new_at))));
        let new_cell = &zone.cells.rooms[&(new_region, cell(new_at))];
        assert_eq!(new_cell.bodies, 1);
        assert_eq!(new_cell.viewers, 1);
        assert!(zone.cells.retiring.is_empty());
    }
}
