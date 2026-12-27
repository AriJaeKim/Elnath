//! Argus v1. All observations live outside the simulation and its save format.
use crate::{
    BuildingKind, Commission, Goal, LocalEvent, LotId, NpcId, PositionMm, RegionId, RegionIntent,
    Simulation, Task, VerifiedBundle, WorldBundle, WorldClock,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const VERSION: u32 = 1;
pub const MAX_PAGE_LIMIT: usize = 100;
pub const MAX_PLAYTEST_TICKS: u64 = 3600;
pub const MAX_PLAN_BYTES: usize = 256 * 1024;
pub const MAX_PROBES: usize = 32;
pub const MAX_PLAYTEST_ACTORS: usize = 4;

#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Entity {
    Region {
        clock: WorldClock,
        plaza: PositionMm,
        event: Option<LocalEvent>,
        shortage: u16,
    },
    Actor {
        slot: usize,
        position: PositionMm,
        inventory_count: usize,
        task: Option<(Task, u16)>,
    },
    Resident {
        slot: usize,
        id: NpcId,
        name: String,
        position: PositionMm,
        goal: Goal,
    },
    Building {
        slot: usize,
        lot: LotId,
        station: BuildingKind,
        base: PositionMm,
    },
    Commission {
        slot: usize,
        resident: NpcId,
        order: Commission,
    },
}

#[derive(Debug, Serialize)]
pub struct EntityPage {
    pub version: u32,
    pub tick: u64,
    pub region: RegionId,
    pub state_hash: String,
    pub total: usize,
    pub cursor: usize,
    pub next_cursor: Option<usize>,
    pub items: Vec<Entity>,
}

/// Filter first, then count every match but materialize only the requested
/// window. Returns the total, the next cursor and the items.
pub fn page<T>(
    rows: impl Iterator<Item = T>,
    cursor: usize,
    limit: usize,
) -> (usize, Option<usize>, Vec<T>) {
    let end = cursor.saturating_add(limit.clamp(1, MAX_PAGE_LIMIT));
    let mut items = Vec::new();
    let mut total = 0;
    for row in rows {
        if (cursor..end).contains(&total) {
            items.push(row);
        }
        total += 1;
    }
    (total, (end < total).then_some(end), items)
}

impl EntityPage {
    /// Stable order by category, then simulation or settlement slot. The bundle
    /// supplies static lots, so it must match the checkpoint's exact terrain.
    pub fn read(
        sim: &Simulation,
        bundle: &WorldBundle,
        cursor: usize,
        limit: usize,
    ) -> Result<Self, &'static str> {
        if bundle.blake3 != sim.region_hash() || !bundle.verify() {
            return Err("Inspection bundle does not match simulation");
        }
        Self::collect_page(sim, bundle, cursor, limit)
    }

    fn read_verified(
        sim: &Simulation,
        bundle: &VerifiedBundle,
        cursor: usize,
        limit: usize,
    ) -> Result<Self, &'static str> {
        if bundle.blake3 != sim.region_hash() {
            return Err("Inspection bundle does not match simulation");
        }
        Self::collect_page(sim, bundle, cursor, limit)
    }

    fn collect_page(
        sim: &Simulation,
        bundle: &WorldBundle,
        cursor: usize,
        limit: usize,
    ) -> Result<Self, &'static str> {
        let root = std::iter::once(Entity::Region {
            clock: sim.clock(),
            plaza: sim.plaza(),
            event: sim.local_event(),
            shortage: sim.shortage(),
        });
        let actors = (0..sim.actor_count()).map(|slot| Entity::Actor {
            slot,
            position: sim.actor(slot).unwrap(),
            inventory_count: sim.inventory(slot).unwrap().items().len(),
            task: sim.task(slot),
        });
        let residents = sim
            .residents()
            .iter()
            .enumerate()
            .map(|(slot, r)| Entity::Resident {
                slot,
                id: r.profile.id,
                name: r.profile.name.clone(),
                position: r.position(),
                goal: r.routine.goal,
            });
        let buildings = bundle
            .region
            .settlement
            .buildings
            .iter()
            .enumerate()
            .map(|(slot, b)| Entity::Building {
                slot,
                lot: b.id,
                station: b.kind,
                base: b.base,
            });
        let orders = sim.residents().iter().enumerate().filter_map(|(slot, r)| {
            sim.commission(slot).map(|order| Entity::Commission {
                slot,
                resident: r.profile.id,
                order,
            })
        });
        let (total, next_cursor, items) = page(
            root.chain(actors)
                .chain(residents)
                .chain(buildings)
                .chain(orders),
            cursor,
            limit,
        );
        Ok(Self {
            version: VERSION,
            tick: sim.tick(),
            region: bundle.region.id,
            state_hash: state_hash(sim)?,
            total,
            cursor,
            next_cursor,
            items,
        })
    }
}

fn state_hash(sim: &Simulation) -> Result<String, &'static str> {
    Simulation::digest(sim).map_err(|_| "Cannot hash simulation")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Move,
    Greet,
    Help,
    Gather,
    Craft,
    Gift,
    UseItem,
    Expedition,
    Barter,
    Buy,
    Dodge,
    UseSkill,
    CraftAction,
    AdvanceClass,
    SetFocus,
    DuelAccept,
    TogglePvp,
    DuelOffer,
    InscribeScroll,
    UseTechnique,
    TendPlot,
    InvestigateClue,
    ResolveArc,
    PostNotice,
}

impl From<RegionIntent> for Kind {
    fn from(intent: RegionIntent) -> Self {
        match intent {
            RegionIntent::Move(_) => Self::Move,
            RegionIntent::Greet(_) => Self::Greet,
            RegionIntent::Help(_) => Self::Help,
            RegionIntent::Gather => Self::Gather,
            RegionIntent::Craft(_) => Self::Craft,
            RegionIntent::Gift(..) => Self::Gift,
            RegionIntent::UseItem(_) => Self::UseItem,
            RegionIntent::Expedition { .. } => Self::Expedition,
            RegionIntent::Barter { .. } => Self::Barter,
            RegionIntent::Buy { .. } => Self::Buy,
            RegionIntent::Dodge(_) => Self::Dodge,
            RegionIntent::UseSkill { .. } => Self::UseSkill,
            RegionIntent::CraftAction { .. } => Self::CraftAction,
            RegionIntent::AdvanceClass { .. } => Self::AdvanceClass,
            RegionIntent::SetFocus { .. } => Self::SetFocus,
            RegionIntent::DuelAccept { .. } => Self::DuelAccept,
            RegionIntent::TogglePvp { .. } => Self::TogglePvp,
            RegionIntent::DuelOffer { .. } => Self::DuelOffer,
            RegionIntent::InscribeScroll { .. } => Self::InscribeScroll,
            RegionIntent::UseTechnique { .. } => Self::UseTechnique,
            RegionIntent::TendPlot { .. } => Self::TendPlot,
            RegionIntent::InvestigateClue { .. } => Self::InvestigateClue,
            RegionIntent::ResolveArc { .. } => Self::ResolveArc,
            RegionIntent::PostNotice { .. } => Self::PostNotice,
        }
    }
}

/// One explicit input accepted by Simulation::step, with its post-step result.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct ActionReceipt {
    pub tick: u64,
    pub actor: usize,
    pub kind: Kind,
    pub intent: RegionIntent,
    pub position: PositionMm,
    pub inventory_count: usize,
}

#[derive(Default, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LogFilter {
    pub min_tick: Option<u64>,
    pub max_tick: Option<u64>,
    pub actor: Option<usize>,
    pub kind: Option<Kind>,
}

#[derive(Debug, Serialize)]
pub struct LogPage {
    pub version: u32,
    pub tick: u64,
    pub total: usize,
    pub cursor: usize,
    pub next_cursor: Option<usize>,
    pub items: Vec<ActionReceipt>,
}

#[derive(Default, Debug)]
pub struct ReceiptLog {
    tick: u64,
    rows: Vec<ActionReceipt>,
}

impl ReceiptLog {
    fn record(&mut self, sim: &Simulation, inputs: &[RegionIntent]) {
        self.tick = sim.tick();
        for (actor, &intent) in inputs.iter().enumerate() {
            self.rows.push(ActionReceipt {
                tick: self.tick,
                actor,
                kind: intent.into(),
                intent,
                position: sim.actor(actor).unwrap(),
                inventory_count: sim.inventory(actor).unwrap().items().len(),
            });
        }
    }

    /// Inclusive tick bounds. Rows are committed in tick and actor order.
    pub fn query(&self, filter: &LogFilter, cursor: usize, limit: usize) -> LogPage {
        let rows = self.rows.iter().filter(|r| {
            filter.min_tick.is_none_or(|t| r.tick >= t)
                && filter.max_tick.is_none_or(|t| r.tick <= t)
                && filter.actor.is_none_or(|a| r.actor == a)
                && filter.kind.is_none_or(|k| r.kind == k)
        });
        let (total, next_cursor, items) = page(rows.copied(), cursor, limit);
        LogPage {
            version: VERSION,
            tick: self.tick,
            total,
            cursor,
            next_cursor,
            items,
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Step {
    tick: u64,
    inputs: Vec<RegionIntent>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Plan {
    seed: u64,
    max_ticks: u64,
    #[serde(default = "default_actors")]
    actors: usize,
    steps: Vec<Step>,
    #[serde(default)]
    hierarchy_ticks: Vec<u64>,
    #[serde(default)]
    log_ticks: Vec<u64>,
    #[serde(default)]
    cursor: usize,
    #[serde(default = "page_limit")]
    limit: usize,
    #[serde(default)]
    filter: LogFilter,
}
fn default_actors() -> usize {
    1
}
fn page_limit() -> usize {
    MAX_PAGE_LIMIT
}

/// Construct only through strict JSON validation or the built-in fixture.
#[derive(Debug)]
pub struct PlaytestPlan(Plan);

#[derive(Debug, Serialize)]
pub struct PlaytestReport {
    pub version: u32,
    pub seed: u64,
    pub tick: u64,
    pub state_hash: String,
    pub replay_verified: bool,
    pub receipt_count: usize,
    pub by_kind: BTreeMap<Kind, usize>,
    pub hierarchy: Vec<EntityPage>,
    pub logs: Vec<LogPage>,
    /// Available to Rust callers for further pages. JSON contains requested pages only.
    #[serde(skip)]
    pub receipts: ReceiptLog,
}

impl PlaytestPlan {
    pub fn parse(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() > MAX_PLAN_BYTES {
            return Err("Plan too large".into());
        }
        // Decode typed structs first so duplicate keys cannot disappear into a map.
        let p: Plan = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
        // Serde also accepts positional structs, and shared wire IDs tolerate
        // extensions. Require the exact JSON shape here without changing saves.
        let raw: serde_json::Value = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
        if !raw.is_object()
            || raw.get("filter").is_some_and(|f| !f.is_object())
            || !matches!(
                raw["filter"]["kind"],
                serde_json::Value::Null | serde_json::Value::String(_)
            )
            || raw["steps"] != serde_json::to_value(&p.steps).map_err(|e| e.to_string())?
        {
            return Err("Invalid plan or intent fields".into());
        }
        if !(1..=MAX_PLAYTEST_TICKS).contains(&p.max_ticks)
            || !(1..=MAX_PLAYTEST_ACTORS).contains(&p.actors)
        {
            return Err("Invalid tick or actor count".into());
        }
        let mut last = 0;
        for step in &p.steps {
            if step.tick <= last
                || step.tick > p.max_ticks
                || step.inputs.is_empty()
                || step.inputs.len() > p.actors
            {
                return Err(format!("Invalid step at tick {}", step.tick));
            }
            last = step.tick;
        }
        if p.hierarchy_ticks.len() + p.log_ticks.len() > MAX_PROBES
            || [&p.hierarchy_ticks, &p.log_ticks].iter().any(|ticks| {
                ticks.last().is_some_and(|&t| t > p.max_ticks)
                    || ticks.windows(2).any(|w| w[0] >= w[1])
            })
        {
            return Err("Invalid probe count, order or tick".into());
        }
        if let (Some(lo), Some(hi)) = (p.filter.min_tick, p.filter.max_tick)
            && lo > hi
        {
            return Err("Inverted log tick range".into());
        }
        Ok(Self(p))
    }

    /// The visual QA fixture's two gather holds, without rendering.
    pub fn builtin() -> Self {
        Self(Plan {
            seed: 42,
            max_ticks: 180,
            actors: 1,
            steps: (1..=60)
                .chain(106..=165)
                .map(|tick| Step {
                    tick,
                    inputs: vec![RegionIntent::Gather],
                })
                .collect(),
            hierarchy_ticks: vec![0, 60, 180],
            log_ticks: vec![180],
            cursor: 0,
            limit: MAX_PAGE_LIMIT,
            filter: LogFilter::default(),
        })
    }

    fn execute<E>(
        &self,
        source: &impl Fn(RegionId) -> Result<WorldBundle, E>,
        mut observe: impl FnMut(&Simulation, &VerifiedBundle, &[RegionIntent]) -> Result<(), String>,
    ) -> Result<String, String> {
        let p = &self.0;
        let id = RegionId {
            seed: p.seed,
            x: 0,
            z: 0,
        };
        let bundle = source(id).map_err(|_| "Region generation failed")?;
        if bundle.region.id != id {
            return Err("Unexpected region".into());
        }
        let bundle = VerifiedBundle::new(bundle).ok_or("Invalid region or population")?;
        let mut sim = Simulation::from_verified(&bundle, p.actors)?;
        let mut steps = p.steps.iter().peekable();
        observe(&sim, &bundle, &[])?;
        for tick in 1..=p.max_ticks {
            let inputs = steps
                .next_if(|step| step.tick == tick)
                .map_or(&[][..], |s| s.inputs.as_slice());
            Simulation::step(&mut sim, inputs).map_err(|e| format!("Tick {tick}: {e}"))?;
            observe(&sim, &bundle, inputs)?;
        }
        Ok(state_hash(&sim)?)
    }

    /// Generate and step a second world without probes or recording.
    pub fn run_playtest<E>(
        &self,
        source: impl Fn(RegionId) -> Result<WorldBundle, E>,
    ) -> Result<PlaytestReport, String> {
        let p = &self.0;
        let mut receipts = ReceiptLog::default();
        let mut hierarchy = Vec::new();
        let mut logs = Vec::new();
        let state_hash = self.execute(&source, |sim, bundle, inputs| {
            receipts.record(sim, inputs);
            if p.hierarchy_ticks.binary_search(&sim.tick()).is_ok() {
                hierarchy.push(EntityPage::read_verified(sim, bundle, p.cursor, p.limit)?);
            }
            if p.log_ticks.binary_search(&sim.tick()).is_ok() {
                logs.push(receipts.query(&p.filter, p.cursor, p.limit));
            }
            Ok(())
        })?;
        if state_hash != self.execute(&source, |_, _, _| Ok(()))? {
            return Err("Replay state hash mismatch".into());
        }
        let mut by_kind = BTreeMap::new();
        for r in &receipts.rows {
            *by_kind.entry(r.kind).or_default() += 1;
        }
        Ok(PlaytestReport {
            version: VERSION,
            seed: p.seed,
            tick: p.max_ticks,
            state_hash,
            replay_verified: true,
            receipt_count: receipts.rows.len(),
            by_kind,
            hierarchy,
            logs,
            receipts,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::heap::allocated;
    use elnath_worldgen::generate;
    use std::sync::Arc;

    #[test]
    fn resident_playtest_reuses_one_verification_per_execution() {
        let id = RegionId {
            seed: 42,
            x: 0,
            z: 0,
        };
        let world = generate(id).unwrap();
        assert!(!world.region.settlement.buildings.is_empty());
        let (valid, verification) = allocated(|| world.verify());
        assert!(valid && verification.bytes > 0);

        // The old path checked both simulations, both nav bakes and each page.
        for (probes, old_checks) in [(0, 4), (3, 7), (32, 36)] {
            let mut plan = PlaytestPlan::builtin();
            plan.0.steps.clear();
            plan.0.log_ticks.clear();
            plan.0.max_ticks = MAX_PROBES as u64;
            plan.0.hierarchy_ticks = (0..probes as u64).collect();
            let generations = std::cell::Cell::new(0);
            let source = |requested| {
                assert_eq!(requested, id);
                generations.set(generations.get() + 1);
                Ok::<_, ()>(world.clone())
            };
            // Warm unrelated caches before measuring the two identical timelines.
            plan.run_playtest(source).unwrap();
            generations.set(0);
            let (report, optimized) = allocated(|| plan.run_playtest(source).unwrap());
            assert_eq!(generations.get(), 2);

            // Reproduce the original public paths. Match VerifiedBundle's Arc
            // allocation so only the extra region hash buffers differ.
            let ((pages, hashes), original) = allocated(|| {
                let mut pages = Vec::new();
                let hashes = [true, false].map(|observe| {
                    let bundle = Arc::new(source(id).unwrap());
                    let mut sim = Simulation::new(&bundle, 1).unwrap();
                    for tick in 0..=plan.0.max_ticks {
                        if tick != 0 {
                            sim.step(&[]).unwrap();
                        }
                        if observe && plan.0.hierarchy_ticks.contains(&tick) {
                            pages.push(EntityPage::read(&sim, &bundle, 0, MAX_PAGE_LIMIT).unwrap());
                        }
                    }
                    sim.digest().unwrap()
                });
                (pages, hashes)
            });
            assert_eq!(hashes[0], hashes[1]);
            assert_eq!(report.state_hash, hashes[0]);
            assert_eq!(report.hierarchy.len(), probes);
            assert_eq!(
                serde_json::to_vec(&report.hierarchy).unwrap(),
                serde_json::to_vec(&pages).unwrap()
            );

            let saved = old_checks - 2;
            assert_eq!(original.calls, optimized.calls + saved * verification.calls);
            assert_eq!(original.bytes, optimized.bytes + saved * verification.bytes);
        }
    }

    #[test]
    fn verified_execution_keeps_checkpoint_bytes_and_checks_page_identity() {
        let plan = PlaytestPlan::builtin();
        let world = generate(RegionId {
            seed: 42,
            x: 0,
            z: 0,
        })
        .unwrap();
        let mut baseline = Simulation::new(&world, 1).unwrap();
        let mut other = world.region.clone();
        other.id.x += 1;
        let other = VerifiedBundle::new(WorldBundle::new(other).unwrap()).unwrap();
        plan.execute(&generate, |sim, _, inputs| {
            if sim.tick() != 0 {
                baseline.step(inputs)?;
            }
            if plan.0.hierarchy_ticks.contains(&sim.tick()) {
                assert_eq!(sim.save().unwrap(), baseline.save().unwrap());
                assert_eq!(
                    EntityPage::read_verified(sim, &other, 0, 1).unwrap_err(),
                    "Inspection bundle does not match simulation"
                );
            }
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn page_clamps_both_ends_and_handles_overflow() {
        assert_eq!(page(0..5, 0, 0), (5, Some(1), vec![0]));
        assert_eq!(page(0..5, 2, 2), (5, Some(4), vec![2, 3]));
        assert_eq!(page(0..5, 4, 2), (5, None, vec![4]));
        assert_eq!(page(0..5, 5, 1), (5, None, vec![]));
        assert_eq!(page(0..5, usize::MAX, usize::MAX), (5, None, vec![]));
        assert_eq!(page(0..101, 0, usize::MAX).2.len(), MAX_PAGE_LIMIT);
    }

    #[test]
    fn enforce_plan_budget_and_order_before_generating_a_world() {
        assert!(PlaytestPlan::parse(&vec![b' '; MAX_PLAN_BYTES + 1]).is_err());
        for fields in [
            r#""actors":0"#,
            r#""actors":5"#,
            r#""hierarchy_ticks":[1,1]"#,
            r#""log_ticks":[3,2]"#,
            r#""log_ticks":[4]"#,
            r#""filter":{"max_tick":1,"min_tick":2}"#,
            r#""filter":{"actor":1,"actor":0}"#,
            r#""filter":{"unused":true}"#,
        ] {
            let json = format!(r#"{{"seed":1,"max_ticks":3,"steps":[],{fields}}}"#);
            assert!(PlaytestPlan::parse(json.as_bytes()).is_err(), "{json}");
        }
        let too_many = serde_json::json!({"seed":42,"max_ticks":3600,"steps":[],
            "log_ticks":(0..=MAX_PROBES).collect::<Vec<_>>()});
        assert!(PlaytestPlan::parse(too_many.to_string().as_bytes()).is_err());
        assert!(PlaytestPlan::parse(br#"{"seed":42,"max_ticks":3600,"steps":[]}"#).is_ok());
    }

    #[test]
    fn reject_noncanonical_or_ambiguous_nested_steps() {
        for step in [
            r#"[1,["Gather"]]"#,
            r#"{"tick":1,"inputs":[]}"#,
            r#"{"tick":1,"inputs":["Gather","Gather"]}"#,
            r#"{"tick":1,"inputs":["Gather"],"x":0}"#,
            r#"{"tick":1,"inputs":["Gather"],"inputs":["Gather"]}"#,
            r#"{"tick":1,"inputs":[{"Move":[1,0,0],"Move":[2,0,0]}]}"#,
            r#"{"tick":1,"inputs":[{"Greet":{"Resident":{"region":{"seed":1,"x":0,"z":0,"extra":0},"slot":0}}}]}"#,
            r#"{"tick":1,"inputs":[{"Greet":{"Resident":{"region":{"seed":1,"x":0,"z":0},"slot":0,"slot":0}}}]}"#,
            r#"{"tick":1,"inputs":["Gather"]},{"tick":1,"inputs":["Gather"]}"#,
        ] {
            let json = format!(r#"{{"seed":1,"max_ticks":2,"steps":[{step}]}}"#);
            assert!(PlaytestPlan::parse(json.as_bytes()).is_err(), "{step}");
        }
    }
}
