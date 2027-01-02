//! Only fixed ticks change the region. A render frame may contain zero or many.
use crate::dialogue::{Conversation, Speech, tr};
use crate::scaffold::{OnboardingScaffold, PlayerAction};
use crate::{Chase, Resident, Valley, follow, hud, paint, scenery};
use bevy::{ecs::system::SystemParam, light::SimulationLightSystems, prelude::*};
use elnath_core::{
    Background, CraftStep, Inventory, Item, ItemKind, Maker, NpcId, RegionId, Skill, VerifiedBundle,
};
use elnath_net::{OwnerState, WorldInstanceId};
use elnath_sim::{
    Atlas, Commission, MM_PER_TICK, PositionMm, RegionIntent, Simulation, TICKS_PER_SECOND, Task,
};

pub(crate) mod input_owner;
mod panels;
#[cfg(test)]
pub(crate) mod profile;

pub struct RegionPlugin;

impl Plugin for RegionPlugin {
    fn build(&self, app: &mut App) {
        crate::expression::register(app);
        crate::atmosphere::register(app);
        crate::sound::controls(app);
        crate::silk::controls(app);
        crate::detail::controls(app);
        crate::input::register(app);
        input_owner::register(app);
        panels::register(app);
        app.insert_resource(Time::<Fixed>::from_hz(f64::from(TICKS_PER_SECOND)))
            .init_resource::<crate::customizer::Studio>()
            .add_systems(Startup, crate::customizer::spawn)
            .init_resource::<crate::framing::Framing>()
            .add_systems(Update, crate::customizer::edit.before(hud::refresh))
            .add_systems(
                Update,
                crate::framing::choose
                    .after(crate::customizer::edit)
                    .before(follow),
            )
            .init_resource::<scenery::RimLight>()
            .init_resource::<Controls>()
            .init_resource::<QueuedIntent>()
            .init_resource::<OnboardingScaffold>()
            .init_resource::<hud::Feedback>()
            .init_resource::<Speech>()
            .add_systems(PreUpdate, sample.after(input_owner::resolve))
            .add_systems(Update, follow)
            .add_systems(PostUpdate, crate::smooth_edges)
            .add_systems(
                PostUpdate,
                scenery::raise_cascades
                    .after(SimulationLightSystems::UpdateDirectionalLightCascades)
                    .before(SimulationLightSystems::UpdateLightFrusta),
            )
            .add_systems(
                Update,
                (
                    (
                        hud::refresh,
                        hud::guidance.after(crate::framing::pose),
                        hud::fit,
                    )
                        .chain(),
                    scenery::lighting,
                ),
            );
        wet_surfaces(app);
        if app.world().contains_resource::<crate::online::Snapshot>() {
            crate::online::register(app);
            crate::shake::register(app);
            app.add_systems(Update, observe);
        } else {
            crate::practice::register(app);
            crate::stamina::register(app);
            app.add_systems(
                FixedUpdate,
                crate::locomotion::react
                    .after(advance)
                    .before(crate::secondary::solo),
            )
            .add_systems(FixedUpdate, (advance, crate::stream).chain())
            .add_systems(
                FixedUpdate,
                (crate::sound::dodges, crate::sound::blocks).after(advance),
            )
            .add_systems(Update, interpolate.before(follow));
            crate::tea::register(app);
        }
    }
}

/// Rain on paint and stone. The setts mirror `PaneGlow`, so stone soaks after
/// the windows are lit and never trails them by a frame.
fn wet_surfaces(app: &mut App) {
    app.add_systems(
        Update,
        (
            paint::soak,
            crate::masonry::soak.after(crate::atmosphere::illuminate),
        )
            .after(crate::atmosphere::ease),
    );
}

/// One player has at most 8 missing neighbours, and the cache holds them all.
/// No distance limit is needed.
const EVERY_NEIGHBOUR_MM: i32 = i32::MAX;

// In-memory journal for a solo session. A change applies until the next
// entry. Neither the camera nor wall time is needed to replay these ticks.
#[derive(Resource)]
pub struct RegionJournal {
    atlas: Atlas,
    changes: Vec<(u64, RegionIntent)>,
}

impl AsRef<Atlas> for RegionJournal {
    fn as_ref(&self) -> &Atlas {
        &self.atlas
    }
}

impl RegionJournal {
    pub fn sim(&self) -> &Simulation {
        self.atlas
            .region(self.atlas.whereabouts(0).unwrap().0)
            .unwrap()
    }

    pub fn region(&self) -> elnath_core::RegionId {
        let ([x, z], _) = self.atlas.whereabouts(0).unwrap();
        elnath_core::RegionId {
            seed: self.atlas.seed(),
            x,
            z,
        }
    }

    pub fn new(atlas: Atlas) -> Self {
        Self {
            atlas,
            changes: Vec::new(),
        }
    }

    /// Neighbours of the player's region that a crossing would have to generate.
    pub(crate) fn missing_neighbours(&self) -> Vec<RegionId> {
        self.atlas.prefetch_plan(EVERY_NEIGHBOUR_MM).wanted
    }

    /// Fill the world's prefetch cache. No journal entry, save or digest changes.
    pub(crate) fn stage(&mut self, ready: Vec<VerifiedBundle>) {
        self.atlas.stage_ready(ready, EVERY_NEIGHBOUR_MM);
    }

    fn submit(
        &mut self,
        intent: RegionIntent,
    ) -> Result<Option<elnath_sim::Crossing>, &'static str> {
        let tick = self.atlas.tick();
        let crossing = self.atlas.step(&[intent])?.pop();
        if self.changes.last().map(|&(_, action)| action) != Some(intent) {
            self.changes.push((tick, intent));
        }
        Ok(crossing)
    }

    pub fn nearest(&self) -> Option<(&elnath_sim::Resident, i64)> {
        let player = self.sim().actor(0).unwrap();
        self.sim()
            .residents()
            .iter()
            .map(|resident| {
                let distance_sq_mm = distance_sq(player, resident.position());
                (resident, distance_sq_mm)
            })
            .min_by_key(|&(_, d)| d)
            .filter(|&(_, d)| d <= 8_000_i64.pow(2))
    }

    /// What G would give `nearest`, and what they asked for today.
    pub(crate) fn offer(&self, nearest: Option<&elnath_sim::Resident>) -> GiftView {
        let sim = self.sim();
        let target = nearest.and_then(|resident| {
            let npc = &resident.profile;
            let slot = sim.slot(npc.id)?;
            Some(GiftTarget {
                slot,
                id: npc.id,
                role: npc.background,
                request: sim.commission(slot).map_or(Request::Closed, Request::Open),
            })
        });
        GiftView {
            session: None,
            region: self.region(),
            owner: 0,
            day: sim.clock().day,
            target,
            gift: newest_gift(sim.inventory(0).unwrap()),
        }
    }
}

pub fn distance_sq(a: PositionMm, b: PositionMm) -> i64 {
    a.0.into_iter()
        .zip(b.0)
        .map(|(a, b)| i64::from(a - b).pow(2))
        .sum()
}

pub const REACH_SQ_MM: i64 = 2_000_i64.pow(2);

pub fn newest_craft(pack: &Inventory) -> Option<usize> {
    pack.items()
        .iter()
        .rposition(|item| item.provenance.is_some())
}

/// The slot G gives from, with the whole item: two crafts of one kind differ
/// by stamp and purity.
pub(crate) fn newest_gift(pack: &Inventory) -> Option<(usize, Item)> {
    newest_craft(pack).map(|slot| (slot, pack.items()[slot]))
}

/// What is known of a resident's order for today.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Request {
    Open(Commission),
    Closed,
    /// The server has not said, or its answer belongs to another day.
    Unknown,
}

impl Request {
    /// `entry` is the server's answer, or `None` where it has none.
    pub(crate) fn sent(role: Background, day: u64, entry: Option<Option<Commission>>) -> Self {
        match entry {
            None => Self::Unknown,
            Some(None) => Self::Closed,
            // Owner state and the clock can arrive apart around midnight.
            Some(Some(order))
                if [false, true]
                    .into_iter()
                    .any(|shortage| Commission::daily(role, day, shortage) == order) =>
            {
                Self::Open(order)
            }
            Some(Some(_)) => Self::Unknown,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct GiftTarget {
    pub slot: usize,
    pub id: NpcId,
    pub role: Background,
    pub request: Request,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GiftStatus {
    NoTarget,
    NoCraft,
    Unknown,
    Closed,
    Mismatch,
    /// The gift fits the order shown. The order can still change.
    Fits,
}

/// Everything the gift row speaks for. G gives only while this still equals
/// what the row last showed. Presentation only: never saved, sent or replayed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct GiftView {
    /// `None` in solo play.
    pub session: Option<WorldInstanceId>,
    pub region: RegionId,
    pub owner: u16,
    pub day: u64,
    pub target: Option<GiftTarget>,
    pub gift: Option<(usize, Item)>,
}

impl GiftView {
    pub(crate) fn status(&self) -> GiftStatus {
        match (self.target, self.gift) {
            (None, _) => GiftStatus::NoTarget,
            (_, None) => GiftStatus::NoCraft,
            (Some(target), Some((_, item))) => match target.request {
                Request::Unknown => GiftStatus::Unknown,
                Request::Closed => GiftStatus::Closed,
                Request::Open(order) if order.accepts(item) => GiftStatus::Fits,
                Request::Open(_) => GiftStatus::Mismatch,
            },
        }
    }

    /// Whether a press made while `seen` was on screen may give this gift.
    fn agrees(&self, seen: Option<Self>) -> Result<(), &'static str> {
        match self.status() {
            GiftStatus::Closed | GiftStatus::Mismatch | GiftStatus::Fits if seen == Some(*self) => {
                Ok(())
            }
            GiftStatus::Unknown => Err(GIFT_UNKNOWN),
            _ => Err(GIFT_CHANGED),
        }
    }
}

// These match `reason-gift-*` in en-US.ftl, which translates them.
const GIFT_CHANGED: &str = "Check the gift row, then press G again";
const GIFT_UNKNOWN: &str = "Order unknown. Wait, then press G";
const GIFT_TOO_FAR: &str = "Move within 2 m of a resident";

/// Reed and clay that cover either recipe this resident may ask for today, or
/// `None` on a day when a shortage cannot change the order.
pub(crate) fn recipe_choice(role: Background, day: u64) -> Option<[usize; 2]> {
    let kinds = [false, true].map(|shortage| Commission::daily(role, day, shortage).kind);
    let most = |material| {
        let uses = kinds.map(|kind| {
            kind.recipe()
                .map_or(0, |r| r.inputs.iter().filter(|&&i| i == material).count())
        });
        uses[0].max(uses[1])
    };
    (kinds[0] != kinds[1]).then(|| [ItemKind::Reed, ItemKind::Clay].map(most))
}

/// Reed and clay still to gather before the pack covers `keep`.
pub(crate) fn still_needed(keep: [usize; 2], held: [usize; 2]) -> [usize; 2] {
    [0, 1].map(|i| keep[i].saturating_sub(held[i]))
}

/// Pick a recipe by distance to the wall, not the building centre.
/// Simulation::step still decides whether the station is in reach.
pub fn workshop(valley: &Valley, at: PositionMm, selection: usize) -> Option<(ItemKind, i64)> {
    valley
        .houses
        .iter()
        .filter_map(|house| {
            let mut recipes = ItemKind::RECIPES
                .into_iter()
                .filter(|kind| kind.recipe().unwrap().station == house.kind);
            let count = recipes.clone().count();
            let kind = recipes.nth(selection.checked_rem(count)?)?;
            let gap = |axis: usize| {
                i64::from(
                    at.0[axis]
                        .abs_diff(house.base.0[axis])
                        .saturating_sub(house.size_mm[axis] / 2),
                )
            };
            Some((kind, (gap(0).pow(2) + gap(2).pow(2)).isqrt()))
        })
        .min_by_key(|&(_, distance_mm)| distance_mm)
}

pub fn interaction(resident: &elnath_sim::Resident) -> RegionIntent {
    if resident.routine.has_met(0) {
        RegionIntent::Help(resident.profile.id)
    } else {
        RegionIntent::Greet(resident.profile.id)
    }
}

/// One action from a panel, submitted once in solo or connected play. Only for
/// one-shot intents: movement and held work belong to `Controls`. It stays here
/// while an earlier one waits, so check that it is empty before setting it.
#[derive(Resource, Default)]
pub(crate) struct QueuedIntent(pub Option<RegionIntent>);

#[derive(Resource, Default)]
pub(crate) struct Controls {
    /// Taken from `QueuedIntent`. It goes out before any key.
    queued: Option<RegionIntent>,
    /// What `intent` returned last.
    last: Option<RegionIntent>,
    direction: Vec2,
    jump: bool,
    interact: bool,
    gift: bool,
    /// What the gift row showed when G went down.
    gift_seen: Option<GiftView>,
    /// What the gift row shows now, or `None` while it shows nothing.
    gift_shown: Option<GiftView>,
    /// Set while the server's view is missing, older or of another region.
    view_lost: bool,
    use_item: bool,
    /// Spent by `take_dodge`, in solo and in connected play.
    dodge: bool,
    pub selection: usize,
    work: Option<KeyCode>,
}

/// What `sample` reads besides the keyboard, and the prompt it keeps current.
#[derive(SystemParam)]
pub(crate) struct Desk<'w> {
    capture: Option<Res<'w, crate::smoke::Capture>>,
    owner: Res<'w, input_owner::InputOwner>,
    pad: Res<'w, crate::input::PadState>,
    glyphs: Res<'w, crate::glyphs::ActiveGlyphFamily>,
    queued: ResMut<'w, QueuedIntent>,
    scaffold: ResMut<'w, OnboardingScaffold>,
    tea: Option<ResMut<'w, crate::tea::TeaBreak>>,
}

/// Controller buttons arrive as keys from `input::read_pad`. Only the stick,
/// which has no key, is read here.
pub(crate) fn sample(
    time: Res<Time>,
    keys: Res<ButtonInput<KeyCode>>,
    mut camera: Single<&mut Chase>,
    studio: Res<crate::customizer::Studio>,
    mut desk: Desk,
    mut framing: ResMut<crate::framing::Framing>,
    mut controls: ResMut<Controls>,
) {
    use KeyCode::*;
    let axis = |minus, plus| f32::from(keys.pressed(plus)) - f32::from(keys.pressed(minus));
    let dt = time.delta_secs();
    let orbit = axis(ArrowRight, ArrowLeft) * 1.8 * dt;
    let zoom = axis(ArrowUp, ArrowDown) * dt;
    // The open editor has its own camera. Leave the gameplay one, and the
    // walking direction taken from it, as they were.
    let captured = desk.capture.is_some();
    if studio.open && !captured {
        framing.nudge(orbit, zoom);
    } else if desk.owner.gameplay() {
        // Photo mode and the open panels keep the arrows from the chase camera.
        camera.yaw += orbit;
        camera.distance = (camera.distance + zoom * 6.).clamp(3., 13.);
    }
    let mut movement = if desk.owner.photo() {
        Vec2::ZERO
    } else {
        Vec2::new(axis(KeyA, KeyD), axis(KeyW, KeyS)).normalize_or_zero()
    };
    let stick = desk.pad.stick();
    if movement == Vec2::ZERO && stick != Vec2::ZERO {
        movement = Vec2::new(stick.x, -stick.y);
        // Walking puts the cup down, as the movement keys do.
        if let Some(tea) = &mut desk.tea {
            tea.set_if_neq(default());
        }
    }
    controls.direction = Vec2::from_angle(-camera.yaw).rotate(movement);
    desk.scaffold.set_glyph_family(desk.glyphs.active());
    desk.scaffold.set_suppressed(studio.open || captured);
    if controls.queued.is_none() && desk.queued.0.is_some() {
        controls.queued = desk.queued.0.take();
    }
    // Keep walking and the active panel's submission, but drop any gameplay
    // edges or held work left over from a frame without a fixed tick.
    if !desk.owner.gameplay() {
        controls.jump = false;
        controls.interact = false;
        controls.drop_gift();
        controls.use_item = false;
        controls.dodge = false;
        controls.work = None;
        return;
    }
    // Preserve rising edges across frames shorter than a tick.
    controls.jump |= keys.just_pressed(Space);
    controls.interact |= keys.just_pressed(KeyE);
    if keys.just_pressed(KeyG) {
        controls.gift = true;
        controls.gift_seen = controls.gift_shown;
    }
    controls.use_item |= keys.just_pressed(KeyU);
    controls.dodge |= keys.any_just_pressed([ShiftLeft, ShiftRight]);
    if keys.just_pressed(KeyR) {
        controls.selection = controls.selection.wrapping_add(1);
    }
    // One product per hold. Releasing early drops the task on the next tick.
    controls.work = [KeyF, KeyC]
        .into_iter()
        .find(|&key| keys.just_pressed(key))
        .or(controls.work)
        .filter(|key| keys.pressed(*key));
}

pub(crate) struct InputState<'a> {
    pub at: PositionMm,
    pub pack: &'a Inventory,
    pub nearby: Option<(NpcId, RegionIntent)>,
    /// What G would give now.
    pub offer: GiftView,
    /// An earlier submission may still change the pack. G is refused.
    pub settling: bool,
}

pub fn newest_dose(pack: &Inventory) -> Option<usize> {
    pack.items().iter().rposition(|item| item.kind.consumable())
}

impl Controls {
    pub fn end_work(&mut self) {
        self.work = None;
    }

    /// Spend a pressed Shift: a dodge along the walk input, or ahead when
    /// standing.
    pub fn take_dodge(&mut self, facing: Vec3) -> Option<RegionIntent> {
        std::mem::take(&mut self.dodge).then(|| {
            let heading = match self.direction {
                Vec2::ZERO => facing,
                Vec2 { x, y } => Vec3::new(x, 0., y),
            };
            RegionIntent::Dodge(crate::practice::permille(heading))
        })
    }

    fn drop_gift(&mut self) {
        self.gift = false;
        self.gift_seen = None;
    }

    /// Record what the gift row shows.
    pub fn show_gift(&mut self, shown: Option<GiftView>) {
        self.gift_shown = shown;
    }

    pub fn view_usable(&self) -> bool {
        !self.view_lost
    }

    /// Whether the server's view is whole. Losing it spends a pending G, and
    /// the error is what to tell the player.
    pub fn set_view_usable(&mut self, usable: bool) -> Result<(), &'static str> {
        self.view_lost = !usable;
        if usable {
            return Ok(());
        }
        let pending = self.gift;
        self.drop_gift();
        self.gift_shown = None;
        if pending { Err(GIFT_UNKNOWN) } else { Ok(()) }
    }

    /// Spend a pending G as soon as it could no longer give what it was pressed
    /// for. Call this on every step, also while other actions go first, so that
    /// a press never outlives a change that is later undone.
    pub fn review_gift(&mut self, state: &InputState) -> Result<(), &'static str> {
        if !self.gift {
            return Ok(());
        }
        let verdict = if self.view_lost {
            Err(GIFT_UNKNOWN)
        } else if state.settling {
            Err(GIFT_CHANGED)
        } else if state.offer.gift.is_none() {
            Err("Craft an item first")
        } else if state.nearby.is_none() {
            // The row reads out to 8 m, but giving needs 2 m.
            Err(GIFT_TOO_FAR)
        } else {
            state.offer.agrees(self.gift_seen)
        };
        if verdict.is_err() {
            self.drop_gift();
        }
        verdict
    }

    pub fn intent(
        &mut self,
        state: InputState,
        valley: &Valley,
    ) -> Result<RegionIntent, &'static str> {
        let chosen = self.choose(state, valley);
        self.last = chosen.ok();
        chosen
    }

    fn choose(&mut self, state: InputState, valley: &Valley) -> Result<RegionIntent, &'static str> {
        self.review_gift(&state)?;
        if let Some(queued) = self.queued {
            // Connected play takes an action equal to the last one for a
            // repeat and drops it. An idle step between them keeps both.
            if self.last == Some(queued) {
                return Ok(RegionIntent::Move([0; 3]));
            }
            self.queued = None;
            return Ok(queued);
        }
        if std::mem::take(&mut self.use_item) {
            return newest_dose(state.pack)
                .map(RegionIntent::UseItem)
                .ok_or("Craft a tonic or ration first");
        }
        if self.gift
            && let Some((slot, _)) = state.offer.gift
        {
            // Reviewed above. The press is spent whatever happens.
            self.drop_gift();
            let (id, _) = state.nearby.ok_or(GIFT_TOO_FAR)?;
            return Ok(RegionIntent::Gift(id, slot));
        }
        if std::mem::take(&mut self.interact)
            && let Some((_, action)) = state.nearby
        {
            return Ok(action);
        }
        // Jump spends this tick's entire 3D motion budget. Resume walking
        // next tick, even in midair. Truncate diagonal steps toward zero.
        if std::mem::take(&mut self.jump) {
            return Ok(RegionIntent::Move([0, MM_PER_TICK as i16, 0]));
        }
        if self.direction == Vec2::ZERO {
            match self.work {
                Some(KeyCode::KeyF) => return Ok(RegionIntent::Gather),
                Some(KeyCode::KeyC) => {
                    let (kind, _) = workshop(valley, state.at, self.selection)
                        .ok_or("Find a cottage or forge")?;
                    return Ok(RegionIntent::Craft(kind));
                }
                _ => {}
            }
        }
        let mut delta = (self.direction * MM_PER_TICK as f32).trunc();
        // Keep the preview's wall sliding as an input constraint. A dodge can
        // end inside the clearance. Every step from there would be refused, so
        // leave that wall to the simulation.
        let start = Vec3::from_array(state.at.metres()).xz();
        let outside = valley.clear(start);
        if outside && !valley.clear(start + Vec2::X * delta.x / 1000.) {
            delta.x = 0.;
        }
        if outside && !valley.clear(start + delta / 1000.) {
            delta.y = 0.;
        }
        Ok(RegionIntent::Move([delta.x as i16, 0, delta.y as i16]))
    }
}

#[derive(Component)]
pub struct Motion {
    pub(crate) previous: Vec3,
    pub current: Vec3,
    pub(crate) facing: Option<Quat>,
}

impl Motion {
    pub fn feet(position: PositionMm) -> Vec3 {
        // Rapier reports capsule centres. VRM roots sit at the feet.
        const HALF_HEIGHT_M: f32 = 0.55 + 0.30;
        Vec3::from_array(position.metres()) - Vec3::Y * HALF_HEIGHT_M
    }

    pub fn new(position: PositionMm) -> Self {
        let current = Self::feet(position);
        Self {
            previous: current,
            facing: None,
            current,
        }
    }
}

/// Whether the player changed place on the ground between two steps. Falling
/// or landing alone does not count.
fn travelled(old: (RegionId, PositionMm), new: (RegionId, PositionMm)) -> bool {
    let ground = |at: PositionMm| [at.0[0], at.0[2]];
    old.0 != new.0 || ground(old.1) != ground(new.1)
}

fn produced(item: &Item) -> PlayerAction {
    if item.provenance.is_some() {
        PlayerAction::Crafted
    } else {
        PlayerAction::Gathered
    }
}

/// Whether submission number `seq` is `target` or a later one. They wrap.
pub(crate) fn reached(seq: u32, target: u32) -> bool {
    seq.wrapping_sub(target) <= u32::MAX / 2
}

/// How many items left the pack between two snapshots, not counting finished
/// work. When a craft and its product may both have come and gone unseen, this
/// is the lowest number that fits.
fn items_spent(old: &OwnerState, new: &OwnerState) -> usize {
    use Skill::*;
    let gained = |skill| new.skills.xp(skill).saturating_sub(old.skills.xp(skill)) as usize;
    let held = old.inventory.items();
    let made_here = |item: &&Item| {
        let maker = item.provenance.map(|stamp| stamp.maker_id);
        matches!(maker, Some(Maker::Actor(_))) && !held.contains(item)
    };
    let now = new.inventory.items();
    let made = now.iter().filter(made_here).count();
    // A gather adds one item. A craft turns two into one.
    let missing = (held.len() + gained(Foraging)).saturating_sub(made + now.len());
    // Other practice is a filled order, or a craft whose product is gone too.
    // Each of those used up a submission of its own.
    let practised: usize = [Smithing, Pottery, Alchemy, Cooking]
        .map(gained)
        .iter()
        .sum();
    missing - practised.saturating_sub(made).min(missing / 2)
}

/// Whether `owner` acknowledges submission `seq` and it no longer runs.
fn answered(owner: &OwnerState, seq: u32) -> bool {
    reached(owner.seq, seq) && (owner.seq != seq || owner.remaining == 0)
}

/// One submission that changes the crafts in the pack or is refused.
struct Spend {
    seq: u32,
    /// How many fewer items the pack holds afterwards. For a craft, how many
    /// products it adds.
    items: usize,
    gift: bool,
}

/// Submissions that change the crafts in the pack, oldest first, until the
/// server's answer to each is known. Packs and refusals arrive in order, but an
/// acknowledgement can overtake them. So a missing item always belongs to the
/// oldest spend here, never to a gift sent after it.
#[derive(Default)]
pub(crate) struct Spending {
    spends: Vec<Spend>,
    /// Kept apart: `items_spent` does not count what a craft uses up, so crafts
    /// must not take part in crediting gifts.
    crafts: Vec<Spend>,
}

impl Spending {
    pub fn is_empty(&self) -> bool {
        self.spends.is_empty() && self.crafts.is_empty()
    }

    /// Forget submissions up to `settled`, the newest one whose effects are all
    /// in the pack (`elnath_net::Owner::settled`). `settle` can miss one, such
    /// as a craft that was replaced before it ran, and G must not be refused
    /// forever. An acknowledgement alone is not enough, however old it is. Call
    /// this after `settle` has seen that pack. This confirms no gift.
    pub fn confirm(&mut self, settled: Option<u32>) {
        let Some(settled) = settled else {
            return;
        };
        for list in [&mut self.spends, &mut self.crafts] {
            list.retain(|sent| !reached(settled, sent.seq));
        }
    }

    pub fn submitted(&mut self, seq: u32, intent: RegionIntent) {
        let (list, items) = match intent {
            RegionIntent::Gift(..) | RegionIntent::UseItem(_) => (&mut self.spends, 1),
            // Both hand over one item for the payment.
            RegionIntent::Barter { payment, .. } => (&mut self.spends, payment.len() - 1),
            RegionIntent::Buy { payment, .. } => (&mut self.spends, payment.len() - 1),
            RegionIntent::Craft(_) => (&mut self.crafts, 1),
            // Only the last step touches the pack.
            RegionIntent::CraftAction { step, .. } => {
                (&mut self.crafts, usize::from(step == CraftStep::Finish))
            }
            _ => return,
        };
        list.push(Spend {
            seq,
            items,
            gift: matches!(intent, RegionIntent::Gift(..)),
        });
    }

    /// Settle crafts by what arrives in order with the pack: a product, the end
    /// of the task, or a refusal. An acknowledgement alone proves only that a
    /// step without a product is over.
    fn settle_crafts(&mut self, old: &OwnerState, new: &OwnerState) {
        if self.crafts.is_empty() {
            return;
        }
        // The pack that comes with a refusal has every earlier change.
        if let Some(refused) = &new.rejected {
            self.crafts.retain(|sent| !reached(refused.seq, sent.seq));
        }
        let held = old.inventory.items();
        let own = Maker::Actor(usize::from(new.slot));
        let made = (new.inventory.items().iter())
            .filter(|item| item.provenance.is_some_and(|stamp| stamp.maker_id == own))
            .filter(|item| !held.contains(item))
            .count();
        // Finished, let go or started over. Progress only counts up.
        let stopped = old.task.is_some_and(|(was, before)| {
            matches!(was, Task::Craft(_))
                && new
                    .task
                    .is_none_or(|(now, progress)| now != was || progress < before)
        });
        let mut ended = made.max(usize::from(stopped));
        self.crafts.retain(|sent| {
            if !answered(new, sent.seq) || sent.items > ended {
                return true;
            }
            ended -= sent.items;
            false
        });
    }

    /// Settle what the step from `old` to `new` answers. Returns whether it
    /// confirms a gift. Anything uncertain confirms none.
    pub fn settle(&mut self, old: &OwnerState, new: &OwnerState) -> bool {
        // Another seat or world numbers its submissions anew.
        if (old.slot, old.world_id) != (new.slot, new.world_id) {
            *self = Self::default();
            return false;
        }
        self.settle_crafts(old, new);
        if self.spends.is_empty() {
            return false;
        }
        let mut spent = items_spent(old, new);
        if let Some(refused) = new.rejected.as_ref().map(|r| r.seq) {
            self.spends.retain(|sent| sent.seq != refused);
            // This refusal may have replaced an earlier one. Unless every
            // submission left is paid for, which one failed is unknown.
            let owed: usize = self.spends.iter().map(|sent| sent.items).sum();
            let older = |sent: &Spend| reached(refused, sent.seq);
            if spent < owed && self.spends.iter().any(older) {
                self.spends.retain(|sent| !older(sent));
                return false;
            }
        }
        let mut settled = 0;
        let mut gifted = false;
        for sent in &self.spends {
            if !answered(new, sent.seq) || spent < sent.items {
                break;
            }
            spent -= sent.items;
            gifted |= sent.gift;
            settled += 1;
        }
        self.spends.drain(..settled);
        gifted
    }
}

/// What `observe` compares between two snapshots. Fixed size, so keeping it
/// copies no list.
#[derive(Clone, Copy)]
struct Seen {
    at: (RegionId, PositionMm),
    seq: u32,
    helped: bool,
    met: usize,
    foraging_xp: u32,
    /// When the newest craft seen was made. Giving it away does not lower it.
    crafted_tick: Option<u64>,
}

impl Seen {
    fn new(snapshot: &crate::online::Snapshot) -> Self {
        let owner = &snapshot.owner;
        let stamps = owner.inventory.items().iter().map(crafted_tick);
        Self {
            at: (snapshot.region, snapshot.me),
            seq: owner.seq,
            helped: owner.help.is_some(),
            met: owner.met.len(),
            foraging_xp: owner.skills.xp(Skill::Foraging),
            crafted_tick: stamps.max().flatten(),
        }
    }
}

fn crafted_tick(item: &Item) -> Option<u64> {
    item.provenance.map(|stamp| stamp.tick_crafted)
}

/// Connected play advances the prompts from the server's snapshots, so an
/// unconfirmed or refused action never counts. Gifts are settled in
/// `online::receive`, against their own submission.
fn observe(
    snapshot: Res<crate::online::Snapshot>,
    mut scaffold: ResMut<OnboardingScaffold>,
    mut seen: Local<Option<Seen>>,
) {
    if scaffold.is_complete() || !snapshot.is_changed() {
        return;
    }
    let mut new = Seen::new(&snapshot);
    let Some(old) = *seen else {
        *seen = Some(new);
        return;
    };
    new.crafted_tick = new.crafted_tick.max(old.crafted_tick);
    *seen = Some(new);
    if travelled(old.at, new.at) {
        scaffold.record_action(PlayerAction::Moved);
    }
    // The reply comes with the acknowledgement of its own Help.
    let helped = new.helped && (new.seq != old.seq || !old.helped);
    if helped || (old.at.0 == new.at.0 && new.met > old.met) {
        scaffold.record_action(PlayerAction::Interacted);
    }
    if helped {
        scaffold.record_action(PlayerAction::Socialized);
    }
    // The same rule as `online::finished`. A new product is always last.
    if let Some(item) = snapshot.owner.inventory.items().last()
        && match crafted_tick(item) {
            Some(tick) => Some(tick) > old.crafted_tick,
            None => new.foraging_xp > old.foraging_xp,
        }
    {
        scaffold.record_action(produced(item));
    }
}

pub(crate) fn advance(
    mut journal: ResMut<RegionJournal>,
    mut controls: ResMut<Controls>,
    mut conversation: Conversation,
    mut audio: crate::sound::RegionAudio,
    valley: Res<Valley>,
    mut scaffold: ResMut<OnboardingScaffold>,
    mut actors: Query<(&mut Motion, &Transform, Option<&Resident>)>,
) {
    let at = journal.sim().actor(0).unwrap();
    let start = (journal.region(), at);
    let facing = actors
        .iter()
        .find(|(.., resident)| resident.is_none())
        .map_or(Vec3::Z, |(motion, transform, _)| {
            motion.facing.unwrap_or(transform.rotation) * Vec3::Z
        });
    // A refusal only says why: the tick goes on to the other input, so walking
    // never stutters.
    let dodge = controls
        .take_dodge(facing)
        .filter(|&dodge| match journal.atlas.check(0, dodge) {
            Ok(()) => true,
            Err(reason) => {
                conversation.rejection(journal.sim().tick(), reason);
                false
            }
        });
    let nearest = journal.nearest();
    let input = InputState {
        at,
        pack: journal.sim().inventory(0).unwrap(),
        nearby: nearest
            .filter(|&(_, d)| d <= REACH_SQ_MM)
            .map(|(r, _)| (r.profile.id, interaction(r))),
        offer: journal.offer(nearest.map(|(r, _)| r)),
        settling: false,
    };
    let chosen = match dodge {
        Some(dodge) => {
            // A dodge goes first, but it does not keep a stale G alive.
            if let Err(reason) = controls.review_gift(&input) {
                conversation.rejection(journal.sim().tick(), reason);
            }
            Ok(dodge)
        }
        None => controls.intent(input, &valley),
    };
    let combat_xp = |journal: &RegionJournal| {
        journal
            .sim()
            .disciplines(0)
            .unwrap()
            .xp(elnath_core::DISCIPLINE_COMBAT)
    };
    let before = combat_xp(&journal);
    let result = chosen.and_then(|intent| {
        let gift = match intent {
            RegionIntent::Gift(_, slot) | RegionIntent::UseItem(slot) => {
                // A panel's slot can be stale. The submission then says why.
                (journal.sim().inventory(0)).and_then(|pack| pack.items().get(slot).copied())
            }
            _ => None,
        };
        if let Some(crossing) = journal.submit(intent)?
            && let Err(reason) = crossing.outcome
        {
            conversation.rejection(journal.atlas.tick(), reason);
        }
        Ok((intent, gift))
    });
    if let Ok(intent) = chosen {
        audio.craft(intent, result.is_ok());
    }
    // Prompts advance on what the simulation accepted, never on a key.
    let end = journal.sim().actor(0).map(|at| (journal.region(), at));
    if result.is_ok() && end.is_some_and(|end| travelled(start, end)) {
        scaffold.record_action(PlayerAction::Moved);
    }
    match result {
        Err(reason) => {
            // Rejection is atomic. Record an idle tick so time and replay keep moving.
            journal
                .submit(RegionIntent::Move([0; 3]))
                .expect("valid idle tick");
            conversation.rejection(journal.sim().tick(), reason);
        }
        Ok((RegionIntent::Buy { .. }, _)) => {
            let item = journal.sim().inventory(0).unwrap().items().last().unwrap();
            conversation.feedback.show(
                journal.sim().tick(),
                format!("Bought {}", conversation.speech.item(item.kind)),
            );
        }
        Ok((RegionIntent::UseItem(_), Some(item))) => {
            conversation.feedback.show(
                journal.sim().tick(),
                tr!(
                    conversation.speech,
                    "used",
                    item = conversation.speech.item(item.kind)
                ),
            );
        }
        Ok((RegionIntent::Gift(id, _), Some(item))) => {
            scaffold.record_action(PlayerAction::Interacted);
            scaffold.record_action(PlayerAction::Socialized);
            let slot = journal.sim().slot(id).unwrap();
            let recipient = &journal.sim().residents()[slot];
            let reply = recipient.gift_reply(0, item);
            let filled = matches!(reply, elnath_core::Dialogue::OrderFilled { .. });
            if filled {
                audio.cues.write(crate::sound::Cue::Order);
            }
            let label = tr!(
                conversation.speech,
                if filled { "gifted-order" } else { "gifted" },
                item = conversation.speech.item(item.kind),
                name = recipient.profile.name.as_str()
            );
            conversation.present_reply(journal.sim().tick(), slot, &label, reply);
        }
        Ok((action @ (RegionIntent::Greet(id) | RegionIntent::Help(id)), _)) => {
            scaffold.record_action(PlayerAction::Interacted);
            if matches!(action, RegionIntent::Help(_)) {
                scaffold.record_action(PlayerAction::Socialized);
            }
            let sim = journal.sim();
            if let Some(reply) = sim.reply(0, action) {
                let slot = sim.slot(id).unwrap();
                conversation.present_reply(
                    sim.tick(),
                    slot,
                    &sim.residents()[slot].profile.name,
                    reply,
                );
            }
        }
        Ok((RegionIntent::Gather | RegionIntent::Craft(_), _))
            if journal.sim().task(0).is_none() =>
        {
            let item = journal.sim().inventory(0).unwrap().items().last().unwrap();
            scaffold.record_action(produced(item));
            audio.cues.write(if item.provenance.is_some() {
                crate::sound::Cue::Forge
            } else {
                crate::sound::Cue::Gather
            });
            conversation
                .feedback
                .product(journal.sim().tick(), item, &conversation.speech);
        }
        _ => {}
    }
    audio.impact(before, combat_xp(&journal));
    if journal.sim().task(0).is_none() {
        controls.work = None;
    }
    let sim = journal.sim();
    let player = sim.actor(0).unwrap();
    let arrived = journal.region() != valley.id;
    for (mut motion, _, resident) in &mut actors {
        if arrived {
            if resident.is_none() {
                *motion = Motion::new(player);
            }
            continue;
        }
        let position = match resident {
            Some(r) => sim.residents()[r.slot].position(),
            None => player,
        };
        motion.previous = motion.current;
        motion.current = Motion::feet(position);
        // Retain the last heading even if a catch-up frame ends on an idle tick.
        let mut travel = motion.current - motion.previous;
        if travel.xz() == Vec2::ZERO
            && resident.is_some_and(|r| sim.residents()[r.slot].routine.responding_to == Some(0))
        {
            travel = Motion::feet(player) - motion.current;
        }
        if travel.xz() != Vec2::ZERO {
            motion.facing = Some(Quat::from_rotation_y(travel.x.atan2(travel.z)));
        }
    }
}

fn interpolate(time: Res<Time<Fixed>>, mut actors: Query<(&Motion, &mut Transform)>) {
    let alpha = time.overstep_fraction();
    for (motion, mut transform) in &mut actors {
        transform.translation = motion.previous.lerp(motion.current, alpha);
        if let Some(facing) = motion.facing {
            transform.rotation = facing;
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::{Player, REGION, avatar, setup};
    use bevy::time::{TimePlugin, TimeUpdateStrategy};
    use std::time::Duration;

    #[test]
    fn window_light_is_set_before_the_setts_soak_in_the_same_frame() {
        let mut app = App::new();
        crate::atmosphere::register(&mut app);
        wet_surfaces(&mut app);
        let lit = IntoSystem::into_system(crate::atmosphere::illuminate).system_type();
        let soak = IntoSystem::into_system(crate::masonry::soak).system_type();
        app.world_mut()
            .try_schedule_scope(Update, |world, schedule| {
                schedule.initialize(world).unwrap();
                let order: Vec<_> = schedule
                    .systems()
                    .unwrap()
                    .map(|(key, system)| (system.system_type(), key))
                    .collect();
                let at = |wanted| order.iter().position(|&(kind, _)| kind == wanted).unwrap();
                let (first, second) = (at(lit), at(soak));
                assert!(
                    first < second,
                    "illuminate {first} must precede soak {second}"
                );
                // Both touch `PaneGlow`, so a missing edge shows as an ambiguity
                // even when the executor happens to sort the pair this way.
                let pair = [order[first].1, order[second].1];
                assert!(
                    !schedule
                        .graph()
                        .conflicting_systems()
                        .0
                        .iter()
                        .any(|(a, b, _)| pair.contains(a) && pair.contains(b)),
                    "illuminate and soak are unordered"
                );
            })
            .unwrap();
    }

    fn scene() -> App {
        let mut app = App::new();
        app.add_plugins(TimePlugin)
            .init_resource::<ButtonInput<KeyCode>>()
            .init_resource::<Speech>()
            .init_resource::<avatar::Wardrobe>()
            .init_resource::<Assets<Mesh>>()
            .init_resource::<Assets<StandardMaterial>>()
            .init_resource::<Assets<crate::fade::Pane>>()
            .init_resource::<Assets<Image>>()
            .init_resource::<Assets<bevy_grass::GrassStyle>>()
            .init_resource::<Assets<paint::Paint>>()
            .init_resource::<Assets<crate::masonry::Masonry>>()
            .init_resource::<Assets<bevy_vrm1::prelude::MToonMaterial>>()
            .add_systems(Startup, ((setup, crate::stream).chain(), hud::spawn));
        app
    }

    pub(crate) fn client() -> App {
        client_in("en-US")
    }

    pub(crate) fn client_in(locale: &str) -> App {
        client_of(REGION.seed, locale)
    }

    /// Starts on one thread, so two of these apps give the player the same entity.
    pub(crate) fn repeatable_client() -> App {
        let mut app = unstarted(REGION.seed, "en-US");
        profile::single_threaded(&mut app);
        frame(&mut app, 0);
        app
    }

    fn client_of(seed: u64, locale: &str) -> App {
        start_client(scene(), seed, locale)
    }

    /// A client whose solo journal starts from `atlas`, which must be of
    /// `REGION`'s seed.
    pub(crate) fn client_from(atlas: Atlas) -> App {
        let mut app = scene();
        app.insert_resource(RegionJournal::new(atlas))
            .insert_resource(Speech::new("en-US"))
            .add_plugins(RegionPlugin);
        frame(&mut app, 0);
        app
    }

    fn start_client(app: App, seed: u64, locale: &str) -> App {
        let mut app = with_journal(app, seed, locale);
        frame(&mut app, 0);
        app
    }

    fn unstarted(seed: u64, locale: &str) -> App {
        with_journal(scene(), seed, locale)
    }

    fn with_journal(mut app: App, seed: u64, locale: &str) -> App {
        app.insert_resource(RegionJournal::new(
            Atlas::new(seed, 1, elnath_worldgen::generate).unwrap(),
        ))
        .insert_resource(Speech::new(locale))
        .add_plugins(RegionPlugin);
        app
    }

    pub(crate) fn frame(app: &mut App, ms: u64) {
        app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(
            ms,
        )));
        app.update();
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .clear();
    }

    pub(crate) fn sim(app: &App) -> &Simulation {
        app.world().resource::<RegionJournal>().sim()
    }

    pub(crate) fn press(app: &mut App, key: KeyCode) {
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(key);
    }

    pub(crate) fn hold(app: &mut App, key: KeyCode, quarters: usize) {
        press(app, key);
        for _ in 0..quarters {
            frame(app, 250);
        }
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .release(key);
        frame(app, 17);
    }

    pub(crate) fn lines(app: &mut App) -> String {
        let world = app.world_mut();
        world
            .query::<&Text>()
            .iter(world)
            .map(|t| t.0.as_str())
            // A brace is a missing message or variable, never shipped text.
            .inspect(|text| assert!(!text.contains('{'), "{text}"))
            .collect::<Vec<_>>()
            .join("\n")
    }

    // The headless scene uses fallback geometry. Observe the same VRM
    // control components without starting a renderer.
    fn observe_face(app: &mut App, slot: usize) -> Entity {
        let world = app.world_mut();
        let actor = world
            .query::<(Entity, &Resident)>()
            .iter(world)
            .find(|(_, resident)| resident.slot == slot)
            .unwrap()
            .0;
        let mut root = world.spawn(ChildOf(actor));
        let id = root.id();
        root.insert((
            crate::expression::Performance::seeded(0),
            bevy_vrm1::prelude::ExpressionOverrides::default(),
        ));
        id
    }

    fn weights(app: &App, face: Entity) -> &bevy_vrm1::prelude::ExpressionOverrides {
        app.world().get(face).unwrap()
    }

    fn wait_for_visitor(app: &mut App) {
        for _ in 0..120 {
            if app
                .world()
                .resource::<RegionJournal>()
                .nearest()
                .is_some_and(|(_, d)| d <= REACH_SQ_MM)
            {
                return;
            }
            frame(app, 250);
        }
        panic!("No visitor at the plaza: {}", lines(app));
    }

    /// Stands still until every resident has walked out of gift reach.
    fn wait_until_alone(app: &mut App) {
        for _ in 0..120 {
            if app
                .world()
                .resource::<RegionJournal>()
                .nearest()
                .is_none_or(|(_, d)| d > REACH_SQ_MM)
            {
                return;
            }
            frame(app, 250);
        }
        panic!("A resident stayed within reach: {}", lines(app));
    }

    /// A client seated on an in-process server around this atlas, that server
    /// and the client's first snapshot. Every update is one tick: on the wall
    /// clock, how many updates the handshake takes depends on the host's speed.
    pub(crate) fn seat(atlas: Atlas) -> (App, App, crate::online::Snapshot) {
        use elnath_net as net;
        let mut server = net::server(atlas, net::LOOPBACK_KEY, net::LOOPBACK_SEAT_KEY, None);
        ready(&mut server);
        let (client, snapshot) = join(&mut server, 0);
        (client, server, snapshot)
    }

    fn ready(instance: &mut App) {
        instance.insert_resource(TimeUpdateStrategy::ManualDuration(elnath_net::TICK));
        instance.finish();
        instance.cleanup();
    }

    /// Another client, in this seat of a server from `seat`.
    pub(crate) fn join(server: &mut App, slot: u16) -> (App, crate::online::Snapshot) {
        use crate::online::Snapshot;
        use elnath_net as net;
        let mut client = net::client();
        ready(&mut client);
        net::join_local(
            &mut client,
            server,
            net::credentials(
                "127.0.0.1:5000".parse().unwrap(),
                net::LOOPBACK_KEY,
                &net::loopback_token(Some(slot), u64::from(slot) + 1).unwrap(),
            )
            .unwrap(),
        )
        .unwrap();
        let snapshot = (0..600)
            .find_map(|_| {
                client.update();
                server.update();
                Snapshot::read(&mut client)
            })
            .expect("local seat");
        (client, snapshot)
    }

    /// The desktop scene seated on an in-process server around this atlas.
    pub(crate) fn connect(atlas: Atlas, locale: &str) -> (App, App) {
        let (client, server, snapshot) = seat(atlas);
        let mut app = scene();
        app.insert_resource(Speech::new(locale));
        crate::online::attach(&mut app, client, snapshot);
        app.add_plugins(RegionPlugin);
        frame(&mut app, 0);
        (app, server)
    }

    /// Hand a solo atlas to the server through its save bytes.
    fn handover(solo: &App) -> Atlas {
        let bytes = solo.world().resource::<RegionJournal>().atlas.save();
        Atlas::restore(elnath_worldgen::generate, &bytes.unwrap()).unwrap()
    }

    /// Hold a key on a connected desktop and collect each toast it showed.
    fn connected_hold(app: &mut App, server: &mut App, key: KeyCode, frames: usize) -> Vec<String> {
        let mut toasts: Vec<String> = vec![];
        let mut step = |app: &mut App| {
            frame(app, 17);
            server.update();
            let world = app.world_mut();
            let toast = world
                .query::<(&hud::Field, &Text)>()
                .iter(world)
                .find(|(field, _)| matches!(field, hud::Field::Toast))
                .unwrap()
                .1
                .0
                .clone();
            // Progress counts up while the key is down.
            if !toast.is_empty() && !toast.ends_with('%') && toasts.last() != Some(&toast) {
                toasts.push(toast);
            }
        };
        press(app, key);
        for _ in 0..frames {
            step(app);
        }
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .release(key);
        for _ in 0..8 {
            step(app);
        }
        toasts
    }

    #[test]
    fn connected_shift_dodges_once_a_press_and_poses_it_without_a_bar() {
        use crate::secondary::{Response, replicated};
        let atlas = Atlas::new(REGION.seed, 1, elnath_worldgen::generate).unwrap();
        let (mut app, mut server) = connect(atlas, "en-US");
        let world = app.world_mut();
        let player = world
            .query_filtered::<Entity, With<Player>>()
            .single(world)
            .unwrap();
        let [rig, ..] = crate::locomotion::test_rig(world, player);
        app.add_systems(Update, replicated.after(crate::online::present));
        let release = |app: &mut App, key| {
            app.world_mut()
                .resource_mut::<ButtonInput<KeyCode>>()
                .release(key);
        };
        // The heading of every dodge the server started, and the frames the
        // rig spent in a dodge and in its burst.
        let mut run = |app: &mut App, frames| {
            let (mut dodges, mut dodging, mut posed) = (vec![], false, [0; 2]);
            for _ in 0..frames {
                frame(app, 17);
                server.update();
                let zone = server.world().resource::<elnath_net::ZoneServer>();
                let dodge = zone.sim(0).unwrap().dodge(0);
                if let Some(dodge) = dodge.filter(|_| !dodging) {
                    let [x, z] = dodge.direction().map(f32::from);
                    dodges.push(Vec2::new(x, z).normalize());
                }
                dodging = dodge.is_some();
                let gait = &app.world().get::<Response>(rig).unwrap().gait;
                posed[0] += usize::from(gait.dodging);
                posed[1] += usize::from(gait.dashing);
            }
            (dodges, posed)
        };
        let forward = |app: &App| {
            let facing = app.world().get::<Transform>(player).unwrap().rotation;
            (facing * Vec3::Z).xz().normalize()
        };
        assert!(run(&mut app, 10).0.is_empty());

        // Standing: ahead. Twice the same way is two dodges, not a repeat.
        let ahead = forward(&app);
        for key in [KeyCode::ShiftLeft, KeyCode::ShiftRight] {
            // Held down all along, which is still one press.
            press(&mut app, key);
            let (dodges, [dodging, dashing]) = run(&mut app, 70);
            release(&mut app, key);
            assert_eq!(dodges.len(), 1);
            assert!(dodges[0].dot(ahead) > 0.99, "{dodges:?} {ahead}");
            // Nor does the end of the slide turn the body.
            assert!(forward(&app).dot(ahead) > 0.99, "{}", forward(&app));
            let burst = usize::from(elnath_sim::DODGE_TICKS);
            let whole = burst + usize::from(elnath_sim::DODGE_RECOVERY_TICKS);
            // A 17 ms frame now and then takes in two ticks.
            assert!((burst - 2..=burst + 2).contains(&dashing), "{dashing}");
            assert!((whole - 3..=whole + 2).contains(&dodging), "{dodging}");
        }

        // Walking: along the walk, which goes on afterwards.
        let me = |app: &App| {
            let PositionMm([x, _, z]) = app.world().resource::<crate::online::Snapshot>().me;
            Vec2::new(x as f32, z as f32)
        };
        press(&mut app, KeyCode::KeyD);
        let from = me(&app);
        assert!(run(&mut app, 20).0.is_empty());
        // The path walked. The body may still be turning toward it.
        let walk = (me(&app) - from).normalize();
        press(&mut app, KeyCode::ShiftLeft);
        let (dodges, _) = run(&mut app, 70);
        release(&mut app, KeyCode::ShiftLeft);
        assert_eq!(dodges.len(), 1);
        assert!(dodges[0].dot(walk) > 0.99, "{dodges:?} {walk}");
        let from = me(&app);
        run(&mut app, 20);
        assert_ne!(from, me(&app));
        release(&mut app, KeyCode::KeyD);
        assert!(!lines(&mut app).contains("STAMINA"));
    }

    #[test]
    fn connected_craft_shows_one_receipt_though_the_pack_shrinks() {
        use KeyCode::*;
        // The solo cottage route on seed 42, ending with one clay and one reed.
        let mut solo = client();
        let world = solo.world_mut();
        world.query::<&mut Chase>().single_mut(world).unwrap().yaw = 0.;
        for (key, quarters) in [
            (KeyF, 5),
            (KeyA, 14),
            (KeyS, 11),
            (KeyF, 5),
            (KeyW, 11),
            (KeyD, 9),
            (KeyW, 2),
        ] {
            hold(&mut solo, key, quarters);
        }
        assert_eq!(sim(&solo).inventory(0).unwrap().items().len(), 2);
        for (locale, crafted, gathered, empty, dose) in [
            (
                "en-US",
                "Crafted Pot Q30 / Maker #0",
                "Gathered   +1 ",
                "Missing materials",
                "Craft a tonic or ration first",
            ),
            (
                "ja-JP",
                "Tsubo Q30 kansei / Sakusha #0",
                "Saishuu   +1 ",
                "Zairyou ga tarinai",
                "Mazu kusuri ka bentou o tsukurou",
            ),
        ] {
            let (mut app, mut server) = connect(handover(&solo), locale);
            let mut play = |key, frames| connected_hold(&mut app, &mut server, key, frames);
            let toasts = play(KeyC, 150);
            assert_eq!(toasts.len(), 1, "{toasts:?}");
            assert!(toasts[0].starts_with(crafted), "{toasts:?}");
            // The server refuses the next craft, and that reason replaces it.
            let toasts = play(KeyC, 20);
            assert_eq!(toasts.last().unwrap(), empty, "{toasts:?}");
            // This refusal never leaves the desktop.
            let toasts = play(KeyU, 2);
            assert_eq!(toasts.last().unwrap(), dose, "{toasts:?}");
            let toasts = play(KeyF, 80);
            let receipt = toasts.last().unwrap();
            assert!(receipt.starts_with(gathered), "{toasts:?}");
            let owner = &app.world().resource::<crate::online::Snapshot>().owner;
            assert_eq!(owner.inventory.items().len(), 2);
            assert_eq!(owner.inventory.items()[0].kind, ItemKind::Pot);
        }
    }

    #[test]
    fn connected_gift_keeps_its_thanks_and_first_greeting_precedes_help() {
        use KeyCode::*;
        use elnath_core::Dialogue;
        // Carry one craft to the plaza and wait for a visitor.
        let mut solo = client();
        let world = solo.world_mut();
        world.query::<&mut Chase>().single_mut(world).unwrap().yaw = 0.;
        for (key, quarters) in [
            (KeyF, 5),
            (KeyA, 14),
            (KeyS, 11),
            (KeyF, 5),
            (KeyW, 11),
            (KeyD, 9),
            (KeyW, 2),
            (KeyC, 8),
            (KeyS, 2),
            (KeyD, 5),
        ] {
            hold(&mut solo, key, quarters);
        }
        assert_eq!(newest_craft(sim(&solo).inventory(0).unwrap()), Some(0));
        wait_for_visitor(&mut solo);
        for keys in [[KeyG, KeyE], [KeyE, KeyE]] {
            let (mut app, mut server) = connect(handover(&solo), "en-US");
            // Resident poses arrive a few updates after the player's own.
            for _ in 0..20 {
                frame(&mut app, 17);
                server.update();
            }
            let (slot, name, personality) = {
                let world = app.world();
                let valley = world.resource::<Valley>();
                let near = world.resource::<crate::online::Snapshot>().nearest(valley);
                let (slot, d, action) = near.unwrap();
                assert!(d <= REACH_SQ_MM && matches!(action, RegionIntent::Greet(_)));
                let npc = &valley.houses[slot].resident;
                (slot, npc.name.clone(), npc.personality)
            };
            let first = connected_hold(&mut app, &mut server, keys[0], 12);
            let second = connected_hold(&mut app, &mut server, keys[1], 12);
            let owner = &app.world().resource::<crate::online::Snapshot>().owner;
            assert_eq!(owner.met, [slot as u16]);
            assert_eq!(owner.rejected, None);
            // The next submission clears the reply from the owner message.
            let zone = server.world().resource::<elnath_net::ZoneServer>();
            let sim = zone.sim(0).unwrap();
            let id = sim.residents()[slot].profile.id;
            let help = sim.reply(0, RegionIntent::Help(id)).unwrap();
            assert!(matches!(
                help,
                Dialogue::Offer { .. } | Dialogue::Help { .. }
            ));
            let speech = app.world().resource::<Speech>();
            let said = |dialogue| format!("{name}   /   {}", speech.resolve(dialogue));
            // A first gift also introduces the giver. Only its thanks shows.
            assert_eq!(
                first,
                [said(if keys[0] == KeyG {
                    Dialogue::Thanks
                } else {
                    Dialogue::Greeting(personality)
                })]
            );
            assert_eq!(second.last(), Some(&said(help)), "{second:?}");
            assert_eq!(owner.inventory.items().is_empty(), keys[0] == KeyG);
        }
    }

    #[test]
    fn receipts_follow_new_work_through_coalesced_updates() {
        use crate::online::finished;
        use elnath_core::{Item, Skill};
        let old = {
            let mut owner = network_snapshot().owner;
            for kind in [
                ItemKind::Clay,
                ItemKind::Reed,
                ItemKind::Clay,
                ItemKind::Reed,
            ] {
                owner.inventory.add(Item::raw(kind)).unwrap();
            }
            owner
        };
        assert_eq!(finished(&old, &old), None);
        // Two inputs for one product, then a second identical recipe.
        let mut one = old.clone();
        let pot = one.inventory.craft(ItemKind::Pot, 1, 60, 0).unwrap();
        assert_eq!(finished(&old, &one), Some(&pot));
        assert_eq!(finished(&one, &one), None);
        let mut two = one.clone();
        let next = two.inventory.craft(ItemKind::Pot, 1, 180, 0).unwrap();
        assert_eq!(finished(&one, &two), Some(&next));
        // Giving away the newest craft exposes an old stamp, not a new one.
        let mut gave = two.clone();
        gave.inventory.take(1).unwrap();
        assert_eq!(finished(&two, &gave), None);
        // Giving away a craft from behind a raw item announces nothing.
        let mut behind = one.clone();
        behind.inventory.add(Item::raw(ItemKind::Ore)).unwrap();
        let mut left = behind.clone();
        left.inventory.take(2).unwrap();
        assert_eq!(left.inventory.items().last().unwrap().kind, ItemKind::Ore);
        assert_eq!(finished(&behind, &left), None);
        // A gather and a gift in one update leave the length unchanged.
        let mut swapped = two.clone();
        swapped.inventory.take(0).unwrap();
        swapped.inventory.add(Item::raw(ItemKind::Ore)).unwrap();
        swapped.skills.practise(Skill::Foraging);
        assert_eq!(finished(&two, &swapped), Some(&Item::raw(ItemKind::Ore)));
        // An emptied pack has no newest item.
        let mut empty = gave.clone();
        empty.inventory.take(0).unwrap();
        assert_eq!(finished(&gave, &empty), None);
    }

    #[test]
    fn connected_pause_keeps_the_link_until_heartbeats_stop() {
        use crate::online::{Snapshot, deliver};
        use elnath_net::ZoneServer;

        let atlas = Atlas::new(REGION.seed, 1, elnath_worldgen::generate).unwrap();
        let (mut app, mut server) = connect(atlas, "en-US");
        server.world_mut().resource_mut::<ZoneServer>().pause(true);
        let tick = server.world().resource::<ZoneServer>().atlas().tick();
        // Both netcode clocks advance by TICK on every update, even with
        // the atlas frozen. Check each frame so an exit cannot age out.
        for _ in 0..11 * elnath_core::TICKS_PER_SECOND {
            server.update();
            frame(&mut app, 17);
            assert_eq!(app.should_exit(), None);
        }
        let paused = app.world().resource::<Snapshot>().clone();
        assert_eq!(paused.tick, tick);
        assert!(server.world().resource::<ZoneServer>().connected(0));

        // Let resumed poses arrive before the owner's region is available.
        // Keep the last complete frame until the two streams agree again.
        deliver(&mut app, |owner| owner.region = None);
        server.world_mut().resource_mut::<ZoneServer>().pause(false);
        press(&mut app, KeyCode::Space);
        for _ in 0..12 {
            frame(&mut app, 17);
            server.update();
            assert_eq!(app.should_exit(), None);
            assert_eq!(app.world().resource::<Snapshot>().tick, tick);
        }
        server.world_mut().resource_mut::<ZoneServer>().pause(true);
        let zone = server.world().resource::<ZoneServer>();
        let resumed_tick = zone.atlas().tick();
        let at = zone.sim(0).unwrap().actor(0).unwrap();
        assert!(resumed_tick > tick);
        assert_ne!(at, paused.me);
        deliver(&mut app, |owner| owner.region = Some(paused.region));
        for _ in 0..12 {
            server.update();
            frame(&mut app, 17);
            assert_eq!(app.should_exit(), None);
        }
        let resumed = app.world().resource::<Snapshot>();
        assert_eq!(resumed.tick, resumed_tick);
        assert_eq!(resumed.me, at);
        assert_eq!(resumed.owner.body.position, at);
        assert_ne!(resumed.owner.seq, paused.owner.seq);

        // Keep the channel open but stop pumping the server. Its last
        // snapshot must not mask the three-second netcode timeout.
        for _ in 0..4 * elnath_core::TICKS_PER_SECOND {
            frame(&mut app, 17);
            if let Some(exit) = app.should_exit() {
                assert!(exit.is_error());
                return;
            }
        }
        panic!("silent link stayed connected");
    }

    #[test]
    fn connected_input_moves_the_avatar_before_the_server_steps() {
        use crate::online::Snapshot;
        use elnath_net as net;
        let atlas = Atlas::new(REGION.seed, 1, elnath_worldgen::generate).unwrap();
        let (mut app, server) = connect(atlas, "en-US");
        let start = app.world().resource::<Snapshot>().me;
        press(&mut app, KeyCode::Space);
        frame(&mut app, 7);
        let world = app.world_mut();
        let feet = world
            .query_filtered::<&Transform, With<Player>>()
            .single(world)
            .unwrap()
            .translation;
        let rise = feet.y - Motion::feet(start).y;
        assert!(rise > 0. && rise < 0.075, "fractional jump {rise}");
        assert_eq!(world.resource::<Snapshot>().me, start);
        assert_eq!(
            server
                .world()
                .resource::<net::ZoneServer>()
                .sim(0)
                .unwrap()
                .actor(0),
            Some(start)
        );
    }

    pub(crate) fn network_snapshot() -> crate::online::Snapshot {
        use elnath_net::{OwnerState, Who};
        let region = elnath_core::RegionId { seed: 8, ..REGION };
        let bundle = elnath_worldgen::generate(region).unwrap();
        let body = Simulation::new(&bundle, 2).unwrap().actor_body(1).unwrap();
        let me = body.position;
        // One metre east of the actual spawn, keeping height and depth fixed.
        let [x, y, z] = me.0;
        let other = PositionMm([x + 1000, y, z]);
        let owner = OwnerState {
            expedition: None,
            body,
            slot: 1,
            region: Some(region),
            seq: 0,
            remaining: 0,
            inventory: default(),
            skills: default(),
            disciplines: default(),
            boosts: default(),
            commissions: vec![],
            material: ItemKind::Clay,
            work_ticks: [60, 120],
            met: vec![],
            task: None,
            rejected: None,
            mastery: Default::default(),
            board: Default::default(),
            world_id: default(),
            world_generation: 0,
            plot_sites: vec![],
            help: None,
        };
        crate::online::Snapshot {
            bridge: elnath_sim::BridgeState {
                repair: elnath_sim::Repair::Seeking,
                claim: 1,
                until_ebb: 450,
            },
            region,
            me,
            action: default(),
            actions: default(),
            owner,
            tick: 50,
            world_generation: 0,
            poses: [(Who::Actor(1), me), (Who::Actor(0), other)].into(),
        }
    }

    #[test]
    fn connected_help_and_news_share_the_hud_and_addressed_face_once() {
        use crate::online::{Snapshot, present_help, sync_avatars};
        use bevy::ecs::system::RunSystemOnce;
        use elnath_core::Dialogue;
        use elnath_net::{HelpLine::*, HelpReply, Who};
        for locale in ["en-US", "ja-JP"] {
            let mut app = scene();
            let mut snapshot = network_snapshot();
            snapshot.poses.insert(Who::Resident(0), snapshot.me);
            app.insert_resource(snapshot)
                .insert_resource(Speech::new(locale))
                .init_resource::<hud::Feedback>()
                .init_resource::<Controls>()
                .add_systems(PreUpdate, (crate::stream, sync_avatars).chain())
                .add_systems(Update, hud::refresh);
            crate::expression::register(&mut app);
            frame(&mut app, 0);
            if locale == "ja-JP" {
                assert!(lines(&mut app).contains("ONRAIN   /   Pureiyaa 2"));
            }
            let face = observe_face(&mut app, 0);
            let name = app.world().resource::<Valley>().houses[1]
                .resident
                .name
                .clone();
            let witness = name.as_str();
            let order = elnath_sim::Commission {
                kind: ItemKind::Pot,
                minimum_quality: 58,
            };
            let play = |app: &mut App, help: HelpReply, seq: u32| {
                app.world_mut()
                    .run_system_once(
                        move |valley: Res<Valley>,
                              mut old: ResMut<Snapshot>,
                              mut conversation: Conversation| {
                            let mut next = old.clone();
                            next.owner.seq = seq;
                            next.owner.help = Some(help);
                            let spoken = present_help(&valley, &old, &next, &mut conversation);
                            old.owner = next.owner;
                            spoken
                        },
                    )
                    .unwrap()
            };
            for (index, (line, dialogue)) in [
                (Favours(2), Dialogue::Help { favours: 2 }),
                (
                    Offer(order),
                    Dialogue::Offer {
                        kind: order.kind,
                        minimum_quality: 58,
                    },
                ),
                (
                    NewsCraft {
                        witness: 1,
                        maker: 3,
                        quality: 44,
                    },
                    Dialogue::NewsCraft {
                        witness,
                        maker: 3,
                        quality: 44,
                    },
                ),
                (NewsHelp(1), Dialogue::NewsHelp { witness }),
                (NewsStorm(1), Dialogue::NewsStorm { witness }),
                (NewsSupplies(1), Dialogue::NewsSupplies { witness }),
                (NewsSpace(1), Dialogue::NewsSpace { witness }),
            ]
            .into_iter()
            .enumerate()
            {
                let help = HelpReply { resident: 0, line };
                let seq = index as u32 + 1;
                assert!(play(&mut app, help, seq));
                assert!(!play(&mut app, help, seq));
                let expected = app.world().resource::<Speech>().resolve(dialogue);
                let mut vowel = false;
                for _ in 0..6 {
                    frame(&mut app, 50);
                    vowel |= crate::viseme::NAMES
                        .iter()
                        .any(|&key| weights(&app, face).0[key] > 0.01);
                }
                assert!(
                    vowel && lines(&mut app).contains(&expected),
                    "{locale} {expected}"
                );
            }
            assert!(!play(
                &mut app,
                HelpReply {
                    resident: 0,
                    line: NewsStorm(u16::MAX)
                },
                9
            ));
            assert!(!play(
                &mut app,
                HelpReply {
                    resident: u16::MAX,
                    line: Favours(1)
                },
                10
            ));
            assert!(!app.world().contains_resource::<RegionJournal>());
        }
    }

    #[test]
    fn network_scene_tracks_the_assigned_slot_and_removes_departed_peers() {
        use crate::online::{Snapshot, present, sync_avatars};
        use crate::secondary::{self, Response};
        use elnath_net::Who;
        let mut app = scene();
        let snapshot = network_snapshot();
        let me = snapshot.me;
        let other = snapshot.poses[&Who::Actor(0)];
        app.insert_resource(snapshot)
            .init_resource::<hud::Feedback>()
            .init_resource::<Controls>()
            .add_systems(PreUpdate, (crate::stream, present, sync_avatars).chain())
            .add_systems(Update, hud::refresh);
        frame(&mut app, 0);
        secondary::register(&mut app);
        assert!(lines(&mut app).contains("Player 2   /   1 nearby"));
        assert!(lines(&mut app).contains("Bridge closed 0/2"));
        let world = app.world_mut();
        assert!(!world.contains_resource::<RegionJournal>());
        let player = world
            .query_filtered::<&Transform, With<Player>>()
            .single(world)
            .unwrap();
        assert_eq!(player.translation, Motion::feet(me));
        let mut peers = world.query::<(Entity, &Who, &Transform)>();
        let (entity, who, at) = peers.single(world).unwrap();
        assert_eq!(*who, Who::Actor(0));
        assert_eq!(at.translation, Motion::feet(other));
        let rig = world.spawn((ChildOf(entity), Response::default())).id();
        world.resource_mut::<Snapshot>().bridge.repair =
            elnath_sim::Repair::Open(elnath_core::Receipt {
                carrier: elnath_core::Actor::B,
                maker: Some(elnath_core::Actor::A),
                tick: 8370,
            });
        world.resource_mut::<Snapshot>().tick += 3;
        world
            .resource_mut::<Snapshot>()
            .poses
            .insert(Who::Actor(0), me);
        // Advance the render clock by the same three ticks as the snapshot.
        frame(&mut app, 50);
        let board = lines(&mut app);
        assert!(board.contains("Bridge open 2/2"));
        assert!(board.contains("P2 delivered + P1 seal"));
        assert!(board.contains("Inspection available"));
        // Stay on the first pose during the three-tick buffer, then sample
        // halfway between the two authoritative points at 75 ms.
        let position = |app: &App| app.world().get::<Transform>(entity).unwrap().translation;
        assert_eq!(position(&app), Motion::feet(other));
        frame(&mut app, 25);
        let midpoint = Motion::feet(other).lerp(Motion::feet(me), 0.5);
        assert!(
            position(&app).distance(midpoint) < 0.002,
            "observed {:?}, expected {midpoint:?}",
            position(&app)
        );
        frame(&mut app, 64);
        assert_eq!(position(&app), Motion::feet(me));

        // Exercise a second pair of packets at the slower 12-tick cadence.
        let mut snapshot = app.world_mut().resource_mut::<Snapshot>();
        snapshot.tick += 12;
        snapshot.poses.insert(Who::Actor(0), other);
        frame(&mut app, 16);
        let mut snapshot = app.world_mut().resource_mut::<Snapshot>();
        snapshot.tick += 12;
        snapshot.poses.insert(Who::Actor(0), me);
        frame(&mut app, 16);
        let wind = app.world().get::<Response>(rig).unwrap().wind();
        assert!(wind.x > 0.2);
        frame(&mut app, 16);
        assert_eq!(app.world().get::<Response>(rig).unwrap().wind(), wind);
        frame(&mut app, 250);
        frame(&mut app, 250);

        assert_eq!(
            app.world().get::<Transform>(entity).unwrap().translation,
            Motion::feet(me)
        );
        app.world_mut()
            .resource_mut::<Snapshot>()
            .poses
            .remove(&Who::Actor(0));
        frame(&mut app, 16);
        assert!(app.world().get_entity(entity).is_err());
        let world = app.world_mut();
        let old = world
            .query_filtered::<Entity, With<bevy_grass::GrassField>>()
            .single(world)
            .unwrap();
        let mut next = world.resource_mut::<Snapshot>();
        next.region.x = 1;
        next.owner.region = Some(next.region);
        next.poses.insert(Who::Resident(0), other);
        frame(&mut app, 16);
        assert!(app.world().get_entity(old).is_err());
        assert!(lines(&mut app).contains("REGION  1 , 0    SEED 8"));
        let world = app.world_mut();
        let name = world
            .query_filtered::<&Name, With<Resident>>()
            .single(world)
            .unwrap();
        assert_eq!(
            name.as_str(),
            world.resource::<Valley>().houses[0].resident.name
        );
    }

    #[test]
    fn solo_border_replaces_the_scene_snaps_motion_and_replays() {
        use crate::RegionVisual;
        let mut app = scene();
        app.insert_resource(RegionJournal::new(
            Atlas::new(8, 1, elnath_worldgen::generate).unwrap(),
        ))
        .add_plugins(RegionPlugin);
        frame(&mut app, 0);
        let world = app.world_mut();
        world.query::<&mut Chase>().single_mut(world).unwrap().yaw = 0.;
        let old: Vec<_> = world
            .query_filtered::<Entity, With<RegionVisual>>()
            .iter(world)
            .collect();
        let count = world
            .query::<&crate::atmosphere::Particle>()
            .iter(world)
            .count();
        assert!(count > 0);
        assert!(world.query::<&PointLight>().iter(world).count() >= 2);
        assert!(!old.is_empty());
        press(&mut app, KeyCode::KeyD);
        for _ in 0..120 {
            let before = sim(&app).actor(0).unwrap();
            frame(&mut app, 250);
            if app.world().resource::<Valley>().id.x == 1 {
                break;
            }
            if sim(&app).actor(0).unwrap().0[0] == before.0[0] {
                app.world_mut()
                    .resource_mut::<ButtonInput<KeyCode>>()
                    .release(KeyCode::KeyD);
                hold(&mut app, KeyCode::KeyW, 6);
                press(&mut app, KeyCode::KeyD);
            }
        }
        assert!(lines(&mut app).contains("REGION  1 , 0    SEED 8"));
        let world = app.world_mut();
        assert!(old.iter().all(|&e| world.get_entity(e).is_err()));
        assert_eq!(
            world
                .query::<&crate::atmosphere::Particle>()
                .iter(world)
                .count(),
            count
        );
        assert!(world.query::<&PointLight>().iter(world).count() >= 2);
        assert_eq!(
            world.query::<&bevy_grass::GrassField>().iter(world).count(),
            1
        );
        assert_eq!(world.query::<&DirectionalLight>().iter(world).count(), 1);
        let count = world.query::<&Resident>().iter(world).count();
        assert_eq!(
            count,
            world.resource::<RegionJournal>().sim().residents().len()
        );
        let player = world
            .query_filtered::<&Motion, With<Player>>()
            .single(world)
            .unwrap();
        assert!(player.current.x < 2. && player.previous.x < 2.);
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .release(KeyCode::KeyD);
        let stopped = app
            .world()
            .resource::<RegionJournal>()
            .atlas
            .region([0, 0])
            .unwrap()
            .tick();
        for _ in 0..8 {
            frame(&mut app, 250);
        }
        assert_eq!(
            app.world()
                .resource::<RegionJournal>()
                .atlas
                .region([0, 0])
                .unwrap()
                .tick(),
            stopped
        );
        hold(&mut app, KeyCode::KeyA, 2);
        assert!(lines(&mut app).contains("REGION  0 , 0    SEED 8"));
        assert_eq!(
            sim(&app).tick(),
            app.world().resource::<RegionJournal>().atlas.tick()
        );
        assert_replay(&app);
    }

    #[test]
    fn meadow_and_hdr_follow_the_playable_scene() {
        use bevy::{
            anti_alias::smaa::Smaa, camera::Hdr, core_pipeline::tonemapping::Tonemapping,
            post_process::bloom::Bloom, render::view::ColorGrading,
        };
        use bevy_grass::{GrassField, GrassInteractor};
        let mut app = client();
        let world = app.world_mut();
        let field = world.query::<&GrassField>().single(world).unwrap();
        assert!(field.density_map.is_some());
        assert_eq!(field.size, Vec2::splat(128.));
        let actor = world
            .query_filtered::<&GrassInteractor, With<Player>>()
            .single(world)
            .unwrap();
        assert!(actor.radius > 0. && actor.max_height.is_some());
        let (bloom, tone, grade, msaa) = world
            .query_filtered::<(&Bloom, &Tonemapping, &ColorGrading, &Msaa), (With<Hdr>, With<Chase>, With<Smaa>)>()
            .single(world)
            .unwrap();
        assert!(bloom.intensity > 0. && bloom.intensity < Bloom::NATURAL.intensity);
        assert_eq!(*tone, Tonemapping::AgX);
        assert_eq!(*msaa, Msaa::Off);
        // Neutral: no exposure, white balance or hue shift, and no tone curve
        // of its own. Contrast above 1 crushes dark colors in linear light.
        let global = &grade.global;
        assert_eq!(
            [global.exposure, global.temperature, global.tint, global.hue],
            [0.; 4]
        );
        assert!((1. ..=1.15).contains(&global.post_saturation));
        for s in grade.all_sections() {
            assert_eq!(
                [s.saturation, s.contrast, s.gamma, s.gain, s.lift],
                [1., 1., 1., 1., 0.]
            );
        }
    }

    #[test]
    fn smaa_follows_f9_detail_and_ignores_the_render_style() {
        use crate::{detail::Detail, silk::RenderStyleMode};
        use bevy::anti_alias::smaa::{Smaa, SmaaPreset};
        fn preset(app: &mut App) -> SmaaPreset {
            let world = app.world_mut();
            let mut cameras = world.query_filtered::<(&Smaa, &Msaa), With<Chase>>();
            let (smaa, msaa) = cameras.single(world).unwrap();
            assert_eq!(*msaa, Msaa::Off, "screen-space effects need one sample");
            smaa.preset
        }
        let mut app = client();
        assert_eq!(*app.world().resource::<Detail>(), Detail::Full);
        for (detail, expected) in [
            (Detail::Full, SmaaPreset::Ultra),
            (Detail::Low, SmaaPreset::High),
            (Detail::Full, SmaaPreset::Ultra),
        ] {
            if *app.world().resource::<Detail>() != detail {
                hold(&mut app, KeyCode::F9, 1);
            }
            assert_eq!(*app.world().resource::<Detail>(), detail);
            // Three presses of F8 visit every style and return to the first.
            let mut styles = Vec::new();
            for _ in 0..3 {
                assert!(preset(&mut app) == expected, "{detail:?} {styles:?}");
                styles.push(*app.world().resource::<RenderStyleMode>());
                hold(&mut app, KeyCode::F8, 1);
            }
            assert_eq!(styles[0], RenderStyleMode::Hybrid);
            assert!(styles[1] != styles[0] && styles[2] != styles[1] && styles[2] != styles[0]);
        }
        // `--detail low` is set before the camera exists.
        let mut app = unstarted(REGION.seed, "en-US");
        app.insert_resource(Detail::Low);
        frame(&mut app, 0);
        assert!(preset(&mut app) == SmaaPreset::High);
    }

    fn angle(app: &App, joint: Entity) -> f32 {
        app.world()
            .get::<Transform>(joint)
            .unwrap()
            .rotation
            .angle_between(Quat::IDENTITY)
    }

    #[test]
    fn hand_presets_restore_the_clip_and_leave_replay_unchanged() {
        use bevy_vrm1::prelude::*;
        let mut plain = client();
        let mut posed = client();
        crate::secondary::register(&mut posed);
        let world = posed.world_mut();
        let player = world
            .query_filtered::<Entity, With<Player>>()
            .single(world)
            .unwrap();
        // Exercise the production humanoid binding path with one fingerless
        // wrist and a partial finger chain. No importer or GPU is needed.
        let mut joint = |y| {
            let rest = Transform::from_xyz(0., y, 0.);
            world
                .spawn((rest, RestTransform(rest), RestGlobalTransform(rest.into())))
                .id()
        };
        let [hips, spine, head] = [joint(0.85), joint(1.), joint(1.4)];
        let legs = (
            LeftUpperLegBoneEntity(joint(0.83)),
            LeftLowerLegBoneEntity(joint(0.47)),
            LeftFootBoneEntity(joint(0.1)),
            RightUpperLegBoneEntity(joint(0.83)),
            RightLowerLegBoneEntity(joint(0.47)),
            RightFootBoneEntity(joint(0.1)),
        );
        let [left, right, index, middle, untouched] = [(); 5].map(|_| joint(1.26));
        let arms = (
            LeftUpperArmBoneEntity(joint(1.26)),
            LeftLowerArmBoneEntity(joint(1.26)),
            LeftHandBoneEntity(left),
            RightUpperArmBoneEntity(joint(1.26)),
            RightLowerArmBoneEntity(joint(1.26)),
            RightHandBoneEntity(right),
            RightIndexProximalBoneEntity(index),
            RightMiddleProximalBoneEntity(middle),
        );
        let clip = Quat::from_rotation_x(0.11);
        for wrist in [left, right] {
            world.get_mut::<Transform>(wrist).unwrap().rotation = clip;
        }
        world.spawn((
            ChildOf(player),
            Transform::default(),
            crate::secondary::Response::default(),
            Initialized,
            RestWorldTransform::default(),
            HipsBoneEntity(hips),
            SpineBoneEntity(spine),
            HeadBoneEntity(head),
            legs,
            arms,
        ));
        for app in [&mut plain, &mut posed] {
            press(app, KeyCode::KeyF);
            frame(app, 250);
            frame(app, 250);
        }
        // Gathering closes the reaching hand and leaves the other to the clip.
        let bone = |app: &App, id| app.world().get::<Transform>(id).unwrap().rotation;
        assert!(angle(&posed, index) > 0.8 && angle(&posed, middle) > 0.8);
        assert!(bone(&posed, right).z > 0.05);
        assert_eq!(bone(&posed, left), clip);
        assert_eq!(angle(&posed, untouched), 0.);
        for app in [&mut plain, &mut posed] {
            for _ in 0..2 {
                frame(app, 250);
            }
            // Cross tick 60 even when the fixed duration rounds up by a ns.
            frame(app, 17);
            app.world_mut()
                .resource_mut::<ButtonInput<KeyCode>>()
                .release(KeyCode::KeyF);
            for _ in 0..2 {
                frame(app, 250);
            }
        }
        assert_eq!(sim(&posed).inventory(0).unwrap().items().len(), 1);
        // The carry then takes both hands, with the wrists extended.
        assert!(angle(&posed, middle) > 0.8 && bone(&posed, left).z > 0.05);
        for app in [&mut plain, &mut posed] {
            for _ in 0..5 {
                frame(app, 250);
            }
        }
        // Idle returns both wrists exactly. Unkeyed fingers keep a soft curl.
        for wrist in [left, right] {
            assert_eq!(bone(&posed, wrist), clip);
        }
        let relaxed = angle(&posed, middle);
        assert!(relaxed > 0.2 && relaxed < 0.35);
        // A greeting eases only the right hand from the clip to an open palm.
        posed.world_mut().write_message(crate::expression::Reply {
            slot: 0,
            line: String::new(),
            happy: false,
        });
        for app in [&mut plain, &mut posed] {
            frame(app, 34);
        }
        let blended = bone(&posed, right);
        assert!(blended.x > 0. && blended.x < clip.x && blended.z < 0.);
        assert_eq!(bone(&posed, left), clip);
        for app in [&mut plain, &mut posed] {
            frame(app, 200);
        }
        assert!(angle(&posed, middle) < 0.15);
        // A dodge under way in the simulation closes the fist.
        for app in [&mut plain, &mut posed] {
            app.world_mut()
                .resource_mut::<RegionJournal>()
                .submit(RegionIntent::Dodge([1, 0]))
                .unwrap();
            frame(app, 200);
        }
        assert!(sim(&posed).dodge(0).is_some());
        assert!(angle(&posed, middle) > 1.3);
        assert_eq!(sim(&plain).digest().unwrap(), sim(&posed).digest().unwrap());
        assert_replay(&posed);
    }

    #[test]
    fn gestures_follow_the_game_and_leave_replay_unchanged() {
        let mut plain = client();
        let mut posed = client();
        crate::secondary::register(&mut posed);
        let world = posed.world_mut();
        let player = world
            .query_filtered::<Entity, With<Player>>()
            .single(world)
            .unwrap();
        let [rig, ..] = crate::locomotion::test_rig(world, player);
        let shown = |app: &App| {
            let response = app.world().get::<crate::secondary::Response>(rig);
            response.unwrap().gait.gesture_weight()
        };
        let mut both = |ms: u64, act: &dyn Fn(&mut App)| {
            for app in [&mut plain, &mut posed] {
                act(app);
                for _ in 0..ms.div_ceil(50) {
                    frame(app, 50);
                }
            }
            assert_eq!(sim(&plain).digest().unwrap(), sim(&posed).digest().unwrap());
            shown(&posed)
        };
        let release = |app: &mut App| {
            app.world_mut()
                .resource_mut::<ButtonInput<KeyCode>>()
                .reset_all();
        };
        assert_eq!(both(100, &|_| {}), 0.);
        assert!(both(600, &|app| press(app, KeyCode::KeyF)) > 0.5, "gather");
        assert!(both(1500, &release) < 0.01, "work ends");
        for happy in [false, true] {
            let reply = |app: &mut App| {
                app.world_mut().write_message(crate::expression::Reply {
                    slot: 0,
                    line: String::new(),
                    happy,
                });
            };
            assert!(both(700, &reply) > 0.9, "reply, happy {happy}");
            let walk = |app: &mut App| press(app, KeyCode::KeyW);
            assert!(both(500, &walk) < 0.01, "a walk cancels it");
            // Feet that are busy never start one.
            assert_eq!(both(300, &reply), 0.);
            both(1000, &release);
        }
        assert_replay(&posed);
    }

    #[test]
    fn locomotion_and_secondary_motion_leave_jump_and_walk_digest_unchanged() {
        use crate::secondary::{self, Response};
        let mut plain = client();
        let mut dressed = client();
        secondary::register(&mut dressed);
        let world = dressed.world_mut();
        let player = world
            .query_filtered::<Entity, With<Player>>()
            .single(world)
            .unwrap();
        let [rig, _, arm, knee] = crate::locomotion::test_rig(world, player);
        for app in [&mut plain, &mut dressed] {
            press(app, KeyCode::Space);
            frame(app, 17);
            press(app, KeyCode::KeyW);
            // Long enough to land and recover.
            for tick in 0..120 {
                frame(app, 17);
                if tick == 15 && app.world().get::<Response>(rig).is_some() {
                    assert!(angle(app, knee) > 1.);
                    assert!(angle(app, arm) > 0.6);
                }
            }
        }
        assert!(
            dressed
                .world()
                .get::<Response>(rig)
                .unwrap()
                .wind()
                .length()
                > 0.1
        );
        assert_eq!(
            sim(&plain).digest().unwrap(),
            sim(&dressed).digest().unwrap()
        );
        assert_replay(&dressed);
    }

    #[test]
    fn a_coordinated_run_leaves_the_digest_unchanged() {
        use crate::secondary;
        let mut plain = client();
        let mut dressed = client();
        secondary::register(&mut dressed);
        let world = dressed.world_mut();
        let player = world
            .query_filtered::<Entity, With<Player>>()
            .single(world)
            .unwrap();
        let [_, head, arm, knee] = crate::locomotion::test_rig(world, player);
        let mut widest = [0_f32; 3];
        // Runs, turns, dodges out of the turn, stops and starts again.
        for keys in [
            &[KeyCode::KeyW][..],
            &[KeyCode::KeyW, KeyCode::KeyD],
            &[KeyCode::KeyD, KeyCode::ShiftLeft],
            &[],
            &[KeyCode::KeyA],
        ] {
            for app in [&mut plain, &mut dressed] {
                release_all(app);
                keys.iter().for_each(|&key| press(app, key));
            }
            for _ in 0..45 {
                frame(&mut plain, 17);
                frame(&mut dressed, 17);
                for (joint, widest) in [head, arm, knee].into_iter().zip(&mut widest) {
                    let pose = dressed.world().get::<Transform>(joint).unwrap();
                    assert!(pose.is_finite(), "{pose:?}");
                    *widest = widest.max(angle(&dressed, joint));
                }
            }
            assert_eq!(
                sim(&plain).digest().unwrap(),
                sim(&dressed).digest().unwrap(),
                "{keys:?}"
            );
        }
        // The body did move, so equal digests mean something.
        assert!(widest[1] > 0.4 && widest[2] > 1., "{widest:?}");
        assert_replay(&dressed);
    }

    #[test]
    fn climbs_reversals_jumps_and_landings_leave_digest_and_saves_unchanged() {
        use crate::secondary::{self, Response};
        let mut plain = client();
        let mut dressed = client();
        secondary::register(&mut dressed);
        let world = dressed.world_mut();
        let player = world
            .query_filtered::<Entity, With<Player>>()
            .single(world)
            .unwrap();
        let [rig, ..] = crate::locomotion::test_rig(world, player);
        let mut most = [0_f32; 4];
        // The first leg is long enough to reach a slope.
        for (keys, ticks) in [
            (&[KeyCode::KeyW][..], 225),
            (&[KeyCode::KeyS], 75),
            (&[KeyCode::KeyS, KeyCode::Space], 75),
            (&[KeyCode::KeyW], 75),
            (&[KeyCode::KeyA], 75),
            (&[KeyCode::KeyD], 75),
            (&[], 75),
        ] {
            for app in [&mut plain, &mut dressed] {
                release_all(app);
                keys.iter().for_each(|&key| press(app, key));
            }
            for _ in 0..ticks {
                frame(&mut plain, 17);
                frame(&mut dressed, 17);
                let uses = dressed
                    .world()
                    .get::<Response>(rig)
                    .unwrap()
                    .gait
                    .skill_use();
                for (most, now) in most.iter_mut().zip(uses) {
                    *most = most.max(now.abs());
                }
            }
            let state = |app: &App| {
                let journal = app.world().resource::<crate::RegionJournal>();
                (
                    journal.sim().digest().unwrap(),
                    journal.sim().save().unwrap(),
                    journal.as_ref().save().unwrap(),
                )
            };
            assert!(state(&plain) == state(&dressed), "{keys:?}");
        }
        // The skills did run, so equal bytes mean something.
        println!("grade, reversal pitch, landing, jump arms: {most:?}");
        assert!(most[0] > 0.2 && most[1] > 0.05, "{most:?}");
        assert!(most[2] > 0.1 && most[3] > 0.3, "{most:?}");
        assert_replay(&dressed);
    }

    #[test]
    fn hem_contact_leaves_jump_and_walk_digest_unchanged() {
        use crate::secondary::{Mode, spring};
        let mut plain = client();
        let mut dressed = client();
        dressed.insert_resource(Mode::Xpbd);
        spring::register(&mut dressed);
        let world = dressed.world_mut();
        let player = world
            .query_filtered::<Entity, With<Player>>()
            .single(world)
            .unwrap();
        let rig = world
            .spawn((
                ChildOf(player),
                crate::avatar::PlayerRig,
                bevy_vrm1::prelude::Initialized,
                Transform::default(),
            ))
            .id();
        let hem = spring::test_hem(world, rig);
        for app in [&mut plain, &mut dressed] {
            press(app, KeyCode::Space);
            frame(app, 17);
            press(app, KeyCode::KeyW);
        }
        let mut pushes = 0;
        for tick in 0..90 {
            let lift = 84_f32.to_radians() * (tick as f32 * 0.1).sin().max(0.);
            dressed
                .world_mut()
                .get_mut::<Transform>(hem.thighs[0])
                .unwrap()
                .rotation = Quat::from_rotation_x(-lift);
            frame(&mut plain, 17);
            frame(&mut dressed, 17);
            let stats = &dressed.world().get::<spring::Owned>(rig).unwrap().stats;
            assert!(!stats.invalid);
            pushes += stats.hem_pushes;
        }
        assert!(pushes > 0, "the contact pass never ran");
        assert_eq!(
            sim(&plain).digest().unwrap(),
            sim(&dressed).digest().unwrap()
        );
        assert_replay(&dressed);
    }

    #[test]
    fn mute_and_stride_cues_leave_replay_unchanged() {
        use crate::sound::{Cue, Mix};
        let mut app = client();
        let mut plain = client();
        crate::secondary::register(&mut app);
        let world = app.world_mut();
        let player = world
            .query_filtered::<Entity, With<Player>>()
            .single(world)
            .unwrap();
        crate::locomotion::test_rig(world, player);
        frame(&mut app, 0);
        assert!(lines(&mut app).contains("M Sound on"));
        press(&mut app, KeyCode::KeyM);
        for session in [&mut app, &mut plain] {
            press(session, KeyCode::Space);
            press(session, KeyCode::KeyW);
        }
        let mut sounds = Vec::new();
        for _ in 0..100 {
            frame(&mut plain, 17);
            frame(&mut app, 17);
            sounds.extend(app.world_mut().resource_mut::<Messages<Cue>>().drain());
        }
        assert!(app.world().resource::<Mix>().muted);
        assert!(lines(&mut app).contains("M Muted"));
        assert_eq!(sounds[0..2], [Cue::Jump, Cue::Land]);
        assert!(sounds[2..].contains(&Cue::Step));
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .release(KeyCode::KeyM);
        press(&mut app, KeyCode::KeyM);
        frame(&mut app, 0);
        assert!(!app.world().resource::<Mix>().muted);
        assert_eq!(sim(&plain).digest().unwrap(), sim(&app).digest().unwrap());
        assert_replay(&app);
    }

    // The headless scene has no audio sink, so the game clock stands in for
    // its position. The track, face and session are the ones players use.
    #[test]
    fn authored_mouth_cues_leave_replay_unchanged() {
        use crate::viseme::{CueTrack, VoiceFrame};
        let track = CueTrack::read(
            r#"{"metadata":{"duration":1.7},"mouthCues":[
                {"start":0,"end":0.4,"value":"D"},{"start":0.4,"end":0.8,"value":"F"},
                {"start":0.8,"end":1.2,"value":"A"},{"start":1.2,"end":1.7,"value":"E"}]}"#
                .as_bytes(),
        )
        .unwrap();
        let mut app = client();
        let mut plain = client();
        let face = observe_face(&mut app, 0);
        let mut heard = [0_f32; 5];
        for session in [&mut app, &mut plain] {
            press(session, KeyCode::KeyW);
        }
        for step in 0..100 {
            if step == 50 {
                for session in [&mut app, &mut plain] {
                    session
                        .world_mut()
                        .resource_mut::<ButtonInput<KeyCode>>()
                        .release(KeyCode::KeyW);
                }
            }
            frame(&mut plain, 17);
            frame(&mut app, 17);
            let pose = VoiceFrame::Cued(track.at(f64::from(step) * 0.017));
            let mut actor = app.world_mut().entity_mut(face);
            let mut weights = actor
                .take::<bevy_vrm1::prelude::ExpressionOverrides>()
                .unwrap();
            actor
                .get_mut::<crate::expression::Performance>()
                .unwrap()
                .advance(0.017, Some(pose), &mut weights, None, false);
            for (peak, name) in heard.iter_mut().zip(crate::viseme::NAMES) {
                *peak = peak.max(weights.0[name]);
            }
            actor.insert(weights);
        }
        assert_eq!(heard, [1., 0., 0.95, 0., 0.9]);
        let [a, b] = [&app, &plain].map(|app| app.world().resource::<RegionJournal>());
        assert!(a.changes.len() > 1);
        assert_eq!(a.changes, b.changes);
        assert_eq!(sim(&app).digest().unwrap(), sim(&plain).digest().unwrap());
        assert_replay(&app);
    }

    #[test]
    fn dressed_aster_keeps_the_same_journal_across_presentation_clocks() {
        use bevy_vrm1::prelude::{ChestBoneEntity, RestGlobalTransform, RestTransform};

        let walk = |hz: u32| {
            let mut app = scene();
            // Startup runs setup -> DressingRoom::dress on the solo player.
            // Only the imported chest binding is supplied by the fixture.
            avatar::register_test_aster(&mut app);
            crate::secondary::register_breathing(&mut app);
            let mut app = start_client(app, REGION.seed, "en-US");
            let world = app.world_mut();
            let rig = world
                .query_filtered::<Entity, (With<avatar::PlayerRig>, With<crate::silk::Aster>)>()
                .single(world)
                .unwrap();
            assert!(world.get::<avatar::Timing>(rig).unwrap().phase_rad() > 0.);
            let chest = world
                .spawn((
                    RestTransform(Transform::IDENTITY),
                    RestGlobalTransform::default(),
                    Transform::IDENTITY,
                ))
                .id();
            world.entity_mut(rig).insert(ChestBoneEntity(chest));

            let second = world.resource::<Time<Fixed>>().timestep() * TICKS_PER_SECOND;
            let at = |i: u32| second * i / hz;
            press(&mut app, KeyCode::KeyW);
            let mut blinked = false;
            let mut breathed = false;
            for i in 1..=4 * hz {
                if i == hz + 1 {
                    app.world_mut()
                        .resource_mut::<ButtonInput<KeyCode>>()
                        .release(KeyCode::KeyW);
                }
                app.insert_resource(TimeUpdateStrategy::ManualDuration(at(i) - at(i - 1)));
                app.update();
                blinked |= weights(&app, rig).0.get("blink").is_some_and(|w| *w > 0.9);
                let chest = app.world().get::<Transform>(chest).unwrap();
                assert_eq!(chest.scale, Vec3::ONE);
                breathed |= chest.rotation != Quat::IDENTITY;
            }
            assert!(
                blinked && breathed,
                "{hz} Hz: blink={blinked}, breath={breathed}"
            );
            assert_eq!(sim(&app).tick(), 240);
            assert_replay(&app);
            let journal = app.world().resource::<RegionJournal>();
            assert!(journal.changes.len() > 1);
            (
                journal.changes.clone(),
                journal.atlas.digest().unwrap(),
                sim(&app).digest().unwrap(),
            )
        };
        let baseline = walk(60);
        assert_eq!(walk(30), baseline);
        assert_eq!(walk(120), baseline);
    }

    #[test]
    fn wind_and_expression_previews_leave_replay_unchanged() {
        use crate::atmosphere::{EnvironmentWind, WindPreset};
        let mut app = client();
        let mut plain = client();
        let world = app.world_mut();
        let player = world
            .query_filtered::<Entity, With<Player>>()
            .single(world)
            .unwrap();
        let rig = world
            .spawn((ChildOf(player), crate::avatar::PlayerRig))
            .id();
        world.entity_mut(rig).insert((
            crate::expression::Performance::seeded(0),
            bevy_vrm1::prelude::ExpressionOverrides::default(),
        ));
        let resident = observe_face(&mut app, 0);
        for session in [&mut app, &mut plain] {
            press(session, KeyCode::KeyW);
        }
        let mut speeds = vec![];
        for round in 0..3 {
            for key in [KeyCode::F6, KeyCode::F7] {
                press(&mut app, key);
            }
            for _ in 0..90 {
                frame(&mut app, 17);
                frame(&mut plain, 17);
                // Edges only: the client harness doesn't clear them itself.
                let mut keys = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
                for key in [KeyCode::F6, KeyCode::F7] {
                    keys.release(key);
                    keys.clear_just_pressed(key);
                }
            }
            let name = ["happy", "relaxed", "surprised"][round];
            assert!(
                weights(&app, rig).0[name] > 0.99,
                "{name}: {:?}",
                weights(&app, rig).0
            );
            for name in ["surprised", "angry", "sad"] {
                assert!(!weights(&app, resident).0.contains_key(name));
            }
            let wind = *app.world().resource::<EnvironmentWind>();
            assert!(wind.velocity.is_finite());
            speeds.push(wind.velocity.length());
        }
        assert_eq!(*app.world().resource::<WindPreset>(), WindPreset::Gale);
        assert!(speeds[0] < speeds[1] && speeds[1] < speeds[2], "{speeds:?}");
        assert_eq!(sim(&plain).digest().unwrap(), sim(&app).digest().unwrap());
        assert_replay(&app);
    }

    fn traveler(app: &mut App) -> Entity {
        let world = app.world_mut();
        world
            .query_filtered::<Entity, With<Player>>()
            .single(world)
            .unwrap()
    }

    /// The bundled traveler's arms on a rig bound the way an import is.
    /// Returns the rig, then both upper arms, elbows, wrists and a finger.
    fn tea_rig(app: &mut App) -> (Entity, [Entity; 7]) {
        use bevy_vrm1::prelude::*;
        crate::secondary::register(app);
        let player = traveler(app);
        let world = app.world_mut();
        let mut joint = |x, y| {
            let rest = Transform::from_xyz(x, y, 0.);
            world
                .spawn((rest, RestTransform(rest), RestGlobalTransform(rest.into())))
                .id()
        };
        let [hips, spine, head] = [0.85, 1., 1.41].map(|y| joint(0., y));
        let legs = (
            LeftUpperLegBoneEntity(joint(0.08, 0.83)),
            LeftLowerLegBoneEntity(joint(0.08, 0.47)),
            LeftFootBoneEntity(joint(0.08, 0.1)),
            RightUpperLegBoneEntity(joint(-0.08, 0.83)),
            RightLowerLegBoneEntity(joint(-0.08, 0.47)),
            RightFootBoneEntity(joint(-0.08, 0.1)),
        );
        let arms = [0.165, -0.165, 0.426, -0.426, 0.658, -0.658, -0.712].map(|x| joint(x, 1.26));
        // A clip pose that is not the bind pose, so a lossy restore shows.
        for bone in arms {
            world.get_mut::<Transform>(bone).unwrap().rotation = Quat::from_rotation_x(0.11);
        }
        let rig = world
            .spawn((
                ChildOf(player),
                Transform::default(),
                crate::avatar::PlayerRig,
                crate::secondary::Response::default(),
                Initialized,
                RestWorldTransform::default(),
                HipsBoneEntity(hips),
                SpineBoneEntity(spine),
                HeadBoneEntity(head),
                legs,
                (
                    LeftUpperArmBoneEntity(arms[0]),
                    RightUpperArmBoneEntity(arms[1]),
                    LeftLowerArmBoneEntity(arms[2]),
                    RightLowerArmBoneEntity(arms[3]),
                    LeftHandBoneEntity(arms[4]),
                    RightHandBoneEntity(arms[5]),
                    RightMiddleProximalBoneEntity(arms[6]),
                ),
            ))
            .id();
        world.entity_mut(rig).insert((
            crate::expression::Performance::seeded(0),
            ExpressionOverrides::default(),
        ));
        (rig, arms)
    }

    fn sips(app: &mut App) -> usize {
        app.world_mut()
            .resource_mut::<Messages<crate::sound::Cue>>()
            .drain()
            .filter(|cue| *cue == crate::sound::Cue::TeaSip)
            .count()
    }

    fn release_all(app: &mut App) {
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .reset_all();
    }

    fn sipping(app: &App) -> bool {
        app.world().resource::<crate::tea::TeaBreak>().weight() > 0.
    }

    fn arm_pose(app: &App, arms: [Entity; 7]) -> [Quat; 7] {
        arms.map(|bone| app.world().get::<Transform>(bone).unwrap().rotation)
    }

    #[test]
    fn tea_break_poses_clinks_and_leaves_replay_unchanged() {
        use KeyCode::*;
        let mut plain = client();
        let mut app = client();
        let (rig, arms) = tea_rig(&mut app);
        for app in [&mut app, &mut plain] {
            for _ in 0..4 {
                frame(app, 250);
            }
        }
        let clip = arm_pose(&app, arms);
        sips(&mut app);
        press(&mut app, KeyT);
        let mut heard = 0;
        let mut furthest = 0_f32;
        // Three sips of 5.6 s. Zero and stalled frames are mixed in.
        for i in 0..340 {
            let ms = [50, 50, 0, 50, 50, 100][i % 6];
            for app in [&mut app, &mut plain] {
                frame(app, ms);
            }
            heard += sips(&mut app);
            for (now, clip) in arm_pose(&app, arms).into_iter().zip(clip) {
                assert!(now.is_finite() && now.is_normalized());
                furthest = furthest.max(now.angle_between(clip));
            }
        }
        assert_eq!(heard, 3);
        assert!(furthest > 1.);
        assert!((0.55..=0.6).contains(&weights(&app, rig).0["relaxed"]));
        // The next walk ends it, and both sessions then act alike.
        for app in [&mut app, &mut plain] {
            press(app, KeyW);
            frame(app, 250);
            release_all(app);
            hold(app, KeyF, 5);
        }
        assert!(!sipping(&app) && sips(&mut app) == 0);
        assert_eq!(sim(&plain).inventory(0), sim(&app).inventory(0));
        assert_eq!(sim(&plain).digest().unwrap(), sim(&app).digest().unwrap());
        let saves = [&plain, &app].map(|app| {
            let journal = app.world().resource::<RegionJournal>();
            (journal.changes.clone(), journal.atlas.save().unwrap())
        });
        assert_eq!(saves[0], saves[1]);
        assert_replay(&app);
    }

    #[test]
    fn every_action_ends_the_tea_break_on_its_own_frame() {
        use KeyCode::*;
        for key in [
            KeyW, KeyA, KeyS, KeyD, Space, ShiftLeft, ShiftRight, KeyE, KeyF, KeyC, KeyG, KeyU,
            KeyJ, KeyN, KeyH, KeyK, KeyT,
        ] {
            let mut app = client();
            let (rig, arms) = tea_rig(&mut app);
            for _ in 0..8 {
                frame(&mut app, 250);
            }
            let clip = arm_pose(&app, arms);
            press(&mut app, KeyT);
            for _ in 0..8 {
                frame(&mut app, 250);
            }
            assert!(sipping(&app));
            assert!(arm_pose(&app, arms)[1].angle_between(clip[1]) > 1.);
            release_all(&mut app);
            sips(&mut app);
            // No fixed tick runs in this frame, so only the cancel moves a bone.
            press(&mut app, key);
            frame(&mut app, 0);
            assert!(!sipping(&app), "{key:?}");
            assert_eq!(arm_pose(&app, arms), clip, "{key:?}");
            assert!(
                !weights(&app, rig).0.contains_key("relaxed")
                    || weights(&app, rig).0["relaxed"] == 0.
            );
            let world = app.world_mut();
            assert!(
                world
                    .query::<(&Visibility, &Mesh3d)>()
                    .iter(world)
                    .filter(|(shown, _)| **shown == Visibility::Hidden)
                    .count()
                    >= 7
            );
            // The same press still reaches the simulation on the next tick.
            let before = sim(&app).actor(0).unwrap();
            frame(&mut app, 34);
            let after = sim(&app).actor(0).unwrap();
            match key {
                Space => assert!(after.0[1] > before.0[1]),
                ShiftLeft | ShiftRight => {
                    assert!(sim(&app).dodge(0).is_some(), "{key:?}");
                    assert_ne!(after, before, "{key:?}");
                }
                KeyW | KeyA | KeyS | KeyD => assert_ne!(after, before, "{key:?}"),
                KeyJ | KeyN => {
                    let bout = app.world().resource::<crate::practice::Bout>();
                    assert!(bout.blow().weight > 0., "{key:?}");
                }
                _ => {}
            }
            // A held action blocks a new break. T works once it is released.
            if ![KeyK, KeyT].contains(&key) {
                press(&mut app, KeyT);
                frame(&mut app, 17);
                assert!(!sipping(&app), "{key:?}");
                release_all(&mut app);
                press(&mut app, KeyT);
                for _ in 0..2 {
                    frame(&mut app, 17);
                }
                assert!(sipping(&app), "{key:?}");
            }
            assert_eq!(sips(&mut app), 0);
            assert_replay(&app);
        }
    }

    #[test]
    fn the_open_customizer_blocks_the_tea_break() {
        use KeyCode::*;
        let mut app = client();
        // K and T together, then T alone, both with the editor opening or open.
        press(&mut app, KeyK);
        press(&mut app, KeyT);
        frame(&mut app, 50);
        for _ in 0..3 {
            release_all(&mut app);
            press(&mut app, KeyT);
            frame(&mut app, 50);
            frame(&mut app, 50);
            assert!(app.world().resource::<crate::customizer::Studio>().open);
            assert!(!sipping(&app));
        }
        release_all(&mut app);
        press(&mut app, KeyK);
        frame(&mut app, 50);
        release_all(&mut app);
        press(&mut app, KeyT);
        frame(&mut app, 50);
        frame(&mut app, 50);
        assert!(!app.world().resource::<crate::customizer::Studio>().open);
        assert!(sipping(&app));
    }

    fn tables(app: &mut App) -> Vec<Vec3> {
        let world = app.world_mut();
        world
            .query::<(&Name, &Transform)>()
            .iter(world)
            .filter(|(name, _)| name.as_str() == "tea table")
            .map(|(_, at)| at.translation)
            .collect()
    }

    #[test]
    fn the_tea_table_stands_behind_the_opening_camera() {
        let mut app = client();
        let parts = tables(&mut app);
        assert_eq!(parts.len(), 2);
        let player = traveler(&mut app);
        let feet = app.world().get::<Transform>(player).unwrap().translation;
        let world = app.world_mut();
        let camera = *world
            .query_filtered::<&Transform, With<Chase>>()
            .single(world)
            .unwrap();
        // The hidden smoke run frames a custom avatar and the portrait by hand.
        let custom = feet + Vec3::new(0., 0.86, 2.7);
        let turn = Quat::from_rotation_y(0.34);
        let views = [
            camera,
            Transform::from_translation(custom + turn * Vec3::new(0., 0.12, 2.34))
                .looking_at(custom, Vec3::Y),
            Transform::from_translation(feet + turn * Vec3::new(0.1, 1.4, 0.54))
                .looking_at(feet + Vec3::Y * 1.4, Vec3::Y),
        ];
        for view in views {
            for corner in 0..8 {
                let half = |bit: i32| if corner & bit == 0 { -0.38 } else { 0.38 };
                let at = parts[0] + Vec3::new(half(1), 0.45 + half(2) * 1.2, half(4));
                assert!(
                    (at - view.translation).dot(*view.forward()) < 0.,
                    "{view:?}"
                );
            }
        }
    }

    #[test]
    fn the_tea_table_and_the_practice_dummy_stand_two_metres_apart() {
        let mut app = client();
        let table = tables(&mut app)[0].xz();
        let bout = app.world().resource::<crate::practice::Bout>();
        let gap = Vec3::from_array(bout.centre.metres()).xz().distance(table);
        assert!((2.2..2.3).contains(&gap), "{gap}");
    }

    #[test]
    fn connected_and_scripted_sessions_have_no_tea() {
        let absent = |app: &mut App| {
            press(app, KeyCode::KeyT);
            frame(app, 250);
            assert!(!app.world().contains_resource::<crate::tea::TeaBreak>());
            assert!(tables(app).is_empty());
            assert_eq!(sips(app), 0);
        };
        let atlas = || Atlas::new(REGION.seed, 1, elnath_worldgen::generate).unwrap();
        absent(&mut connect(atlas(), "en-US").0);
        // Both `--qa-suite` and `--qa-holdout` insert the suite.
        let mut suite = scene();
        suite
            .insert_resource(RegionJournal::new(atlas()))
            .insert_resource(crate::qa::Suite::new("unused.vrm".into()));
        crate::tea::register(&mut suite);
        absent_registration(&suite);
        let dir = std::env::temp_dir().join(format!("elnath-tea-{}", std::process::id()));
        let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
        let run = crate::motion_qa::Run::new(&manifest, &dir, None, default());
        std::fs::remove_dir_all(&dir).unwrap();
        let mut motion = scene();
        motion
            .insert_resource(RegionJournal::new(atlas()))
            .insert_resource(run.unwrap());
        crate::tea::register(&mut motion);
        absent_registration(&motion);
    }

    fn absent_registration(app: &App) {
        assert!(!app.world().contains_resource::<crate::tea::TeaBreak>());
    }

    #[test]
    fn foliage_and_lanterns_follow_f7_without_touching_replay() {
        use crate::{
            atmosphere::{Lantern, WindPreset},
            sway::{Hold, Sway},
        };
        const HOLDS: [Hold; 4] = [Hold::Crown, Hold::Tuft, Hold::Lantern, Hold::Banner];
        // Mean turn from rest in radians, by hold.
        let turns = |app: &mut App| {
            let world = app.world_mut();
            let mut sums = [(0., 0); 4];
            for (sway, pose) in world.query::<(&Sway, &Transform)>().iter(world) {
                let turn = pose.rotation * sway.rest.rotation.inverse();
                let turn = 2. * turn.xyz().length().atan2(turn.w.abs());
                assert!(turn <= sway.hold.limit_rad() + 1e-4, "{:?}", sway.hold);
                let sum = &mut sums[HOLDS.iter().position(|&hold| hold == sway.hold).unwrap()];
                *sum = (sum.0 + turn, sum.1 + 1);
            }
            sums.map(|(sum, count)| {
                assert!(count > 0);
                (sum / count as f32, count)
            })
        };
        let mut app = client();
        let mut plain = client();
        for session in [&mut app, &mut plain] {
            press(session, KeyCode::KeyW);
        }
        let mut levels = vec![];
        for preset in [
            WindPreset::Calm,
            WindPreset::Breeze,
            WindPreset::Gale,
            WindPreset::Weather,
            WindPreset::Calm,
        ] {
            press(&mut app, KeyCode::F7);
            let mut mean = [0.; 4];
            // Ease in, then measure for one second. Air takes longer to go
            // fully still than to change strength.
            let ease = if preset == WindPreset::Calm { 600 } else { 120 };
            for i in 0..ease + 60 {
                frame(&mut app, 17);
                frame(&mut plain, 17);
                app.world_mut()
                    .resource_mut::<ButtonInput<KeyCode>>()
                    .release(KeyCode::F7);
                if i >= ease {
                    let now = turns(&mut app).map(|(turn, _)| turn / 60.);
                    mean = std::array::from_fn(|k| mean[k] + now[k]);
                }
            }
            assert_eq!(*app.world().resource::<WindPreset>(), preset);
            levels.push(mean);
        }
        println!(
            "swaying: {:?}",
            std::array::from_fn::<_, 4, _>(|k| (HOLDS[k], turns(&mut app)[k].1))
        );
        for (k, hold) in HOLDS.into_iter().enumerate() {
            let [calm, breeze, gale, _, settled] = [0, 1, 2, 3, 4].map(|i| levels[i][k]);
            println!("{hold:?}: breeze {breeze:.4}, gale {gale:.4} rad");
            assert_eq!([calm, settled], [0.; 2], "{hold:?}");
            assert!(breeze > 0.002 && gale > breeze * 1.4, "{hold:?}");
        }
        // Calm puts every piece back on its exact rest pose.
        let world = app.world_mut();
        for (sway, pose) in world.query::<(&Sway, &Transform)>().iter(world) {
            assert_eq!(*pose, sway.rest);
        }
        // Each light hangs with its lantern.
        let mut lights = world.query_filtered::<Option<&Sway>, With<Lantern>>();
        let hung = lights.iter(world).flatten().count();
        let lanterns = turns(&mut app)[2].1;
        assert!(hung > 0);
        assert_eq!(lanterns, hung * 5);
        assert_eq!(sim(&plain).digest().unwrap(), sim(&app).digest().unwrap());
        assert_replay(&app);
    }

    #[test]
    fn each_dodge_is_heard_once_and_leaves_replay_unchanged() {
        use crate::sound::Cue;
        use elnath_sim::{DODGE_RECOVERY_TICKS, DODGE_TICKS};
        let mut app = client();
        // Observe one idle tick, or the first dodge looks like a resumed one.
        frame(&mut app, 17);
        let mut dodges = 0;
        for expected in 1..=2 {
            press(&mut app, KeyCode::ShiftLeft);
            for _ in 0..=DODGE_TICKS + DODGE_RECOVERY_TICKS {
                frame(&mut app, 17);
                dodges += app
                    .world_mut()
                    .resource_mut::<Messages<Cue>>()
                    .drain()
                    .filter(|cue| *cue == Cue::Dodge)
                    .count();
            }
            // Holding the key is still one dodge.
            assert!(sim(&app).dodge(0).is_none());
            assert_eq!(dodges, expected);
            app.world_mut()
                .resource_mut::<ButtonInput<KeyCode>>()
                .release(KeyCode::ShiftLeft);
        }
        // The same intents without the client or its sound reach the same digest.
        assert_replay(&app);

        // A world resumed during a dodge does not repeat its cue.
        let mut atlas = Atlas::new(REGION.seed, 1, elnath_worldgen::generate).unwrap();
        atlas.step(&[RegionIntent::Dodge([1000, 0])]).unwrap();
        let mut resumed = scene();
        resumed
            .insert_resource(RegionJournal::new(atlas))
            .add_plugins(RegionPlugin);
        for _ in 0..5 {
            frame(&mut resumed, 17);
            let mut cues = resumed.world_mut().resource_mut::<Messages<Cue>>();
            assert!(cues.drain().all(|cue| cue != Cue::Dodge));
        }
        assert!(sim(&resumed).dodge(0).is_some());
    }

    #[test]
    fn arbitrated_faces_and_bounded_gaze_leave_replay_unchanged() {
        use bevy_vrm1::prelude::{LookAtProperties, RangeMap};
        let mut app = client();
        let mut plain = client();
        let world = app.world_mut();
        let player = world
            .query_filtered::<Entity, With<Player>>()
            .single(world)
            .unwrap();
        let rig = world
            .spawn((ChildOf(player), crate::avatar::PlayerRig))
            .id();
        let wide = RangeMap {
            input_max_value: 0.,
            output_scale: 80.,
        };
        world.entity_mut(rig).insert((
            crate::expression::Performance::seeded(0),
            bevy_vrm1::prelude::ExpressionOverrides::default(),
            LookAtProperties {
                range_map_vertical_up: wide,
                ..default()
            },
        ));
        for session in [&mut app, &mut plain] {
            press(session, KeyCode::KeyW);
        }
        let mut contested = [false; 3];
        for _ in 0..5 {
            press(&mut app, KeyCode::F6);
            // A smiling line runs into every preview.
            app.world_mut()
                .get_mut::<crate::expression::Performance>(rig)
                .unwrap()
                .say("Aaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", true);
            for _ in 0..240 {
                frame(&mut app, 17);
                frame(&mut plain, 17);
                let mut keys = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
                keys.release(KeyCode::F6);
                keys.clear_just_pressed(KeyCode::F6);
                let face = &weights(&app, rig).0;
                assert!(face.values().all(|w| (0. ..=1.).contains(w)), "{face:?}");
                let of = |name: &str| face.get(name).copied().unwrap_or_default();
                let moods = ["happy", "relaxed", "surprised", "angry", "sad"].map(of);
                assert!(moods.iter().sum::<f32>() <= 1.00001, "{face:?}");
                assert!(of("blink") + of("surprised") <= 1.00001, "{face:?}");
                contested[0] |= of("blink") > 0.5 && face.contains_key("surprised");
                contested[1] |= of("happy") > 0.01 && of("angry") > 0.5;
                contested[2] |= of("happy") > 0.9 && of("aa") > 0.3;
            }
        }
        assert_eq!(contested, [true; 3]);
        let gaze = app.world().get::<LookAtProperties>(rig).unwrap();
        assert_eq!(gaze.range_map_vertical_up, RangeMap::default());
        assert_eq!(sim(&plain).digest().unwrap(), sim(&app).digest().unwrap());
        assert_replay(&app);
    }

    #[test]
    fn fixed_ticks_buffer_jump_interpolate_every_root_and_replay() {
        let mut app = client();
        let start = sim(&app).actor(0).unwrap();
        assert!(
            app.world()
                .resource::<Valley>()
                .clear(Vec3::from_array(start.metres()).xz())
        );
        assert!(lines(&mut app).contains("00:00  Dawn"));
        press(&mut app, KeyCode::Space);
        frame(&mut app, 7);
        assert_eq!(sim(&app).tick(), 0);
        frame(&mut app, 18);
        assert_eq!(sim(&app).tick(), 1);
        let jump = sim(&app).actor(0).unwrap();
        assert!(jump.0[1] > start.0[1]);
        let world = app.world_mut();
        let journal = world.resource::<RegionJournal>();
        let positions: Vec<_> = journal
            .sim()
            .residents()
            .iter()
            .map(|r| r.position())
            .collect();
        let mut count = 0;
        let mut moved = false;
        for (resident, motion, transform) in world
            .query::<(Option<&Resident>, &Motion, &Transform)>()
            .iter(world)
        {
            let expected = if let Some(r) = resident {
                count += 1;
                moved |= motion.previous != motion.current;
                positions[r.slot]
            } else {
                assert_eq!(motion.previous, Motion::new(start).current);
                jump
            };
            assert_eq!(motion.current, Motion::new(expected).current);
            assert!(
                transform
                    .translation
                    .abs_diff_eq(motion.previous.lerp(motion.current, 0.5), 1e-5)
            );
        }
        assert_eq!(count, positions.len());
        assert!(moved);
        for _ in 0..4 {
            frame(&mut app, 250);
        }
        assert_eq!(sim(&app).tick(), 61);
        let landed = sim(&app).actor(0).unwrap();
        assert!(landed.0[1].abs_diff(start.0[1]) <= 2);
        press(&mut app, KeyCode::KeyW);
        press(&mut app, KeyCode::KeyD);
        frame(&mut app, 50);
        let player = sim(&app).actor(0).unwrap();
        let travel = Vec3::from_array(player.metres()) - Vec3::from_array(landed.metres());
        assert!((0.21..=0.226).contains(&travel.length()));
        let world = app.world_mut();
        let pose = world
            .query_filtered::<&Transform, With<Player>>()
            .single(world)
            .unwrap();
        assert!((pose.rotation * Vec3::Z).dot(travel.normalize()) > 0.99);
        press(&mut app, KeyCode::KeyA);
        press(&mut app, KeyCode::KeyS);
        frame(&mut app, 50);
        assert_eq!(sim(&app).actor(0), Some(player));

        assert_replay(&app);
    }

    #[test]
    fn rapid_edits_during_speech_turns_and_landings_keep_the_rig_finite() {
        use crate::{customizer::Studio, expression::Performance, fitting, secondary};
        use KeyCode::*;
        use bevy_vrm1::prelude::{ExpressionOverrides, Initialized, SpringJointProps, VrmHandle};
        let mut app = client();
        app.init_resource::<Assets<crate::silk::Silk>>();
        secondary::register(&mut app);
        fitting::register(&mut app);
        let world = app.world_mut();
        let player = world
            .query_filtered::<Entity, With<Player>>()
            .single(world)
            .unwrap();
        let [rig, _, arm, knee] = crate::locomotion::test_rig(world, player);
        world.entity_mut(rig).insert((
            VrmHandle(default()),
            crate::silk::Aster,
            Initialized,
            Performance::seeded(0),
            ExpressionOverrides::default(),
        ));
        let spring = world
            .spawn((
                ChildOf(rig),
                SpringJointProps {
                    stiffness: 2.,
                    drag_force: 0.6,
                    ..default()
                },
            ))
            .id();
        let mut edits = 0;
        let mut voiced = 0;
        let mut impulses = 0;
        let mut airborne = false;
        let mut landings = 0;
        let mut previous = Quat::IDENTITY;
        for i in 0..240 {
            let before = app.world().resource::<Studio>().profile.clone();
            if i % 40 == 0 {
                app.world_mut()
                    .get_mut::<Performance>(rig)
                    .unwrap()
                    .say("Hello, traveler!", true);
            }
            if i == 120 {
                // The previous clip pose still references this bone.
                app.world_mut().despawn(arm);
            }
            let mut keys = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
            keys.release_all();
            if matches!(i % 30, 0 | 27) {
                keys.press(KeyK);
            }
            if i % 2 == 0 {
                keys.press(KeyI);
            }
            keys.press(if i % 3 == 0 { KeyJ } else { KeyL });
            keys.press(if i % 20 < 10 { KeyA } else { KeyD });
            // Jump between edits. Studio consumes Space on the K edge.
            if i % 60 == 28 {
                keys.press(Space);
            }
            frame(&mut app, [7, 17, 9, 34][i % 4]);
            let world = app.world_mut();
            let profile = &world.resource::<Studio>().profile;
            assert_eq!(&world.get::<fitting::Fitted>(rig).unwrap().0, profile);
            edits += usize::from(*profile != before);
            let props = world.get::<SpringJointProps>(spring).unwrap();
            assert_eq!(props.stiffness, 2. * profile.springs.stiffness);
            assert!((0.0..=1.0).contains(&props.drag_force));
            let wind = world.get::<secondary::Response>(rig).unwrap().wind();
            assert!(wind.length() <= 0.651);
            impulses += usize::from(wind.length() > 0.1);
            for transform in world.query::<&Transform>().iter(world) {
                assert!(transform.translation.is_finite() && transform.scale.is_finite());
                assert!(transform.rotation.is_normalized());
            }
            let rotation = world.get::<Transform>(knee).unwrap().rotation;
            assert!(rotation.angle_between(previous) < std::f32::consts::FRAC_PI_2);
            previous = rotation;
            let face = &weights(&app, rig).0;
            assert!(face.values().all(|v| (0.0..=1.0).contains(v)));
            voiced += usize::from(crate::viseme::NAMES.iter().any(|&name| face[name] > 0.1));
            let feet = Motion::feet(sim(&app).actor(0).unwrap());
            let flying = feet.y - app.world().resource::<Valley>().point(feet.xz()).y > 0.25;
            landings += usize::from(airborne && !flying);
            airborne = flying;
        }
        assert!(
            edits > 100 && voiced > 50 && impulses > 50 && landings >= 3,
            "{edits} edits, {voiced} voiced, {impulses} impulses, {landings} landings"
        );
        assert_replay(&app);
    }

    #[test]
    fn customization_does_not_change_journal_or_replay() {
        let mut edited = client();
        let mut baseline = client();
        for key in [KeyCode::KeyK, KeyCode::KeyL, KeyCode::KeyI, KeyCode::KeyJ] {
            press(&mut edited, key);
            frame(&mut edited, 50);
            frame(&mut baseline, 50);
        }
        assert!(lines(&mut edited).contains("CUSTOMIZER"));
        assert_ne!(
            edited
                .world()
                .resource::<crate::customizer::Studio>()
                .profile,
            elnath_core::CharacterProfile::default()
        );
        assert_eq!(
            edited.world().resource::<RegionJournal>().changes,
            baseline.world().resource::<RegionJournal>().changes
        );
        assert_eq!(
            sim(&edited).digest().unwrap(),
            sim(&baseline).digest().unwrap()
        );
        assert_replay(&edited);
    }

    #[test]
    fn customizer_speaks_the_chosen_locale() {
        let play = |locale| {
            let mut app = client_in(locale);
            press(&mut app, KeyCode::KeyK);
            frame(&mut app, 50);
            let world = app.world_mut();
            let panel = world
                .query_filtered::<&Children, With<crate::customizer::Panel>>()
                .single(world)
                .unwrap()
                .to_vec();
            let text = panel
                .into_iter()
                .filter_map(|id| Some(world.get::<Text>(id)?.0.clone()))
                .collect::<Vec<_>>();
            assert_replay(&app);
            (text, sim(&app).digest().unwrap())
        };
        let (en, before) = play("en-US");
        let (ja, after) = play("ja-JP");
        assert_eq!(en[0], "CHARACTER  //  CUSTOMIZER");
        assert_eq!(en[1], "K/ESC CLOSE   U/I SELECT   J/L EDIT");
        assert_eq!(en[2], ">   Preset        /   START");
        assert_eq!(ja[2], ">   Kata          /    MOTO");
        assert_eq!(en.len(), 16);
        assert_eq!(en.len(), ja.len());
        for (en, ja) in en.iter().zip(&ja) {
            assert_ne!(en, ja);
        }
        assert_eq!(before, after);
    }

    #[test]
    fn silk_style_cycling_does_not_change_journal_or_replay() {
        use crate::silk::RenderStyleMode;
        let mut styled = client();
        let mut baseline = client();
        for (key, mode) in [
            (KeyCode::KeyW, RenderStyleMode::Endfield),
            (KeyCode::KeyD, RenderStyleMode::Zzz),
            (KeyCode::Space, RenderStyleMode::Hybrid),
        ] {
            press(&mut styled, KeyCode::F8);
            for app in [&mut styled, &mut baseline] {
                press(app, key);
                frame(app, 250);
                app.world_mut()
                    .resource_mut::<ButtonInput<KeyCode>>()
                    .reset_all();
                frame(app, 50);
            }
            assert_eq!(*styled.world().resource::<RenderStyleMode>(), mode);
            assert_eq!(
                *baseline.world().resource::<RenderStyleMode>(),
                RenderStyleMode::Hybrid
            );
        }
        assert!(lines(&mut styled).contains("F8 Style Hybrid"));
        let [a, b] = [&styled, &baseline].map(|app| app.world().resource::<RegionJournal>());
        assert!(a.changes.len() > 1);
        assert_eq!(a.changes, b.changes);
        assert_eq!(
            sim(&styled).digest().unwrap(),
            sim(&baseline).digest().unwrap()
        );
        assert_replay(&styled);
    }

    #[test]
    fn far_sky_and_style_changes_do_not_reach_the_journal_or_replay() {
        use crate::{
            atmosphere::{self, Air, Sky},
            horizon::{self, Horizon},
            impostor::Impostor,
            scenery::Shade,
            silk::RenderStyleMode,
        };
        use elnath_sim::{TimeOfDay, Weather};
        let mut plain = client();
        let mut graded = scene();
        graded
            .insert_resource(RegionJournal::new(
                Atlas::new(REGION.seed, 1, elnath_worldgen::generate).unwrap(),
            ))
            .add_plugins(RegionPlugin)
            .init_resource::<Assets<Impostor>>()
            .insert_resource(Horizon::with_workers(0));
        horizon::install(&mut graded);
        // Stands in for hours of play by showing another sky every frame, then
        // holds the last one.
        let mut shown = 0;
        let pass = move |mut sky: ResMut<Sky>| {
            let times = [
                TimeOfDay::Dawn,
                TimeOfDay::Midday,
                TimeOfDay::Dusk,
                TimeOfDay::Night,
            ];
            let skies = [
                Weather::Clear,
                Weather::Breeze,
                Weather::Rain,
                Weather::Storm,
            ];
            sky.0.time = times[shown % 4];
            sky.0.weather = skies[shown / 4 % 4];
            shown = (shown + 1).min(48);
        };
        graded.add_systems(
            Update,
            pass.after(atmosphere::read_sky).before(atmosphere::ease),
        );
        frame(&mut graded, 0);
        let mut airs: Vec<Air> = vec![];
        // The light needs 36 of these 50 ms frames to settle.
        for step in 0..48 + 40 {
            if step < 48 && step % 16 == 0 {
                press(&mut graded, KeyCode::F8);
            }
            let key = [KeyCode::KeyW, KeyCode::KeyD, KeyCode::Space][step % 3];
            for app in [&mut graded, &mut plain] {
                press(app, key);
                frame(app, 50);
                app.world_mut()
                    .resource_mut::<ButtonInput<KeyCode>>()
                    .reset_all();
            }
            let world = graded.world();
            let style = *world.resource::<RenderStyleMode>();
            // The hour and the style apply at once, the weather eases.
            let (sky, shade) = (world.resource::<Sky>().0, *world.resource::<Shade>());
            assert_eq!(shade.time, sky.time);
            let settled = shade == Shade::from(sky);
            assert!(settled || step < 48 + 36, "{step}");
            let air = Air::at(shade, style);
            let paints = world.resource::<Assets<paint::Paint>>();
            assert!(paints.iter().all(|(_, paint)| paint.air == air));
            let stones = world.resource::<Assets<crate::masonry::Masonry>>();
            assert!(!stones.is_empty());
            assert!(stones.iter().all(|(_, stone)| stone.extension.air == air));
            let cards = world.resource::<Assets<Impostor>>();
            assert!(cards.len() == 1 && cards.iter().all(|(_, cards)| cards.air == air));
            if step < 48 && !airs.contains(&air) {
                airs.push(air);
            }
        }
        // Every hour, turn of the weather and style gave the far land new light.
        assert_eq!(airs.len(), 48);
        let [a, b] = [&graded, &plain].map(|app| app.world().resource::<RegionJournal>());
        assert!(a.changes.len() > 2);
        assert_eq!(a.changes, b.changes);
        assert_eq!(a.atlas.digest().unwrap(), b.atlas.digest().unwrap());
        assert_eq!(a.atlas.save().unwrap(), b.atlas.save().unwrap());
        assert_replay(&graded);
    }

    #[test]
    fn a_weather_change_eases_the_light_and_leaves_replay_unchanged() {
        let dry = [0., 1., 1., 0.];
        weather_turns(REGION.seed, dry, dry);
    }

    #[test]
    fn the_first_rain_eases_streaks_motes_and_paving_and_leaves_replay_unchanged() {
        // The first weather change of this seed is Breeze to Rain, 30 s in.
        weather_turns(36, [0., 1., 1., 0.], [1., 0., 0., 0.7]);
    }

    /// Plays `seed` through the first weather change its own clock makes, next
    /// to an app that snaps. Streaks, pollen, petals and sheen go `from` to `to`.
    fn weather_turns(seed: u64, from: [f32; 4], to: [f32; 4]) {
        use crate::scenery::Shade;
        #[derive(Debug, PartialEq)]
        struct Light {
            fog: LinearRgba,
            ambient: LinearRgba,
            lux: f32,
            /// Rain streaks, pollen, petals and the sheen on every paved slab.
            shares: [f32; 4],
            drawn: [bevy::ecs::change_detection::Tick; 4],
        }
        let light = |app: &mut App| {
            let [rain, gold, rose] = crate::atmosphere::fleck_shares(app);
            let stones = app.world().resource::<Assets<crate::masonry::Masonry>>();
            let wet = stones
                .iter()
                .map(|(_, stone)| stone.extension.wet)
                .fold(0., f32::max);
            let world = app.world_mut();
            let mut fog = world.query::<Ref<DistanceFog>>();
            let mut sun = world.query::<Ref<DirectionalLight>>();
            let (fog, sun) = (fog.single(world).unwrap(), sun.single(world).unwrap());
            let ambient = world.get_resource_ref::<GlobalAmbientLight>().unwrap();
            let rim = world.get_resource_ref::<scenery::RimLight>().unwrap();
            Light {
                fog: fog.color.to_linear(),
                ambient: ambient.color.to_linear(),
                lux: sun.illuminance,
                shares: [rain, gold, rose, wet],
                drawn: [
                    fog.last_changed(),
                    sun.last_changed(),
                    ambient.last_changed(),
                    rim.last_changed(),
                ],
            }
        };
        let mut eased = client_of(seed, "en-US");
        let mut snapped = client_of(seed, "en-US");
        snapped.insert_resource(crate::smoke::Capture::marker());
        let step = |apps: [&mut App; 2], i: usize, ms| {
            let key = [KeyCode::KeyW, KeyCode::KeyD, KeyCode::KeyS, KeyCode::KeyA][i / 4 % 4];
            for app in apps {
                press(app, key);
                frame(app, ms);
                app.world_mut()
                    .resource_mut::<ButtonInput<KeyCode>>()
                    .reset_all();
            }
        };
        // Play on to a change of weather that the clock itself makes, away from
        // a change of the hour.
        let mut before = light(&mut eased);
        let mut clock = sim(&eased).clock();
        let mut turned = false;
        for i in 0..4 * 240 {
            step([&mut eased, &mut snapped], i, 250);
            let now = sim(&eased).clock();
            turned = now.weather != clock.weather && now.time == clock.time;
            if turned {
                break;
            }
            (before, clock) = (light(&mut eased), now);
        }
        assert!(turned, "a day of seed {seed} has no such change");
        let goal = light(&mut snapped);
        let (low, high) = (before.lux.min(goal.lux), before.lux.max(goal.lux));
        assert!(low < high);
        let mut last = light(&mut eased);
        assert!(last.lux > low && last.lux < high);
        assert_eq!((before.shares, goal.shares), (from, to));
        let mut frames = 1;
        while *eased.world().resource::<Shade>() != Shade::from(sim(&eased).clock()) {
            step([&mut eased, &mut snapped], frames, 50);
            let now = light(&mut eased);
            assert_ne!(now.fog, last.fog);
            assert_eq!(now.fog, now.ambient);
            assert!((now.lux - last.lux) * (goal.lux - before.lux) > 0.);
            assert!((low..=high).contains(&now.lux));
            for i in 0..4 {
                let moved = (now.shares[i] - last.shares[i]) * (to[i] - from[i]);
                assert!(moved >= 0.);
                // Motes are gone by the middle of the change.
                assert!(moved > 0. || from[i] == to[i] || last.shares[i] == to[i]);
            }
            last = now;
            frames += 1;
        }
        assert_eq!(frames, 36);
        // The same numbers a capture shows at once, and then no more writes.
        assert_eq!(
            (last.fog, last.lux, last.shares),
            (goal.fog, goal.lux, goal.shares)
        );
        for i in 0..10 {
            step([&mut eased, &mut snapped], i, 50);
            assert_eq!(light(&mut eased), last);
        }
        let [a, b] = [&eased, &snapped].map(|app| app.world().resource::<RegionJournal>());
        assert!(a.changes.len() > 2);
        assert_eq!(a.changes, b.changes);
        assert_eq!(a.atlas.digest().unwrap(), b.atlas.digest().unwrap());
        assert_eq!(a.atlas.save().unwrap(), b.atlas.save().unwrap());
        assert_replay(&eased);
    }

    pub(crate) fn assert_replay(app: &App) {
        let seed = app.world().resource::<RegionJournal>().atlas.seed();
        assert_replay_from(app, Atlas::new(seed, 1, elnath_worldgen::generate).unwrap());
    }

    /// [`assert_replay`] for a journal that started from the state of `replay`.
    pub(crate) fn assert_replay_from(app: &App, mut replay: Atlas) {
        let journal = app.world().resource::<RegionJournal>();
        for tick in replay.tick()..journal.sim().tick() {
            let (_, action) = journal
                .changes
                .iter()
                .rev()
                .find(|(at, _)| *at <= tick)
                .unwrap();
            replay.step(&[*action]).unwrap();
        }
        assert_eq!(replay.digest().unwrap(), journal.atlas.digest().unwrap());
    }

    #[test]
    fn arrows_orbit_the_chase_camera_only_while_play_owns_the_keys() {
        use KeyCode::*;
        fn chase(app: &mut App) -> (f32, f32) {
            let world = app.world_mut();
            let camera = world.query::<&Chase>().single(world).unwrap();
            (camera.yaw, camera.distance)
        }
        // Panel keys, then F10 and K for photo mode and the customizer. Each
        // closes itself on the second press.
        for owner in [KeyP, KeyY, KeyX, KeyB, F10, KeyK] {
            let mut app = client();
            let mut plain = client();
            crate::framing::register(&mut app);
            crate::framing::register(&mut plain);
            let guarded = |app: &mut App| {
                let before = chase(app);
                for arrow in [ArrowLeft, ArrowDown] {
                    hold(app, arrow, 2);
                }
                assert_eq!(chase(app), before, "{owner:?}");
            };
            let toggle = |app: &mut App| hold(app, owner, 0);
            let orbits = |app: &mut App| {
                let before = chase(app);
                for arrow in [ArrowRight, ArrowDown] {
                    hold(app, arrow, 1);
                }
                let after = chase(app);
                assert!(
                    after.0 != before.0 && after.1 != before.1,
                    "{owner:?} {before:?} {after:?}"
                );
            };
            orbits(&mut app);
            toggle(&mut app);
            guarded(&mut app);
            toggle(&mut app);
            orbits(&mut app);
            // The guard touched presentation only.
            while sim(&plain).tick() < sim(&app).tick() {
                frame(&mut plain, 17);
            }
            assert_eq!(sim(&app).tick(), sim(&plain).tick(), "{owner:?}");
            assert_eq!(sim(&app).digest().unwrap(), sim(&plain).digest().unwrap());
            assert_replay(&app);
        }
    }

    #[test]
    fn work_cancels_on_release_and_rejections_keep_time_and_replay() {
        use KeyCode::*;
        let mut app = client();
        // A quarter second is just short of 15 rounded fixed timesteps.
        frame(&mut app, 1);
        press(&mut app, KeyF);
        frame(&mut app, 250);
        assert!(lines(&mut app).contains("Gathering Clay   25%"));
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .release(KeyF);
        frame(&mut app, 100);
        assert!(sim(&app).task(0).is_none());
        assert!(sim(&app).inventory(0).unwrap().items().is_empty());
        hold(&mut app, KeyC, 1);
        assert!(lines(&mut app).contains("No workshop"));
        hold(&mut app, KeyG, 1);
        assert!(lines(&mut app).contains("Craft an item first"));
        for _ in 0..elnath_core::INVENTORY_SLOTS {
            hold(&mut app, KeyF, 4);
        }
        let before = sim(&app).tick();
        hold(&mut app, KeyF, 1);
        assert!(sim(&app).tick() >= before + 15);
        assert!(lines(&mut app).contains("Inventory full"));
        for _ in 0..12 {
            frame(&mut app, 250);
        }
        assert!(!lines(&mut app).contains("Inventory full"));
        assert_replay(&app);
    }

    #[test]
    fn cottage_recipe_keys_use_a_tonic_and_replay() {
        use KeyCode::*;
        let mut app = client();
        let world = app.world_mut();
        world.query::<&mut Chase>().single_mut(world).unwrap().yaw = 0.;
        // Seed 42: pick up clay and reeds, then return to the cottage.
        hold(&mut app, KeyF, 5);
        hold(&mut app, KeyA, 14);
        hold(&mut app, KeyS, 11);
        hold(&mut app, KeyF, 5);
        hold(&mut app, KeyW, 11);
        hold(&mut app, KeyD, 9);
        hold(&mut app, KeyW, 2);
        hold(&mut app, KeyR, 1);
        assert!(lines(&mut app).contains("Hold to craft HerbalTonic"));
        hold(&mut app, KeyC, 8);
        let text = lines(&mut app);
        assert!(
            text.contains("Tonic 01  Q30") && text.contains("Use HerbalTonic"),
            "{text}"
        );
        hold(&mut app, KeyR, 1);
        assert!(lines(&mut app).contains("WayfarerRation"));
        hold(&mut app, KeyR, 1);
        assert!(lines(&mut app).contains("Hold to craft Pot"));
        hold(&mut app, KeyK, 1);
        let panel = lines(&mut app);
        assert!(panel.contains("Previous customizer row") && !panel.contains("Use HerbalTonic"));
        hold(&mut app, KeyU, 1);
        assert_eq!(sim(&app).inventory(0).unwrap().items().len(), 1);
        hold(&mut app, KeyK, 1);
        assert!(lines(&mut app).contains("Use HerbalTonic"));
        press(&mut app, KeyU);
        frame(&mut app, 1);
        frame(&mut app, 100);
        let text = lines(&mut app);
        assert!(
            text.contains("Used HerbalTonic") && text.contains("Gather x3"),
            "{text}"
        );
        assert!(sim(&app).inventory(0).unwrap().items().is_empty());
        assert_replay(&app);
    }

    #[test]
    fn village_keys_gather_craft_gift_newest_and_replay() {
        use crate::sound::Cue;
        use KeyCode::*;
        use elnath_core::{ItemKind::*, Skill};
        #[derive(Resource, Default)]
        struct Heard(Vec<Cue>);
        let mut app = client();
        app.init_resource::<Heard>().add_systems(
            Last,
            |mut cues: MessageReader<Cue>, mut heard: ResMut<Heard>| {
                heard.0.extend(
                    cues.read()
                        .copied()
                        .filter(|cue| matches!(cue, Cue::Gather | Cue::Forge | Cue::Order)),
                );
            },
        );
        crate::secondary::register(&mut app);
        let world = app.world_mut();
        let player = world
            .query_filtered::<Entity, With<Player>>()
            .single(world)
            .unwrap();
        let [_, head, arm, _] = crate::locomotion::test_rig(world, player);
        world.query::<&mut Chase>().single_mut(world).unwrap().yaw = 0.;
        // Seed 42. Walk west along the plaza road for ore, then south to reeds.
        press(&mut app, KeyF);
        frame(&mut app, 250);
        assert!(angle(&app, arm) > 0.35);
        hold(&mut app, KeyF, 5);
        assert!(angle(&app, arm) < 0.01);
        assert!(lines(&mut app).contains("Gathered   +1 Clay"));
        assert_eq!(sim(&app).inventory(0).unwrap().items().len(), 1);
        hold(&mut app, KeyA, 28);
        hold(&mut app, KeyF, 4);
        let text = lines(&mut app);
        assert!(text.contains("Gathered   +1 Ore"), "{text}");
        hold(&mut app, KeyD, 14);
        hold(&mut app, KeyS, 11);
        hold(&mut app, KeyF, 4);
        hold(&mut app, KeyF, 4);
        let text = lines(&mut app);
        assert!(text.contains("Reed 02   Clay 01   Ore 01"), "{text}");
        assert_eq!(sim(&app).skills(0).unwrap().level(Skill::Foraging), 1);
        // Return to the gap between a cottage and forge.
        hold(&mut app, KeyW, 11);
        hold(&mut app, KeyD, 9);
        hold(&mut app, KeyW, 2);
        press(&mut app, KeyC);
        frame(&mut app, 250);
        assert!(angle(&app, arm) > 0.35);
        hold(&mut app, KeyC, 7);
        let text = lines(&mut app);
        assert!(
            text.contains("Crafted Pot Q30") && text.contains("Maker #0"),
            "{text}"
        );
        hold(&mut app, KeyC, 1);
        assert!(lines(&mut app).contains("Missing materials"));
        hold(&mut app, KeyS, 4);
        hold(&mut app, KeyC, 8);
        let text = lines(&mut app);
        assert!(
            text.contains("Pot 01  Q30") && text.contains("Blade 01  Q30"),
            "{text}"
        );
        for skill in [
            Skill::Foraging,
            Skill::Smithing,
            Skill::Pottery,
            Skill::Athletics,
        ] {
            let level = sim(&app).skills(0).unwrap().level(skill);
            assert!(
                text.lines()
                    .any(|line| line.starts_with(&format!("{skill:?}"))
                        && line.ends_with(&format!("{level:02}"))),
                "{text}"
            );
        }
        let blade = sim(&app).inventory(0).unwrap().items()[1];
        assert_eq!(blade.kind, Blade);
        let stamp = blade.provenance.unwrap();
        assert_eq!(stamp.maker_id, elnath_core::Maker::Actor(0));
        assert!(text.contains(&format!(
            "Crafted Blade Q30 / Maker #0 Lv0 / Tick {}",
            stamp.tick_crafted
        )));
        // Leave a newer raw item behind the two crafts.
        hold(&mut app, KeyF, 4);
        hold(&mut app, KeyW, 2);
        hold(&mut app, KeyD, 5);
        wait_until_alone(&mut app);
        hold(&mut app, KeyG, 1);
        assert!(lines(&mut app).contains("Move within 2 m"));
        assert_eq!(sim(&app).inventory(0).unwrap().items()[1], blade);
        wait_for_visitor(&mut app);
        let (resident, d) = app.world().resource::<RegionJournal>().nearest().unwrap();
        assert!(d <= REACH_SQ_MM, "{d}");
        let name = resident.profile.name.clone();
        let slot = sim(&app).slot(resident.profile.id).unwrap();
        let face = observe_face(&mut app, slot);
        let order = sim(&app).commission(slot).unwrap();
        assert!(lines(&mut app).contains(&format!(
            "Order   /   {:?}  Q{}+",
            order.kind, order.minimum_quality
        )));
        press(&mut app, KeyG);
        frame(&mut app, 1);
        frame(&mut app, 100);
        let text = lines(&mut app);
        assert!(text.contains(&format!("Gifted Blade to {name}")), "{text}");
        assert!(text.contains("Thank you! Quality"), "{text}");
        assert!(angle(&app, arm) > 0.1);
        assert!(weights(&app, face).0["happy"] > 0.);
        frame(&mut app, 100);
        // The head follows the hands of the gift.
        assert!(angle(&app, head) > 0.001);
        assert!(weights(&app, face).0["aa"] > 0.5);
        let items = sim(&app).inventory(0).unwrap().items();
        assert_eq!(
            items.iter().map(|i| i.kind).collect::<Vec<_>>(),
            [Pot, Clay]
        );
        let routine = &sim(&app).residents()[slot].routine;
        assert_eq!(routine.people[&0].gifts, 1);
        assert!(routine.episodes.iter().any(|e| e.event
            == elnath_sim::Event::ReceivedGift {
                from: 0,
                item: blade
            }));
        let mut expected = vec![
            Cue::Gather,
            Cue::Gather,
            Cue::Gather,
            Cue::Gather,
            Cue::Forge,
            Cue::Forge,
            Cue::Gather,
        ];
        if order.accepts(blade) {
            expected.push(Cue::Order);
        }
        assert_eq!(app.world().resource::<Heard>().0, expected);
        // The same file can be resumed by either one-seat caller.
        let path = std::env::temp_dir().join(format!("elnath-gift-{}.save", std::process::id()));
        elnath_net::enable_saves::<RegionJournal>(&mut app, path.clone());
        frame(&mut app, 17);
        let bytes = std::fs::read(&path).unwrap();
        let json = std::str::from_utf8(&bytes).unwrap();
        for terrain in [
            "heights_mm",
            "water_mm",
            "biome_weights",
            "scatter",
            "settlement",
        ] {
            assert!(!json.contains(terrain));
        }
        let restored = elnath_net::load_atlas(Some(&path), 8, 8).unwrap();
        std::fs::remove_file(path).unwrap();
        let mut opened = Atlas::restore(elnath_worldgen::generate, &bytes).unwrap();
        assert_eq!(opened.save().unwrap(), bytes);
        assert_eq!(
            opened.digest().unwrap(),
            app.world()
                .resource::<RegionJournal>()
                .atlas
                .digest()
                .unwrap()
        );
        // Loading turns the living world on and changes nothing else.
        opened.enable_living();
        assert_eq!(restored.save().unwrap(), opened.save().unwrap());
        let saved = restored.region([0, 0]).unwrap();
        assert_eq!(saved.actor(0), sim(&app).actor(0));
        assert_eq!(saved.inventory(0), sim(&app).inventory(0));
        assert_eq!(saved.skills(0), sim(&app).skills(0));
        assert_eq!(
            saved.residents()[slot].routine,
            sim(&app).residents()[slot].routine
        );
        assert_replay(&app);
    }

    #[test]
    fn a_warm_horizon_spares_crossings_every_generation_and_changes_no_byte() {
        use crate::horizon::{self, Horizon, HorizonVisual};
        use std::{
            sync::{
                Arc,
                atomic::{AtomicUsize, Ordering::Relaxed},
            },
            time::Instant,
        };
        const PATIENCE: Duration = Duration::from_secs(300);
        // `None` installs no horizon. With 0 workers it stays cold.
        let walk = |workers: Option<usize>| {
            let calls = Arc::new(AtomicUsize::new(0));
            let counter = Arc::clone(&calls);
            let source = move |id| {
                counter.fetch_add(1, Relaxed);
                elnath_worldgen::generate(id)
            };
            let mut app = scene();
            app.insert_resource(RegionJournal::new(Atlas::new(8, 1, source).unwrap()))
                .add_plugins(RegionPlugin);
            if let Some(workers) = workers {
                app.init_resource::<Assets<crate::impostor::Impostor>>()
                    .insert_resource(Horizon::with_workers(workers));
                horizon::install(&mut app);
            }
            // Regions generated so far on the frame that needed them, by the
            // world and by `stream`. Without a horizon `stream` always does.
            let generated = |app: &App| {
                let horizon = app.world().get_resource::<Horizon>();
                let streamed = horizon.map(|horizon| horizon.misses.load(Relaxed));
                (calls.load(Relaxed), streamed)
            };
            // Wait without passing game time, so every walk gets equal ticks.
            let settle = |app: &mut App| {
                let started = Instant::now();
                frame(app, 0);
                while workers.is_some() && !app.world().resource::<Horizon>().settled() {
                    assert!(started.elapsed() < PATIENCE, "the horizon never settled");
                    std::thread::sleep(Duration::from_millis(5));
                    frame(app, 0);
                }
                let world = app.world_mut();
                let tiles = world.query::<&HorizonVisual>().iter(world).count();
                assert_eq!(tiles > 0, workers.is_some_and(|workers| workers > 0));
            };
            settle(&mut app);
            let mut counts = vec![generated(&app)];
            let world = app.world_mut();
            world.query::<&mut Chase>().single_mut(world).unwrap().yaw = 0.;
            press(&mut app, KeyCode::KeyD);
            for _ in 0..120 {
                let before = sim(&app).actor(0).unwrap();
                let started = Instant::now();
                frame(&mut app, 250);
                if app.world().resource::<Valley>().id.x == 1 {
                    println!(
                        "{workers:?} workers, crossing frame {:?}",
                        started.elapsed()
                    );
                    break;
                }
                if sim(&app).actor(0).unwrap().0[0] == before.0[0] {
                    app.world_mut()
                        .resource_mut::<ButtonInput<KeyCode>>()
                        .release(KeyCode::KeyD);
                    hold(&mut app, KeyCode::KeyW, 6);
                    press(&mut app, KeyCode::KeyD);
                }
            }
            assert_eq!(app.world().resource::<Valley>().id.x, 1);
            counts.push(generated(&app));
            app.world_mut()
                .resource_mut::<ButtonInput<KeyCode>>()
                .release(KeyCode::KeyD);
            // The way back needs the terrain of a region reduced to its delta.
            app.world_mut()
                .resource_mut::<RegionJournal>()
                .atlas
                .unload_dormant();
            settle(&mut app);
            hold(&mut app, KeyCode::KeyA, 2);
            assert_eq!(app.world().resource::<Valley>().id.x, 0);
            counts.push(generated(&app));
            assert_replay(&app);
            let journal = app.world().resource::<RegionJournal>();
            let trace = (
                journal.changes.clone(),
                journal.atlas.digest().unwrap(),
                journal.atlas.save().unwrap(),
            );
            (trace, counts)
        };
        let (plain, counts) = walk(None);
        assert!(plain.0.len() > 2);
        assert_eq!(counts, [(1, None), (2, None), (3, None)]);
        let (cold, counts) = walk(Some(0));
        assert!(plain == cold);
        assert_eq!(counts, [(1, Some(1)), (2, Some(2)), (3, Some(3))]);
        // Only the start generates. Neither crossing does.
        let (warm, counts) = walk(Some(elnath_worldgen::CLIENT_PREFETCH_WORKERS));
        assert!(plain == warm);
        assert_eq!(counts, [(1, Some(1)); 3]);
    }

    #[test]
    fn same_walk_at_60_and_144_frames_per_second() {
        let walk = |frames: u32| {
            let mut app = client();
            press(&mut app, KeyCode::KeyW);
            let second = app.world().resource::<Time<Fixed>>().timestep() * TICKS_PER_SECOND;
            let at = |i: u32| second * i / frames;
            for i in 1..=frames {
                app.insert_resource(TimeUpdateStrategy::ManualDuration(at(i) - at(i - 1)));
                app.update();
            }
            assert_eq!(sim(&app).tick(), 60);
            sim(&app).digest().unwrap()
        };
        assert_eq!(walk(60), walk(144));
    }

    fn vertex_frames(mesh: &Mesh) -> impl Iterator<Item = (Vec3, Vec3)> {
        let read = |id| mesh.attribute(id).unwrap().as_float3().unwrap();
        read(Mesh::ATTRIBUTE_POSITION)
            .iter()
            .zip(read(Mesh::ATTRIBUTE_NORMAL))
            .map(|(at, up)| (Vec3::from(*at), Vec3::from(*up)))
    }

    #[test]
    fn stream_furnishes_the_streets_within_the_entity_budget() {
        use crate::{
            atmosphere::{Lantern, lamp_sites},
            masonry::{Masonry, Stuff, tests::floats},
            scenery::{FACADE_FADE_M, FACADE_LOD_M},
            street::{self, PropKind, tests::BADGE_IRON_VERTICES},
        };
        use bevy::{camera::visibility::VisibilityRange, light::NotShadowCaster};
        let mut app = client();
        let world = app.world_mut();
        let region = elnath_worldgen::generate(REGION).unwrap().region;
        let valley = world.resource::<Valley>();
        let props = street::dress(valley, &region);
        let centre = Vec3::from_array(region.settlement.centre.metres());
        let lanterns = lamp_sites(valley, centre).len() + street::lights(&props).count();

        let mut in_view = 0;
        let mut pieces = world.query::<(
            &Name,
            &Mesh3d,
            &Transform,
            Has<NotShadowCaster>,
            Option<&crate::sway::Sway>,
        )>();
        // Banners swing, so each keeps its own entity about its placed pose.
        for kind in PropKind::ALL {
            let placed: Vec<_> = props.iter().filter(|prop| prop.kind == kind).collect();
            assert!(!placed.is_empty(), "{kind:?}");
            let spawned: Vec<_> = pieces
                .iter(world)
                .filter(|(name, ..)| name.as_str() == kind.name())
                .collect();
            if kind != PropKind::Banner {
                assert!(spawned.is_empty(), "{kind:?}");
                continue;
            }
            let meshes: std::collections::HashSet<_> =
                spawned.iter().map(|(_, mesh, ..)| mesh.id()).collect();
            assert_eq!(meshes.len(), kind.model().len(), "{kind:?}");
            assert_eq!(spawned.len(), placed.len() * meshes.len(), "{kind:?}");
            for (_, _, _, unshadowed, sway) in &spawned {
                let rest = sway.expect("a banner sways").rest;
                assert!(placed.iter().any(|prop| prop.pose() == rest));
                assert!(!*unshadowed);
            }
            in_view += spawned.len();
        }
        assert_eq!(region.settlement.buildings.len(), 16);
        let placed = PropKind::ALL.map(|kind| props.iter().filter(|p| p.kind == kind).count());
        assert_eq!(placed, [7, 3, 4]);
        // The iron of the badge is a mask in the banner's one plaster mesh. No
        // other stone in the world carries it.
        let plaster = Stuff::Plaster.material().base.base_color_texture;
        let mut stone = world.query::<(Option<&Name>, &Mesh3d, &MeshMaterial3d<Masonry>)>();
        let meshes = world.resource::<Assets<Mesh>>();
        let materials = world.resource::<Assets<Masonry>>();
        let (mut banners, mut others) = (0, 0);
        for (name, mesh, material) in stone.iter(world) {
            let mesh = meshes.get(&mesh.0).unwrap();
            if mesh.attribute(Mesh::ATTRIBUTE_COLOR).is_none() {
                continue;
            }
            let colors = floats::<4>(mesh, Mesh::ATTRIBUTE_COLOR);
            let iron = colors.iter().filter(|c| c[3] == 0.).count();
            let opaque = colors.iter().filter(|c| c[3] == 1.).count();
            assert_eq!(iron + opaque, colors.len(), "{name:?}");
            if name.is_some_and(|name| name.as_str() == PropKind::Banner.name()) {
                assert_eq!(iron, BADGE_IRON_VERTICES);
                let base = &materials.get(&material.0).unwrap().base;
                assert_eq!(base.base_color_texture, plaster);
                banners += 1;
            } else {
                assert_eq!(iron, 0, "{name:?}");
                others += 1;
            }
        }
        assert_eq!(banners, 3);
        assert!(others > 0);
        // Lamps and planters merge into one unmoving mesh per finish.
        let meshes = world.resource::<Assets<Mesh>>();
        let still: Vec<_> = pieces
            .iter(world)
            .filter(|(name, ..)| name.as_str() == "still street props")
            .collect();
        let mut vertices = 0;
        for (_, mesh, transform, _, sway) in &still {
            assert_eq!((**transform, sway.is_none()), (Transform::IDENTITY, true));
            vertices += meshes.get(&mesh.0).unwrap().count_vertices();
        }
        // Each finish's vertices in merge order: kind, part, then placed prop.
        let mut expected: Vec<Vec<(Vec3, Vec3)>> = crate::facade::Finish::ALL
            .into_iter()
            .map(|finish| {
                let mut frames = Vec::new();
                for kind in [PropKind::Lamp, PropKind::Planter] {
                    for part in kind.model().iter().filter(|part| part.finish == finish) {
                        for prop in props.iter().filter(|prop| prop.kind == kind) {
                            let pose = prop.pose();
                            frames
                                .extend(vertex_frames(&part.mesh).map(|(at, up)| {
                                    (pose.transform_point(at), pose.rotation * up)
                                }));
                        }
                    }
                }
                frames
            })
            .filter(|frames| !frames.is_empty())
            .collect();
        assert_eq!(vertices, expected.iter().map(Vec::len).sum::<usize>());
        assert_eq!(still.len(), expected.len());
        for (_, mesh, ..) in &still {
            let baked: Vec<_> = vertex_frames(meshes.get(&mesh.0).unwrap()).collect();
            let found = expected.iter().position(|frames| {
                frames.len() == baked.len()
                    && frames.iter().zip(&baked).all(|(want, got)| {
                        want.0.abs_diff_eq(got.0, 1e-3) && want.1.abs_diff_eq(got.1, 1e-3)
                    })
            });
            expected.remove(found.expect("a merged mesh stands where its props were placed"));
        }
        // Only the lamps' iron and glass cast no shadow.
        assert_eq!(
            still.iter().filter(|piece| piece.3).count(),
            PropKind::Lamp.model().len()
        );
        in_view += still.len();

        let ranges: Vec<_> = world.query::<&VisibilityRange>().iter(world).collect();
        let blocks = crate::facade::blocks(&world.resource::<Valley>().houses);
        let expected: Vec<_> = blocks
            .iter()
            // Each house's glass keeps its own origin, so its reach is zero.
            .flat_map(|block| [block.reach_m, 0.])
            .map(|reach_m| {
                let start_m = FACADE_LOD_M + reach_m;
                crate::fade::crossfade(start_m, start_m + FACADE_FADE_M)
            })
            .collect();
        assert!(
            ranges
                .iter()
                .all(|range| expected.as_flattened().contains(range))
        );
        let near = ranges
            .iter()
            .filter(|range| range.start_margin.end == 0.)
            .count();
        let glass = blocks.iter().flat_map(|block| &block.windows);
        let parts = blocks.iter().map(|b| b.facade.near.len()).sum::<usize>()
            + glass.map(|windows| windows.glass.near.len()).sum::<usize>();
        assert_eq!(near, parts);
        in_view += near;
        assert!(in_view <= 120, "{in_view}");

        let lights: Vec<_> = world
            .query_filtered::<&PointLight, With<Lantern>>()
            .iter(world)
            .collect();
        assert_eq!(lights.len(), lanterns);
        assert!(lights.iter().all(|light| !light.shadow_maps_enabled));
    }

    #[test]
    fn storm_clearing_shows_the_live_shortage() {
        use elnath_sim::{LocalEvent, WEATHER_PERIOD_SECONDS};
        let mut app = client();
        // Seed 99 starts in a storm that clears at the first weather change.
        let mut journal = RegionJournal::new(Atlas::new(99, 1, elnath_worldgen::generate).unwrap());
        for _ in 0..WEATHER_PERIOD_SECONDS * u64::from(TICKS_PER_SECOND) {
            journal.submit(RegionIntent::Move([0; 3])).unwrap();
        }
        assert_eq!(
            journal.sim().local_event(),
            Some(LocalEvent::SupplyShortage)
        );
        let wanted = journal.sim().shortage();
        assert!(!lines(&mut app).contains("SUPPLY SHORTAGE"));
        app.insert_resource(journal);
        frame(&mut app, 0);
        assert!(lines(&mut app).contains(&format!("SUPPLY SHORTAGE   //   {wanted} needed")));
    }

    #[test]
    fn space_request_is_visible_until_help_is_accepted() {
        let mut app = client();
        wait_for_visitor(&mut app);
        // E normally switches to Help. Submit repeated greetings to exercise
        // the simulation's refusal and then the player's normal recovery path.
        {
            let mut journal = app.world_mut().resource_mut::<RegionJournal>();
            let id = journal.nearest().unwrap().0.profile.id;
            for _ in 0..4 {
                journal.submit(RegionIntent::Greet(id)).unwrap();
            }
        }
        frame(&mut app, 0);
        let text = lines(&mut app);
        assert!(text.contains("Reputation -2 / Needs space"), "{text}");
        assert!(text.contains("Asked you for space") && text.contains("[E] Help"));
        press(&mut app, KeyCode::KeyE);
        frame(&mut app, 17);
        let text = lines(&mut app);
        assert!(
            text.contains("Open to talk") && text.contains("Helped by you"),
            "{text}"
        );
        assert!(!text.contains("Asked you for space"));
        assert_replay(&app);
    }

    #[test]
    fn localized_speech_changes_hud_and_visemes_but_not_replay() {
        let play = |locale| {
            let mut app = client_in(locale);
            let text = lines(&mut app);
            if locale == "ja-JP" {
                for word in [
                    "KABAN", "CHIIKI", "GINOU", "Saishuu", "Tsubo", "ARUKU", "Oto ari",
                ] {
                    assert!(text.contains(word), "{word}: {text}");
                }
            }
            wait_for_visitor(&mut app);
            let journal = app.world().resource::<RegionJournal>();
            let id = journal.nearest().unwrap().0.profile.id;
            let slot = sim(&app).slot(id).unwrap();
            let face = observe_face(&mut app, slot);
            press(&mut app, KeyCode::KeyE);
            frame(&mut app, 100);
            let line = app
                .world()
                .resource::<Speech>()
                .resolve(sim(&app).reply(0, RegionIntent::Greet(id)).unwrap());
            assert!(lines(&mut app).contains(&line));
            let mut mouth = Vec::new();
            for _ in 0..10 {
                frame(&mut app, 100);
                mouth.push(crate::viseme::NAMES.map(|name| weights(&app, face).0[name]));
            }
            app.world_mut()
                .resource_mut::<ButtonInput<KeyCode>>()
                .release(KeyCode::KeyE);
            press(&mut app, KeyCode::KeyE);
            frame(&mut app, 100);
            let reply = sim(&app).reply(0, RegionIntent::Help(id)).unwrap();
            assert!(matches!(reply, elnath_core::Dialogue::Offer { .. }));
            let offer = app.world().resource::<Speech>().resolve(reply);
            assert!(lines(&mut app).contains(&offer));
            assert_replay(&app);
            (line, mouth, sim(&app).digest().unwrap())
        };
        let en = play("en-US");
        let ja = play("ja-JP");
        assert_ne!(en.0, ja.0);
        assert_ne!(en.1, ja.1);
        assert_eq!(en.2, ja.2);
    }

    #[test]
    fn plaza_visitor_is_greeted_then_helped_once_per_press() {
        let mut app = client();
        press(&mut app, KeyCode::KeyE);
        frame(&mut app, 50);
        assert!(
            sim(&app)
                .residents()
                .iter()
                .all(|r| r.routine.people.is_empty())
        );
        wait_for_visitor(&mut app);
        let text = lines(&mut app);
        assert!(text.contains("[E] Greet"), "{text}");
        assert!(text.contains("Trust -- / Reputation --"));
        let (visitor, _) = app.world().resource::<RegionJournal>().nearest().unwrap();
        let slot = sim(&app).slot(visitor.profile.id).unwrap();
        let face = observe_face(&mut app, slot);
        crate::secondary::register(&mut app);
        let actor = app.world().get::<ChildOf>(face).unwrap().parent();
        let [_, head, _, _] = crate::locomotion::test_rig(app.world_mut(), actor);
        let count = sim(&app).residents().len();
        let other = observe_face(&mut app, (slot + 1) % count);
        for (prompt, reputation, memory) in [
            ("Greetings 1 / Favours 0", 0, "Met you"),
            ("Greetings 1 / Favours 1", 1, "Helped by you"),
        ] {
            app.world_mut()
                .resource_mut::<ButtonInput<KeyCode>>()
                .release(KeyCode::KeyE);
            press(&mut app, KeyCode::KeyE);
            frame(&mut app, 100);
            let text = lines(&mut app);
            assert!(text.contains(prompt) && text.contains("[E] Help"), "{text}");
            assert!(weights(&app, face).0["relaxed"] > 0.);
            assert_eq!(weights(&app, other).0["relaxed"], 0.);
            if reputation == 0 {
                assert!(angle(&app, head) > 0.001);
                assert!(text.contains("Hello"));
                frame(&mut app, 100);
                assert!(weights(&app, face).0["ee"] > 0.5);
            }
            assert!(
                text.contains(&format!("Trust 0 / Reputation {reputation:+}")),
                "{text}"
            );
            assert!(
                text.contains(&format!("Firsthand   /   {memory}")),
                "{text}"
            );
            assert!(text.contains("Socialize") && text.contains("Settled on lot"));
            let (resident, _) = app.world().resource::<RegionJournal>().nearest().unwrap();
            assert!(text.contains(&resident.profile.name));
            assert!(text.contains(&resident.profile.daily_drive));
        }
    }

    pub(crate) fn plug(app: &mut App, name: &'static str) -> Entity {
        app.world_mut()
            .spawn((Gamepad::default(), Name::new(name)))
            .id()
    }

    fn pad(app: &mut App, id: Entity) -> Mut<'_, Gamepad> {
        app.world_mut().get_mut(id).unwrap()
    }

    pub(crate) fn push(app: &mut App, id: Entity, stick: Vec2) {
        let mut pad = pad(app, id);
        pad.analog_mut().set(GamepadAxis::LeftStickX, stick.x);
        pad.analog_mut().set(GamepadAxis::LeftStickY, stick.y);
    }

    /// One frame, after which the button edges are gone as in a running app.
    fn pad_frame(app: &mut App, id: Entity, ms: u64) {
        frame(app, ms);
        if let Some(mut pad) = app.world_mut().get_mut::<Gamepad>(id) {
            pad.digital_mut().clear();
        }
    }

    #[derive(Clone, Copy, Debug)]
    enum Touch {
        Stick(Vec2),
        Button(GamepadButton),
        Chord(GamepadButton, GamepadButton),
    }

    /// What `hold` does, on a controller.
    fn pad_hold(app: &mut App, id: Entity, touch: Touch, quarters: usize) {
        let mut set = |down: bool| {
            let level = f32::from(down);
            match touch {
                Touch::Stick(stick) => push(app, id, stick * level),
                Touch::Button(button) | Touch::Chord(_, button) => {
                    let mut pad = pad(app, id);
                    if let Touch::Chord(trigger, _) = touch {
                        pad.analog_mut().set(trigger, level);
                    }
                    if down {
                        pad.digital_mut().press(button);
                    } else {
                        pad.digital_mut().release(button);
                    }
                }
            }
            for _ in 0..if down { quarters } else { 1 } {
                pad_frame(app, id, if down { 250 } else { 17 });
            }
        };
        set(true);
        set(false);
    }

    fn look_north(app: &mut App) {
        let world = app.world_mut();
        world.query::<&mut Chase>().single_mut(world).unwrap().yaw = 0.;
    }

    fn scaffold(app: &App) -> OnboardingScaffold {
        *app.world().resource()
    }

    /// Both journals hold the same entries and both worlds the same bytes.
    fn assert_same_play(one: &App, other: &App) {
        let [ours, theirs] = [one, other].map(|app| app.world().resource::<RegionJournal>());
        assert_eq!(ours.changes, theirs.changes);
        assert_eq!(ours.atlas.digest().unwrap(), theirs.atlas.digest().unwrap());
        assert_eq!(ours.atlas.save().unwrap(), theirs.atlas.save().unwrap());
        assert_replay(one);
        assert_replay(other);
    }

    #[test]
    fn gamepad_and_keyboard_submit_identical_intents() {
        use crate::input::{HotbarAction, HotbarBank, HotbarDirection, HotbarResource, HotbarSlot};
        use GamepadButton::{
            DPadDown, DPadLeft, DPadUp, East, LeftTrigger2 as LT, North, RightTrigger2 as RT,
            South, West,
        };
        use KeyCode::*;
        use Touch::*;
        /// Gameplay action keys in order. The stick and menu edges use no overlay keys.
        #[derive(Resource, Default)]
        struct Pressed(Vec<KeyCode>);
        let mut keyboard = client();
        let mut gamepad = client();
        for app in [&mut keyboard, &mut gamepad] {
            look_north(app);
            app.init_resource::<Pressed>().add_systems(
                PreUpdate,
                (|keys: Res<ButtonInput<KeyCode>>, mut pressed: ResMut<Pressed>| {
                    pressed.0.extend(
                        keys.get_just_pressed()
                            .filter(|key| !matches!(key, KeyW | KeyA | KeyS | KeyD | KeyB)),
                    );
                })
                .after(bevy::input::InputSystems),
            );
        }
        let id = plug(&mut gamepad, "Xbox Wireless Controller");
        let [up, down, left, right] = [Vec2::Y, -Vec2::Y, -Vec2::X, Vec2::X].map(Stick);
        let both = |keyboard: &mut App, gamepad: &mut App, steps: &[(KeyCode, Touch, usize)]| {
            for &(key, touch, quarters) in steps {
                hold(keyboard, key, quarters);
                pad_hold(gamepad, id, touch, quarters);
                // The HUD now names the active device. Verify its exact prompt
                // before comparing the rest of the text without that glyph.
                let comparable = |app: &mut App| {
                    let text = lines(app);
                    let Some(prompt) = scaffold(app).active_prompt() else {
                        return text;
                    };
                    let speech = app.world().resource::<Speech>();
                    let hint = prompt.format(speech);
                    assert!(text.contains(&hint), "{touch:?}: {hint}");
                    text.replacen(&hint, &speech.label(prompt.locale_key), 1)
                };
                assert_eq!(comparable(keyboard), comparable(gamepad), "{touch:?}");
            }
        };
        // The cottage route on seed 42, then back to the plaza with one craft.
        both(
            &mut keyboard,
            &mut gamepad,
            &[
                (KeyF, Chord(LT, North), 5),
                (KeyA, left, 14),
                (KeyS, down, 11),
                // The d-pad shares the four hotbar slots.
                (KeyF, Chord(LT, DPadUp), 5),
                (KeyW, up, 11),
                (KeyD, right, 9),
                (KeyW, up, 2),
                (KeyC, Chord(LT, South), 8),
                (KeyS, down, 2),
                (KeyD, right, 5),
            ],
        );
        for app in [&mut keyboard, &mut gamepad] {
            assert_eq!(newest_craft(sim(app).inventory(0).unwrap()), Some(0));
            wait_for_visitor(app);
        }
        both(
            &mut keyboard,
            &mut gamepad,
            &[
                (KeyE, Chord(LT, East), 1),
                (KeyE, Chord(LT, East), 1),
                (KeyG, Chord(RT, North), 1),
                (KeyR, Chord(LT, DPadLeft), 1),
                // Nothing to drink: the same refusal on both.
                (KeyU, Chord(RT, East), 1),
                (Space, Button(South), 1),
                (KeyJ, Chord(RT, West), 4),
                (ShiftLeft, Chord(RT, DPadDown), 4),
            ],
        );
        // Without a trigger, North and East are idle during gameplay.
        for button in [North, East] {
            pad_hold(&mut gamepad, id, Button(button), 1);
            frame(&mut keyboard, 250);
            frame(&mut keyboard, 17);
        }
        // Bare West toggles Civics directly. Close it before testing the rebound hotbar.
        for open in [true, false] {
            hold(&mut keyboard, KeyB, 1);
            pad_hold(&mut gamepad, id, Button(West), 1);
            for app in [&keyboard, &gamepad] {
                let owner = app.world().resource::<input_owner::InputOwner>();
                assert_eq!(owner.civics(), open);
                assert_eq!(owner.gameplay(), !open);
            }
        }
        // Actions without a slot by default work once bound.
        let mut hotbar = gamepad.world_mut().resource_mut::<HotbarResource>();
        for (direction, action) in [
            (HotbarDirection::North, HotbarAction::HeavyStrike),
            (HotbarDirection::East, HotbarAction::ToggleShield),
            (HotbarDirection::South, HotbarAction::TeaBreak),
        ] {
            hotbar
                .0
                .bind(HotbarSlot::new(HotbarBank::Left, direction), action);
        }
        both(
            &mut keyboard,
            &mut gamepad,
            &[
                (KeyN, Chord(LT, North), 4),
                (KeyH, Chord(LT, East), 1),
                (KeyT, Chord(LT, South), 2),
            ],
        );
        let changes = &keyboard.world().resource::<RegionJournal>().changes;
        for wanted in [
            |intent: &RegionIntent| matches!(intent, RegionIntent::Gather),
            |intent: &RegionIntent| matches!(intent, RegionIntent::Craft(_)),
            |intent: &RegionIntent| matches!(intent, RegionIntent::Greet(_)),
            |intent: &RegionIntent| matches!(intent, RegionIntent::Help(_)),
            |intent: &RegionIntent| matches!(intent, RegionIntent::Gift(..)),
            |intent: &RegionIntent| matches!(intent, RegionIntent::Dodge(_)),
        ] {
            assert!(changes.iter().any(|(_, intent)| wanted(intent)));
        }
        assert_same_play(&keyboard, &gamepad);
        let [keys, buttons] =
            [&keyboard, &gamepad].map(|app| app.world().resource::<Pressed>().0.clone());
        assert_eq!(keys, buttons);
        assert_eq!(
            keys,
            [
                KeyF, KeyF, KeyC, KeyE, KeyE, KeyG, KeyR, KeyU, Space, KeyJ, ShiftLeft, KeyN, KeyH,
                KeyT
            ]
        );
    }

    #[test]
    fn a_controller_never_leaves_a_key_stuck() {
        use GamepadButton::*;
        let mut app = client();
        let held = |app: &App, key| app.world().resource::<ButtonInput<KeyCode>>().pressed(key);
        let id = plug(&mut app, "Xbox Wireless Controller");
        let start = |app: &mut App| {
            let mut pad = pad(app, id);
            pad.analog_mut().set(LeftTrigger2, 1.);
            pad.digital_mut().press(North);
            pad_frame(app, id, 17);
        };
        start(&mut app);
        assert!(held(&app, KeyCode::KeyF));
        // Letting the trigger go first does not cut the work short.
        pad(&mut app, id).analog_mut().set(LeftTrigger2, 0.);
        pad_frame(&mut app, id, 17);
        assert!(held(&app, KeyCode::KeyF));
        // A second controller held at rest changes nothing.
        let spare = plug(&mut app, "DualSense Wireless Controller");
        pad_frame(&mut app, id, 17);
        assert!(held(&app, KeyCode::KeyF));
        // Unplugged in mid-press, Bevy takes the component away.
        app.world_mut().entity_mut(id).remove::<Gamepad>();
        frame(&mut app, 17);
        assert!(!held(&app, KeyCode::KeyF));
        app.world_mut().despawn(spare);
        // A key a finger already holds stays the finger's.
        app.world_mut().entity_mut(id).insert(Gamepad::default());
        press(&mut app, KeyCode::KeyF);
        frame(&mut app, 17);
        start(&mut app);
        pad(&mut app, id).digital_mut().release(North);
        pad_frame(&mut app, id, 17);
        assert!(held(&app, KeyCode::KeyF));
    }

    #[test]
    fn stick_drift_inside_deadzone_leaves_replay_unchanged() {
        use crate::glyphs::{ActiveGlyphFamily, GlyphFamily};
        use KeyCode::*;
        let mut drifting = client();
        let mut plain = client();
        let id = plug(&mut drifting, "Xbox Wireless Controller");
        for (step, key) in [KeyF, KeyW, Space, KeyA, KeyE, KeyD]
            .into_iter()
            .enumerate()
        {
            // Worn sticks rest off centre and wander, up to 0.14 of 0.15.
            let drift = Vec2::from_angle(step as f32) * 0.14;
            push(&mut drifting, id, drift);
            let mut worn = pad(&mut drifting, id);
            worn.analog_mut().set(GamepadAxis::RightStickX, drift.y);
            worn.analog_mut().set(GamepadAxis::RightStickY, drift.x);
            for app in [&mut drifting, &mut plain] {
                hold(app, key, 3);
                for _ in 0..20 {
                    frame(app, 17);
                }
            }
            let state = drifting.world().resource::<crate::input::PadState>();
            assert_eq!(state.stick(), Vec2::ZERO);
            let glyphs = drifting.world().resource::<ActiveGlyphFamily>();
            assert_eq!(glyphs.active(), GlyphFamily::KeyboardMouse);
        }
        assert!(sim(&drifting).tick() > 300);
        assert_same_play(&drifting, &plain);
    }

    #[test]
    fn glyphs_follow_last_active_device() {
        use crate::glyphs::{ActiveGlyphFamily, GlyphFamily};
        use bevy::input::mouse::AccumulatedMouseMotion;
        let mut app = client();
        app.init_resource::<AccumulatedMouseMotion>()
            .init_resource::<ButtonInput<MouseButton>>();
        let family = |app: &App| {
            let family = app.world().resource::<ActiveGlyphFamily>().active();
            assert_eq!(scaffold(app).glyph_family(), family);
            family
        };
        let xbox = plug(&mut app, "Xbox Wireless Controller");
        let sony = plug(&mut app, "DualSense Wireless Controller");
        let tap = |app: &mut App, id, button| {
            pad(app, id).digital_mut().press(button);
            pad_frame(app, id, 17);
            pad(app, id).digital_mut().release(button);
            pad_frame(app, id, 17);
        };
        pad_frame(&mut app, xbox, 17);
        assert_eq!(family(&app), GlyphFamily::KeyboardMouse);
        // South also presses Space. That must not pass for the keyboard.
        tap(&mut app, xbox, GamepadButton::South);
        assert_eq!(family(&app), GlyphFamily::Xbox);
        tap(&mut app, sony, GamepadButton::North);
        assert_eq!(family(&app), GlyphFamily::PlayStation);
        hold(&mut app, KeyCode::KeyW, 1);
        assert_eq!(family(&app), GlyphFamily::KeyboardMouse);
        // The stick has to stay out for two frames.
        push(&mut app, xbox, Vec2::new(0., 0.6));
        pad_frame(&mut app, xbox, 17);
        assert_eq!(family(&app), GlyphFamily::KeyboardMouse);
        pad_frame(&mut app, xbox, 17);
        assert_eq!(family(&app), GlyphFamily::Xbox);
        push(&mut app, xbox, Vec2::ZERO);
        // So does the mouse. One knock of the desk is not enough.
        app.insert_resource(AccumulatedMouseMotion {
            delta: Vec2::new(12., 5.),
        });
        frame(&mut app, 17);
        assert_eq!(family(&app), GlyphFamily::Xbox);
        frame(&mut app, 17);
        assert_eq!(family(&app), GlyphFamily::KeyboardMouse);
        app.insert_resource(AccumulatedMouseMotion::default());
        tap(&mut app, sony, GamepadButton::South);
        assert_eq!(family(&app), GlyphFamily::PlayStation);
        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .press(MouseButton::Left);
        frame(&mut app, 17);
        assert_eq!(family(&app), GlyphFamily::KeyboardMouse);
    }

    #[test]
    fn scaffold_advances_only_on_accepted_actions() {
        use crate::online::Snapshot;
        use crate::scaffold::ScaffoldTier::*;
        use KeyCode::*;
        let mut app = client();
        let fresh = OnboardingScaffold::new();
        wait_until_alone(&mut app);
        // Pressed, but refused, without effect or let go too early.
        for key in [KeyG, KeyU, KeyC, KeyE, KeyR, Space, KeyJ] {
            hold(&mut app, key, 1);
            assert_eq!(scaffold(&app), fresh, "{key:?}");
        }
        hold(&mut app, KeyF, 2);
        assert!(sim(&app).inventory(0).unwrap().items().is_empty());
        assert_eq!(scaffold(&app), fresh);
        // Finished work counts, though the first prompt still asks for a walk.
        hold(&mut app, KeyF, 5);
        assert_eq!(sim(&app).inventory(0).unwrap().items().len(), 1);
        assert_ne!(scaffold(&app), fresh);
        assert_eq!(scaffold(&app).tier(), Move);
        let elsewhere = handover(&app);
        hold(&mut app, KeyD, 1);
        assert_eq!(scaffold(&app).tier(), Interact);
        hold(&mut app, KeyA, 1);
        wait_for_visitor(&mut app);
        assert_eq!(scaffold(&app).tier(), Interact);
        hold(&mut app, KeyE, 1);
        assert_eq!(scaffold(&app).tier(), Socialize);
        hold(&mut app, KeyE, 1);
        assert_eq!(scaffold(&app).tier(), Complete);
        assert_replay(&app);

        // Connected play counts what the server confirms.
        let (mut app, mut server) = connect(elsewhere, "en-US");
        let mut play = |app: &mut App, key, frames| connected_hold(app, &mut server, key, frames);
        for key in [KeyG, KeyU, KeyC, Space] {
            play(&mut app, key, 6);
            assert_eq!(scaffold(&app), fresh, "{key:?}");
        }
        // This one passes the desktop and only the server refuses it.
        let id = app.world().resource::<Valley>().houses[0].resident.id;
        app.world_mut().resource_mut::<QueuedIntent>().0 = Some(RegionIntent::Gift(id, 9));
        play(&mut app, KeyR, 12);
        let owner = &app.world().resource::<Snapshot>().owner;
        assert!(owner.rejected.is_some());
        assert_eq!(scaffold(&app), fresh);
        play(&mut app, KeyF, 80);
        assert_ne!(scaffold(&app), fresh);
        assert_eq!(scaffold(&app).tier(), Move);
        play(&mut app, KeyD, 10);
        assert_eq!(scaffold(&app).tier(), Interact);
        play(&mut app, KeyA, 10);
        for _ in 0..2_000 {
            let world = app.world();
            let snapshot = world.resource::<Snapshot>();
            let near = snapshot.nearest(world.resource::<Valley>());
            if near.is_some_and(|(_, d, _)| d <= REACH_SQ_MM) {
                break;
            }
            play(&mut app, F24, 1);
        }
        assert_eq!(scaffold(&app).tier(), Interact);
        play(&mut app, KeyE, 12);
        assert_eq!(scaffold(&app).tier(), Socialize);
        play(&mut app, KeyE, 12);
        assert_eq!(scaffold(&app).tier(), Complete);
    }

    #[test]
    fn connected_gift_credit_follows_its_own_submission() {
        use crate::online::Snapshot;
        use KeyCode::*;
        // One tonic, carried to a visitor on the plaza.
        let mut solo = client();
        look_north(&mut solo);
        for (key, quarters) in [
            (KeyF, 5),
            (KeyA, 14),
            (KeyS, 11),
            (KeyF, 5),
            (KeyW, 11),
            (KeyD, 9),
            (KeyW, 2),
            (KeyR, 1),
            (KeyC, 8),
            (KeyS, 2),
            (KeyD, 5),
        ] {
            hold(&mut solo, key, quarters);
        }
        assert_eq!(newest_dose(sim(&solo).inventory(0).unwrap()), Some(0));
        wait_for_visitor(&mut solo);
        let (visitor, _) = solo.world().resource::<RegionJournal>().nearest().unwrap();
        let id = visitor.profile.id;
        let gift = |slot| RegionIntent::Gift(id, slot);
        let dose = RegionIntent::UseItem(0);
        // Slot 9 is empty, and so is slot 0 once the tonic is gone.
        for (name, actions, credited, refused) in [
            ("use, refused gift", [dose, gift(9)], false, true),
            (
                "use, refused gift of the same slot",
                [dose, gift(0)],
                false,
                true,
            ),
            ("refused gift, use", [gift(9), dose], false, true),
            ("gift, refused use", [gift(0), dose], true, true),
            (
                "gift, idle",
                [gift(0), RegionIntent::Move([0; 3])],
                true,
                false,
            ),
        ] {
            let (mut app, mut server) = connect(handover(&solo), "en-US");
            for _ in 0..20 {
                frame(&mut app, 17);
                server.update();
            }
            let before = scaffold(&app);
            // The second waits in `Controls`, so it goes out in the very frame
            // that brings the answer to the first.
            for action in actions {
                let mut queued = app.world_mut().resource_mut::<QueuedIntent>();
                assert_eq!(queued.0.replace(action), None, "{name}");
                frame(&mut app, 17);
            }
            assert_eq!(app.world().resource::<QueuedIntent>().0, None);
            assert!(app.world().resource::<Controls>().queued.is_some());
            for _ in 0..20 {
                server.update();
                frame(&mut app, 17);
            }
            let owner = &app.world().resource::<Snapshot>().owner;
            assert!(owner.inventory.items().is_empty(), "{name}");
            assert_eq!(owner.rejected.is_some(), refused, "{name}");
            let mut wanted = before;
            if credited {
                wanted.record_action(PlayerAction::Interacted);
                wanted.record_action(PlayerAction::Socialized);
                assert_ne!(wanted, before);
            }
            assert_eq!(scaffold(&app), wanted, "{name}");
        }
    }

    /// The tonic goes to an item use whose new pack is late. Then the gift is
    /// acknowledged and that pack arrives, both ahead of the gift's answer.
    #[test]
    fn a_delayed_gift_refusal_never_earns_credit() {
        use crate::online::{Snapshot, deliver};
        use KeyCode::*;
        // One spare material and one tonic, carried to a visitor.
        let mut solo = client();
        look_north(&mut solo);
        for (key, quarters) in [
            (KeyF, 5),
            (KeyF, 5),
            (KeyA, 14),
            (KeyS, 11),
            (KeyF, 5),
            (KeyW, 11),
            (KeyD, 9),
            (KeyW, 2),
            (KeyR, 1),
            (KeyC, 8),
            (KeyS, 2),
            (KeyD, 5),
        ] {
            hold(&mut solo, key, quarters);
        }
        let pack = sim(&solo).inventory(0).unwrap().clone();
        assert_eq!((pack.items().len(), newest_dose(&pack)), (2, Some(1)));
        wait_for_visitor(&mut solo);
        let (visitor, _) = solo.world().resource::<RegionJournal>().nearest().unwrap();
        let id = visitor.profile.id;
        // Slot 1 still shows the tonic on screen. On the server it is empty.
        for (slot, accepted) in [(1, false), (0, true)] {
            let (mut app, mut server) = connect(handover(&solo), "en-US");
            for _ in 0..20 {
                frame(&mut app, 17);
                server.update();
            }
            let before = scaffold(&app);
            let gift = RegionIntent::Gift(id, slot);
            for action in [RegionIntent::UseItem(1), gift] {
                app.world_mut().resource_mut::<QueuedIntent>().0 = Some(action);
                frame(&mut app, 17);
            }
            // The use ran. Show its acknowledgement and hold its pack back.
            let mut used = None;
            for _ in 0..20 {
                server.update();
                deliver(&mut app, |owner| {
                    if owner.inventory != pack {
                        used = Some(owner.inventory.clone());
                        owner.inventory = pack.clone();
                    }
                });
                if used.is_some() {
                    break;
                }
            }
            let used = used.expect("the server ran the item use");
            assert_eq!(used.items(), &pack.items()[..1]);
            frame(&mut app, 17);
            let owner = &app.world().resource::<Snapshot>().owner;
            assert_eq!((&owner.inventory, &owner.rejected), (&pack, &None));
            let sent = owner.seq.wrapping_add(1);
            assert_eq!(app.world().resource::<Controls>().last, Some(gift));
            // The gift's acknowledgement and the use's pack, but no answer.
            deliver(&mut app, |owner| {
                (owner.seq, owner.remaining) = (sent, 0);
                owner.inventory = used.clone();
            });
            frame(&mut app, 17);
            let owner = &app.world().resource::<Snapshot>().owner;
            assert_eq!((owner.seq, &owner.inventory), (sent, &used));
            assert_eq!(owner.rejected, None);
            assert_eq!(scaffold(&app), before, "slot {slot}, unanswered");
            // Now the server's own answer.
            for _ in 0..20 {
                server.update();
                frame(&mut app, 17);
            }
            let owner = &app.world().resource::<Snapshot>().owner;
            let refused = owner.rejected.as_ref().map(|r| r.seq);
            assert_eq!(refused, (!accepted).then_some(sent));
            assert_eq!(owner.inventory.items().is_empty(), accepted);
            let mut wanted = before;
            if accepted {
                wanted.record_action(PlayerAction::Interacted);
                wanted.record_action(PlayerAction::Socialized);
                assert_ne!(wanted, before);
            }
            assert_eq!(scaffold(&app), wanted, "slot {slot}, answered");
        }
    }

    #[test]
    fn a_gift_waits_for_its_own_answer() {
        use elnath_net::Rejection;
        let refusal = |seq| {
            Some(Rejection {
                seq,
                tick: 0,
                reason: "no".into(),
            })
        };
        let mut sent = network_snapshot().owner;
        for kind in [ItemKind::Clay, ItemKind::Reed, ItemKind::Clay] {
            sent.inventory.add(Item::raw(kind)).unwrap();
        }
        // Submission numbers wrap.
        let seq = u32::MAX;
        sent.seq = seq - 1;
        // An older refusal says nothing about it.
        sent.rejected = refusal(seq - 1);
        let gift = || {
            let mut spending = Spending::default();
            spending.submitted(seq, RegionIntent::Gift(elnath_core::NpcId::Potter, 0));
            spending
        };
        // Acknowledged ahead of its answer, then refused.
        let mut acked = sent.clone();
        acked.seq = seq;
        let mut refused = acked.clone();
        refused.rejected = refusal(seq);
        let mut spending = gift();
        assert!(!spending.settle(&sent, &acked));
        assert_eq!(spending.spends.len(), 1);
        assert!(!spending.settle(&acked, &refused));
        assert!(spending.is_empty());
        // Accepted, with the answer after the next acknowledgement.
        acked.seq = seq.wrapping_add(1);
        let mut gone = acked.clone();
        gone.inventory.take(0).unwrap();
        let mut spending = gift();
        assert!(!spending.settle(&sent, &acked));
        assert!(spending.settle(&acked, &gone));
        assert!(!spending.settle(&acked, &gone), "credit is given once");
        // Not acknowledged, or still running.
        let mut early = gone.clone();
        early.seq = seq - 1;
        assert!(!gift().settle(&sent, &early));
        (early.seq, early.remaining) = (seq, 1);
        assert!(!gift().settle(&sent, &early));
        // An item is gone, and the use after the gift was refused. Only the
        // gift can have taken it.
        gone.rejected = refusal(seq.wrapping_add(1));
        let mut spending = gift();
        spending.submitted(seq.wrapping_add(1), RegionIntent::UseItem(0));
        assert!(spending.settle(&sent, &gone));
        assert!(spending.is_empty());
    }

    /// Every run of four actions, with every choice of which answers are late.
    #[test]
    fn no_order_of_late_answers_credits_a_refused_gift() {
        use elnath_net::Rejection;
        #[derive(Clone, Copy, Debug)]
        enum Act {
            Use,
            BadUse,
            Gift,
            FilledOrder,
            BadGift,
            Gather,
            Craft,
        }
        use Act::*;
        const ACTS: [Act; 7] = [Use, BadUse, Gift, FilledOrder, BadGift, Gather, Craft];
        const LENGTH: u32 = 4;
        let mut start = network_snapshot().owner;
        start.seq = u32::MAX - 1;
        for kind in [ItemKind::Clay, ItemKind::Reed, ItemKind::Ore] {
            start.inventory.add(Item::raw(kind)).unwrap();
        }
        let id = elnath_core::NpcId::Potter;
        for run in 0..ACTS.len().pow(LENGTH) {
            let acts = [0, 1, 2, 3].map(|i| ACTS[run / ACTS.len().pow(i) % ACTS.len()]);
            for late in 0..1 << LENGTH {
                let mut server = start.clone();
                let mut client = start.clone();
                let mut spending = Spending::default();
                let (mut given, mut credited) = (0, 0);
                for (i, act) in acts.into_iter().enumerate() {
                    server.seq = server.seq.wrapping_add(1);
                    let intent = match act {
                        Use | BadUse => RegionIntent::UseItem(0),
                        Gift | FilledOrder | BadGift => RegionIntent::Gift(id, 0),
                        Gather => RegionIntent::Gather,
                        Craft => RegionIntent::Craft(ItemKind::Pot),
                    };
                    spending.submitted(server.seq, intent);
                    let pack = &mut server.inventory;
                    let done = match act {
                        // The newest item, so a fresh craft can go unseen.
                        Use | Gift | FilledOrder => {
                            pack.take(pack.items().len().wrapping_sub(1)).is_some()
                        }
                        BadUse | BadGift => false,
                        Gather => pack.add(Item::raw(ItemKind::Clay)).is_ok(),
                        Craft => pack.craft(ItemKind::Pot, 1, i as u64, 0).is_ok(),
                    };
                    match act {
                        Gather if done => server.skills.practise(Skill::Foraging),
                        FilledOrder | Craft if done => server.skills.practise(Skill::Pottery),
                        _ => {}
                    }
                    given += usize::from(done && matches!(act, Gift | FilledOrder));
                    if !done {
                        server.rejected = Some(Rejection {
                            seq: server.seq,
                            tick: i as u64,
                            reason: "no".into(),
                        });
                    }
                    // The acknowledgement always arrives. The rest may be late.
                    let mut acked = client.clone();
                    acked.seq = server.seq;
                    assert!(!spending.settle(&client, &acked), "{acts:?} {late:b}");
                    client = acked;
                    if late & (1 << i) == 0 {
                        credited += usize::from(spending.settle(&client, &server));
                        client = server.clone();
                        assert!(credited <= given, "{acts:?} {late:b}");
                    }
                    // Nothing late, so every accepted gift counts at once.
                    if late == 0 {
                        assert_eq!(credited, given, "{acts:?}");
                    }
                }
                credited += usize::from(spending.settle(&client, &server));
                assert!(credited <= given, "{acts:?} {late:b}");
            }
        }
    }

    #[test]
    fn scaffold_leaves_replay_unchanged() {
        use KeyCode::*;
        let mut guided = client();
        let mut plain = client();
        plain
            .world_mut()
            .resource_mut::<OnboardingScaffold>()
            .dismiss();
        for app in [&mut guided, &mut plain] {
            hold(app, KeyG, 1);
            hold(app, KeyF, 5);
            hold(app, KeyD, 1);
            hold(app, KeyA, 1);
            wait_for_visitor(app);
            hold(app, KeyE, 1);
            hold(app, KeyE, 1);
        }
        assert!(scaffold(&guided).is_complete());
        assert_same_play(&guided, &plain);
    }

    #[test]
    fn queued_intent_reaches_solo_and_online_once() {
        use crate::online::Snapshot;
        const DODGE: RegionIntent = RegionIntent::Dodge([1000, 0]);
        const JUMP: RegionIntent = RegionIntent::Move([0, 1, 0]);
        let queue = |app: &mut App, intent| {
            let mut queued = app.world_mut().resource_mut::<QueuedIntent>();
            assert_eq!(queued.0.replace(intent), None);
        };
        let mut app = client();
        let count = |app: &App, wanted| {
            let journal = app.world().resource::<RegionJournal>();
            journal
                .changes
                .iter()
                .filter(|(_, intent)| *intent == wanted)
                .count()
        };
        queue(&mut app, DODGE);
        for _ in 0..60 {
            frame(&mut app, 17);
        }
        assert_eq!(count(&app, DODGE), 1);
        // The second waits its turn, and an equal one is not merged with it.
        queue(&mut app, JUMP);
        frame(&mut app, 0);
        queue(&mut app, JUMP);
        for _ in 0..60 {
            frame(&mut app, 17);
        }
        assert_eq!(count(&app, JUMP), 2);
        // A slot the pack does not have is refused, not a panic.
        queue(&mut app, RegionIntent::UseItem(9));
        frame(&mut app, 34);
        assert_eq!(count(&app, RegionIntent::UseItem(9)), 0);
        assert_eq!(app.world().resource::<QueuedIntent>().0, None);
        assert_replay(&app);

        let atlas = Atlas::new(REGION.seed, 1, elnath_worldgen::generate).unwrap();
        let (mut app, mut server) = connect(atlas, "en-US");
        let seq = |app: &App| app.world().resource::<Snapshot>().owner.seq;
        // The server's own count of accepted dodges is the stamina they cost.
        let mut settle = |app: &mut App, frames| {
            let mut dodges = 0;
            let mut dodging = false;
            for _ in 0..frames {
                frame(app, 17);
                server.update();
                let zone = server.world().resource::<elnath_net::ZoneServer>();
                let now = zone.sim(0).unwrap().dodge(0).is_some();
                dodges += usize::from(now && !dodging);
                dodging = now;
            }
            dodges
        };
        settle(&mut app, 10);
        let before = seq(&app);
        queue(&mut app, DODGE);
        assert_eq!(settle(&mut app, 90), 1);
        // The dodge and the idle step after it.
        assert_eq!(seq(&app), before + 2);
        queue(&mut app, JUMP);
        frame(&mut app, 0);
        queue(&mut app, JUMP);
        assert_eq!(settle(&mut app, 60), 0);
        assert_eq!(seq(&app), before + 6);
        assert_eq!(app.world().resource::<Snapshot>().owner.rejected, None);
    }

    /// A gift view whose session, region and owner never change.
    fn gift_view(day: u64, id: NpcId, request: Request, pack: &Inventory) -> GiftView {
        GiftView {
            session: None,
            region: REGION,
            owner: 0,
            day,
            target: Some(GiftTarget {
                slot: 0,
                id,
                role: Background::HillFarmer,
                request,
            }),
            gift: newest_gift(pack),
        }
    }

    fn pack_of(items: &[Item]) -> Inventory {
        let mut pack = Inventory::default();
        for &item in items {
            pack.add(item).unwrap();
        }
        pack
    }

    /// Nine packs that cover raw, own, traded and low quality items.
    fn gift_packs() -> [Inventory; 9] {
        use ItemKind::*;
        let raw = Item::raw(Reed);
        let tonic = Item::crafted(HerbalTonic, Maker::Actor(0), 10, 0, 0);
        let ration = Item::crafted(WayfarerRation, Maker::Actor(1), 11, 0, 0);
        let pot = Item::crafted(Pot, Maker::Actor(1), 9, 2, 0);
        let resident = Maker::Resident(elnath_core::LotId {
            region: REGION,
            slot: 2,
        });
        let bought = Item::crafted(Pot, resident, 4, 2, 0);
        let low = Item::crafted(Pot, Maker::Actor(0), 8, 1, 0);
        [
            &[][..],
            &[raw],
            &[tonic],
            &[ration],
            &[tonic, ration, raw],
            &[ration, tonic, raw],
            &[pot],
            &[low],
            &[pot, bought, raw],
        ]
        .map(pack_of)
    }

    fn requests() -> [Request; 6] {
        use Background::*;
        let order = |role, shortage| Request::Open(Commission::daily(role, 0, shortage));
        [
            order(HillFarmer, true),
            order(HillFarmer, false),
            order(RiverPotter, false),
            order(TravellingSmith, false),
            Request::Closed,
            Request::Unknown,
        ]
    }

    #[test]
    fn farmer_choice_grid() {
        use Background::*;
        use ItemKind::*;
        assert_eq!(recipe_choice(HillFarmer, 0), Some([2, 1]));
        for (role, day) in [
            (HillFarmer, 1),
            (TravellingSmith, 0),
            (TravellingSmith, 1),
            (RiverPotter, 0),
            (RiverPotter, 1),
        ] {
            assert_eq!(recipe_choice(role, day), None, "{role:?} {day}");
        }
        // The hint names reed and clay only, so both recipes must use no more.
        for kind in [HerbalTonic, WayfarerRation] {
            let inputs = kind.recipe().unwrap().inputs;
            assert!(inputs.iter().all(|i| matches!(i, Reed | Clay)));
        }
        let covers = |held: [usize; 2], kind: ItemKind| {
            let inputs = kind.recipe().unwrap().inputs;
            [Reed, Clay]
                .iter()
                .zip(held)
                .all(|(m, held)| inputs.iter().filter(|i| *i == m).count() <= held)
        };
        let mut split = [0; 4];
        let [
            mut decisions,
            mut shown,
            mut ready,
            mut no_room,
            mut feasible,
        ] = [0; 5];
        let slots = elnath_core::INVENTORY_SLOTS;
        for held in (0..=slots).flat_map(|r| (0..=slots - r).map(move |c| [r, c])) {
            let can = [covers(held, HerbalTonic), covers(held, WayfarerRation)];
            split[match can {
                [true, true] => 0,
                [true, false] => 1,
                [false, true] => 2,
                [false, false] => 3,
            }] += 1;
            for (day, shortage, done) in [0, 1]
                .into_iter()
                .flat_map(|day| [false, true].map(|shortage| (day, shortage)))
                .flat_map(|(day, shortage)| [false, true].map(|done| (day, shortage, done)))
            {
                decisions += 1;
                let order =
                    |shortage| (!done).then(|| Commission::daily(HillFarmer, day, shortage));
                let flips = order(shortage) != order(!shortage);
                let keep = recipe_choice(HillFarmer, day).filter(|_| !done);
                assert_eq!(keep.is_some(), flips);
                let Some(keep) = keep else { continue };
                shown += 1;
                feasible += can.iter().filter(|&&can| can).count();
                let need = still_needed(keep, held);
                assert_eq!(need == [0, 0], can == [true, true], "{held:?}");
                ready += usize::from(need == [0, 0]);
                no_room += usize::from(held.iter().chain(&need).sum::<usize>() > slots);
            }
        }
        assert_eq!(split, [105, 15, 15, 18]);
        assert_eq!(
            [decisions, shown, ready, no_room, feasible],
            [1224, 306, 210, 8, 480]
        );
        // A shortage starting or ending swaps which gift fits, and nothing
        // else. The next day asks for a tonic either way.
        let packs = gift_packs();
        let status = |day, shortage, pack| {
            let order = Request::Open(Commission::daily(HillFarmer, day, shortage));
            gift_view(day, NpcId::Potter, order, pack).status()
        };
        let [_, _, tonic, ration, ..] = &packs;
        use GiftStatus::*;
        for (day, shortage, tonic_status, ration_status) in [
            (0, true, Fits, Mismatch),
            (0, false, Mismatch, Fits),
            (0, true, Fits, Mismatch),
            (1, false, Fits, Mismatch),
            (1, true, Fits, Mismatch),
        ] {
            assert_eq!(status(day, shortage, tonic), tonic_status);
            assert_eq!(status(day, shortage, ration), ration_status);
        }
    }

    #[test]
    fn gift_uses_last_stamped_slot() {
        use GiftStatus::*;
        let mut counts = [0; 4];
        for pack in &gift_packs() {
            for request in requests() {
                let view = gift_view(0, NpcId::Potter, request, pack);
                assert_eq!(view.gift.map(|(slot, _)| slot), newest_craft(pack));
                counts[match view.status() {
                    NoCraft => 0,
                    Fits => 1,
                    Closed | Mismatch => 2,
                    Unknown => 3,
                    NoTarget => unreachable!(),
                }] += 1;
                let alone = GiftView {
                    target: None,
                    ..view
                };
                assert_eq!(alone.status(), NoTarget);
            }
        }
        assert_eq!(counts, [12, 5, 30, 7]);
        // The older pot fits, but G gives the newer one a resident made.
        let packs = gift_packs();
        let [.., mixed] = &packs;
        let view = gift_view(0, NpcId::Potter, requests()[2], mixed);
        assert_eq!(view.gift, Some((1, mixed.items()[1])));
        assert_eq!(view.status(), Mismatch);
        assert!(Commission::daily(Background::RiverPotter, 0, false).accepts(mixed.items()[0]));
    }

    #[test]
    fn gift_edge_checks_displayed_item() {
        let bundle = elnath_worldgen::generate(REGION).unwrap();
        let valley = Valley::new(&bundle.region);
        let other = NpcId::Resident(elnath_core::LotId {
            region: REGION,
            slot: 1,
        });
        let act = |controls: &mut Controls, pack: &Inventory, view: GiftView, near: bool| {
            let id = view.target.unwrap().id;
            let state = InputState {
                at: PositionMm([0; 3]),
                pack,
                nearby: near.then_some((id, RegionIntent::Greet(id))),
                offer: view,
                settling: false,
            };
            controls.intent(state, &valley)
        };
        let press = |seen| Controls {
            gift: true,
            gift_seen: seen,
            ..default()
        };
        let packs = gift_packs();
        let mut states = vec![];
        for day in [0, 1] {
            for id in [NpcId::Potter, other] {
                for request in requests() {
                    for pack in &packs {
                        states.push((gift_view(day, id, request, pack), pack));
                    }
                }
            }
        }
        let (mut given, mut held) = (0, 0);
        for (old, _) in &states {
            for (new, pack) in &states {
                let mut controls = press(Some(*old));
                match act(&mut controls, pack, *new, true) {
                    Ok(RegionIntent::Gift(id, slot)) => {
                        assert_eq!(old, new);
                        assert_eq!(
                            (id, Some(slot)),
                            (new.target.unwrap().id, newest_craft(pack))
                        );
                        given += 1;
                    }
                    result => {
                        assert!(result.is_err(), "{result:?}");
                        held += 1;
                    }
                }
                // Either way the press is spent.
                assert!(!controls.gift && controls.gift_seen.is_none());
            }
        }
        assert_eq!((given, held), (140, 46_516));
        for (view, pack) in &states {
            // No press, or one made before the row showed anything.
            let idle = act(&mut Controls::default(), pack, *view, true);
            assert_eq!(idle, Ok(RegionIntent::Move([0; 3])));
            assert!(act(&mut press(None), pack, *view, true).is_err());
        }

        let own = |maker, purity| {
            let mut item = Item::crafted(ItemKind::HerbalTonic, Maker::Actor(maker), 10, 0, 0);
            item.purity = purity;
            item
        };
        let purity = own(0, 0).purity;
        let mine = pack_of(&[own(0, purity)]);
        let order = requests()[0];
        let shown = gift_view(0, NpcId::Potter, order, &mine);
        for (pack, day, request) in [
            // Another maker, another purity, and the same item one slot on.
            (pack_of(&[own(1, purity)]), 0, order),
            (pack_of(&[own(0, purity.wrapping_add(1))]), 0, order),
            (
                pack_of(&[Item::raw(ItemKind::Reed), own(0, purity)]),
                0,
                order,
            ),
            // Midnight, a shortage ending and someone else filling the order.
            (mine.clone(), 1, order),
            (mine.clone(), 0, requests()[1]),
            (mine.clone(), 0, Request::Closed),
        ] {
            let now = gift_view(day, NpcId::Potter, request, &pack);
            let mut controls = press(Some(shown));
            assert_eq!(act(&mut controls, &pack, now, true), Err(GIFT_CHANGED));
            // Nothing follows by itself. The next press sees the new row.
            let idle = act(&mut controls, &pack, now, true);
            assert_eq!(idle, Ok(RegionIntent::Move([0; 3])));
            let again = act(&mut press(Some(now)), &pack, now, true);
            assert!(matches!(again, Ok(RegionIntent::Gift(..))), "{again:?}");
        }
        let unknown = gift_view(0, NpcId::Potter, Request::Unknown, &mine);
        let result = act(&mut press(Some(unknown)), &mine, unknown, true);
        assert_eq!(result, Err(GIFT_UNKNOWN));
        // The row reads out an order at 8 m, but giving needs 2 m.
        let result = act(&mut press(Some(shown)), &mine, shown, false);
        assert_eq!(result, Err("Move within 2 m of a resident"));
        let empty = Inventory::default();
        let none = gift_view(0, NpcId::Potter, order, &empty);
        let result = act(&mut press(Some(shown)), &empty, none, true);
        assert_eq!(result, Err("Craft an item first"));
        // A queued action goes first. The press keeps what it saw.
        let mut controls = press(Some(shown));
        controls.queued = Some(RegionIntent::Gather);
        let first = act(&mut controls, &mine, shown, true);
        assert_eq!(first, Ok(RegionIntent::Gather));
        let then = act(&mut controls, &mine, shown, true);
        assert_eq!(then, Ok(RegionIntent::Gift(NpcId::Potter, 0)));
    }

    /// Gathers, crafts one tonic and carries it to a visitor.
    fn tonic_at_the_plaza() -> App {
        use KeyCode::*;
        let mut app = client();
        look_north(&mut app);
        for (key, quarters) in [
            (KeyF, 5),
            (KeyA, 14),
            (KeyS, 11),
            (KeyF, 5),
            (KeyW, 11),
            (KeyD, 9),
            (KeyW, 2),
            (KeyR, 1),
            (KeyC, 8),
            (KeyS, 2),
            (KeyD, 5),
        ] {
            hold(&mut app, key, quarters);
        }
        wait_for_visitor(&mut app);
        let pack = sim(&app).inventory(0).unwrap();
        assert_eq!(pack.items().len(), 1);
        assert_eq!(pack.items()[0].kind, ItemKind::HerbalTonic);
        app
    }

    fn release(app: &mut App, key: KeyCode) {
        let mut keys = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
        keys.release(key);
        keys.clear();
    }

    /// The row's item with another maker, which reads the same on screen.
    fn swap_shown_maker(app: &mut App) {
        let mut controls = app.world_mut().resource_mut::<Controls>();
        let shown = controls.gift_shown.as_mut().expect("the row is shown");
        let (_, item) = shown.gift.as_mut().expect("the row names an item");
        item.provenance.as_mut().unwrap().maker_id = Maker::Actor(7);
    }

    #[test]
    fn a_stale_press_is_spent_and_the_next_one_gives_in_solo_play() {
        let mut app = tonic_at_the_plaza();
        let mut plain = tonic_at_the_plaza();
        let gifts = |app: &App| {
            let journal = app.world().resource::<RegionJournal>();
            let gift = |entry: &&(u64, RegionIntent)| matches!(entry.1, RegionIntent::Gift(..));
            journal.changes.iter().filter(gift).count()
        };
        swap_shown_maker(&mut app);
        press(&mut app, KeyCode::KeyG);
        // One frame without a tick, then the refusal. Holding G adds nothing.
        for ms in [1, 34, 17, 17, 17, 17] {
            frame(&mut app, ms);
            frame(&mut plain, ms);
        }
        assert_eq!(gifts(&app), 0);
        assert!(lines(&mut app).contains(GIFT_CHANGED));
        assert_eq!(sim(&app).inventory(0).unwrap().items().len(), 1);
        release(&mut app, KeyCode::KeyG);
        let (npc, _) = app.world().resource::<RegionJournal>().nearest().unwrap();
        let gift = RegionIntent::Gift(npc.profile.id, 0);
        press(&mut app, KeyCode::KeyG);
        plain.world_mut().resource_mut::<QueuedIntent>().0 = Some(gift);
        for ms in [34, 17, 17, 100] {
            frame(&mut app, ms);
            frame(&mut plain, ms);
        }
        assert_eq!(gifts(&app), 1);
        assert!(sim(&app).inventory(0).unwrap().items().is_empty());
        assert_same_play(&app, &plain);
    }

    #[test]
    fn owner_gap_does_not_spend() {
        use crate::online::deliver;
        const G: KeyCode = KeyCode::KeyG;
        let solo = tonic_at_the_plaza();
        let (mut app, mut server) = connect(handover(&solo), "en-US");
        let play = |app: &mut App, server: &mut App, frames| {
            for _ in 0..frames {
                frame(app, 17);
                server.update();
            }
        };
        let held = |server: &App| {
            let zone = server.world().resource::<elnath_net::ZoneServer>();
            zone.sim(0).unwrap().inventory(0).unwrap().items().len()
        };
        play(&mut app, &mut server, 20);
        let region = app.world().resource::<crate::online::Snapshot>().region;

        // A press during a gap, and one still waiting when the gap starts.
        for waiting in [false, true] {
            if waiting {
                let mut controls = app.world_mut().resource_mut::<Controls>();
                controls.gift = true;
                controls.gift_seen = controls.gift_shown;
                assert!(controls.gift_seen.is_some());
            }
            deliver(&mut app, |owner| owner.region = None);
            if !waiting {
                frame(&mut app, 17);
                assert!(lines(&mut app).contains("order unknown"));
                press(&mut app, G);
            }
            frame(&mut app, 17);
            let controls = app.world().resource::<Controls>();
            assert!(!controls.view_usable() && !controls.gift);
            // The player learns why G did nothing.
            assert!(lines(&mut app).contains(GIFT_UNKNOWN), "waiting {waiting}");
            release(&mut app, G);
            deliver(&mut app, |owner| owner.region = Some(region));
            play(&mut app, &mut server, 30);
            assert!(app.world().resource::<Controls>().view_usable());
            assert_eq!(held(&server), 1, "waiting {waiting}");
        }

        // The pack changed in the same frame as the press.
        swap_shown_maker(&mut app);
        press(&mut app, G);
        play(&mut app, &mut server, 30);
        assert!(lines(&mut app).contains(GIFT_CHANGED));
        assert_eq!(held(&server), 1, "a held key gives nothing later");
        release(&mut app, G);
        press(&mut app, G);
        play(&mut app, &mut server, 30);
        assert_eq!(held(&server), 0);
        let owner = &app.world().resource::<crate::online::Snapshot>().owner;
        assert_eq!(owner.rejected, None);
    }

    /// A connected view beside a farmer who has sent today's order.
    fn beside_a_farmer() -> (crate::online::Snapshot, Valley, usize) {
        let mut snapshot = network_snapshot();
        let bundle = elnath_worldgen::generate(snapshot.region).unwrap();
        let valley = Valley::new(&bundle.region);
        let farmer = |h: &elnath_core::Building| h.resident.background == Background::HillFarmer;
        let slot = valley.houses.iter().position(farmer).expect("a farmer");
        let day = snapshot.clock().day;
        snapshot.owner.commissions = (valley.houses.iter())
            .map(|h| Some(Commission::daily(h.resident.background, day, false)))
            .collect();
        let who = elnath_net::Who::Resident(slot as u16);
        snapshot.poses.insert(who, snapshot.me);
        let tonic = Item::crafted(ItemKind::HerbalTonic, Maker::Actor(0), 10, 0, 0);
        snapshot.owner.inventory.add(tonic).unwrap();
        (snapshot, valley, slot)
    }

    #[test]
    fn a_missing_or_contradictory_order_is_unknown_not_filled() {
        let (snapshot, valley, slot) = beside_a_farmer();
        let view = |snapshot: &crate::online::Snapshot, usable| {
            snapshot.offer(&valley, snapshot.nearest(&valley), usable)
        };
        let status = |change: &dyn Fn(&mut crate::online::Snapshot)| {
            let mut next = snapshot.clone();
            change(&mut next);
            view(&next, true).status()
        };
        let now = view(&snapshot, true);
        assert_eq!(now.target.unwrap().slot, slot);
        assert_eq!(now.day, 0);
        assert_eq!(now.status(), GiftStatus::Mismatch);
        assert_eq!(view(&snapshot, false).status(), GiftStatus::Unknown);
        assert_eq!(
            status(&|s| s.owner.commissions[slot] = None),
            GiftStatus::Closed
        );
        assert_eq!(
            status(&|s| s.owner.commissions.truncate(slot)),
            GiftStatus::Unknown
        );
        // Nobody asks for this quality on any day.
        assert_eq!(
            status(&|s| s.owner.commissions[slot].as_mut().unwrap().minimum_quality += 1),
            GiftStatus::Unknown
        );
        // The clock has passed midnight, but the order is still the even day's.
        let mut late = snapshot.clone();
        while late.clock().day == 0 {
            late.tick += 60 * u64::from(TICKS_PER_SECOND);
        }
        assert_eq!(view(&late, true).status(), GiftStatus::Unknown);
        // Same place, same order, same item, another world.
        let mut moved = snapshot.clone();
        moved.owner.world_id = WorldInstanceId::from_bytes([9; 16]);
        let moved = view(&moved, true);
        assert_eq!(moved.agrees(Some(now)), Err(GIFT_CHANGED));
        assert_eq!(moved.agrees(Some(moved)), Ok(()));
        // The scene is still the last region's.
        let mut crossed = snapshot.clone();
        crossed.region.x += 1;
        assert_eq!(view(&crossed, true).status(), GiftStatus::Unknown);
    }

    #[test]
    fn order_and_gift_rows_change_without_allocating_or_rewriting() {
        #[derive(Resource, Default)]
        struct Meter(u64, u64);
        let (snapshot, valley, slot) = beside_a_farmer();
        let mut world = World::new();
        world.insert_resource(snapshot);
        world.insert_resource(valley);
        world.insert_resource(Speech::new("en-US"));
        world.init_resource::<hud::Feedback>();
        world.init_resource::<Controls>();
        world.init_resource::<Assets<Image>>();
        world.init_resource::<Meter>();
        let mut startup = Schedule::default();
        startup.add_systems(hud::spawn);
        startup.run(&mut world);
        let mut update = Schedule::default();
        update.set_executor(bevy::ecs::schedule::SingleThreadedExecutor::new());
        update.add_systems(
            (
                |mut meter: ResMut<Meter>| meter.0 = crate::heap::count(),
                hud::refresh,
                |mut meter: ResMut<Meter>| meter.1 = crate::heap::count() - meter.0,
            )
                .chain(),
        );
        let mut run = |world: &mut World| {
            update.run(world);
            world.resource::<Meter>().1
        };
        let rows = |world: &mut World| {
            let mut rows = [const { None }; 2];
            for (field, text) in world.query::<(&hud::Field, Ref<Text>)>().iter(world) {
                let row = match field {
                    hud::Field::Order => &mut rows[0],
                    hud::Field::Gift => &mut rows[1],
                    _ => continue,
                };
                *row = Some((text.0.clone(), text.last_changed()));
            }
            rows.map(Option::unwrap)
        };
        let order = |world: &mut World, order| {
            world
                .resource_mut::<crate::online::Snapshot>()
                .owner
                .commissions[slot] = order;
        };
        run(&mut world);
        run(&mut world);
        let first = rows(&mut world);
        assert_eq!(first[0].0, "Ration Q30+ | Keep 2R 1C | Need 2R 1C");
        assert_eq!(first[1].0, "Gift Tonic / order mismatch / 2 m");
        for _ in 0..60 {
            assert_eq!(run(&mut world), 0);
        }
        assert_eq!(rows(&mut world), first);

        // A swapped maker reads the same, but the next press must know it.
        let mut snapshot = world.resource_mut::<crate::online::Snapshot>();
        let tonic = Item::crafted(ItemKind::HerbalTonic, Maker::Actor(3), 10, 0, 0);
        snapshot.owner.inventory = pack_of(&[tonic]);
        assert_eq!(run(&mut world), 0);
        assert_eq!(rows(&mut world), first);
        let shown = world.resource::<Controls>().gift_shown.unwrap();
        assert_eq!(shown.gift, Some((0, tonic)));

        // A shortage, then someone fills the order.
        let shortage = Commission::daily(Background::HillFarmer, 0, true);
        for (next, texts) in [
            (
                Some(shortage),
                [
                    "Tonic Q30+ | Keep 2R 1C | Need 2R 1C",
                    "Gift Tonic / fits shown order / 2 m",
                ],
            ),
            (
                None,
                ["Order filled today", "Gift Tonic / order filled / 2 m"],
            ),
        ] {
            order(&mut world, next);
            assert_eq!(run(&mut world), 0);
            assert_eq!(rows(&mut world).map(|(text, _)| text), texts);
        }
        let lost = world.resource_mut::<Controls>().set_view_usable(false);
        assert_eq!(lost, Ok(()), "no press was waiting");
        assert_eq!(run(&mut world), 0);
        let texts = rows(&mut world).map(|(text, _)| text);
        assert_eq!(texts, ["Order unknown", "Gift Tonic / order unknown / 2 m"]);
    }

    #[test]
    fn craft_audio_follows_each_resolved_step_solo_and_connected() {
        use crate::sound::Feedback::{self, CraftFailure, CraftStart, CraftWork};
        for connected in [false, true] {
            let (journal, _) = super::panels::craft::tests::forge_journal(false);
            let (mut app, mut server) = if connected {
                let (app, server) = connect(journal.atlas, "en-US");
                (app, Some(server))
            } else {
                (client_from(journal.atlas), None)
            };
            for (step, expected) in [
                (CraftStep::Work, CraftFailure),
                (CraftStep::Start, CraftStart),
                (CraftStep::Work, CraftWork),
            ] {
                app.world_mut().resource_mut::<QueuedIntent>().0 =
                    Some(RegionIntent::CraftAction {
                        recipe: elnath_core::RECIPE_BLADE,
                        step,
                        option: elnath_core::craft_session::StepOption::None,
                        catalyst: elnath_core::craft_session::Catalyst::None,
                    });
                let mut heard = Vec::new();
                for _ in 0..15 {
                    frame(&mut app, 17);
                    if let Some(server) = &mut server {
                        server.update();
                    }
                    heard.extend(
                        app.world_mut()
                            .resource_mut::<Messages<Feedback>>()
                            .drain()
                            .filter(|f| matches!(f, CraftFailure | CraftStart | CraftWork)),
                    );
                }
                assert_eq!(heard, [expected], "connected={connected}, {step:?}");
            }
        }
    }

    #[test]
    fn rejected_craft_waits_for_ordered_result_after_tick_ack() {
        use crate::sound::Feedback::{self, CraftFailure, CraftWork};
        let (journal, _) = super::panels::craft::tests::forge_journal(false);
        let (mut app, mut server) = connect(journal.atlas, "en-US");
        app.world_mut().resource_mut::<QueuedIntent>().0 = Some(craft_step(CraftStep::Work));
        frame(&mut app, 17);
        // No server tick yet. A work step without a session will be rejected.
        crate::online::deliver(&mut app, |owner| {
            owner.seq = owner.seq.wrapping_add(1);
            owner.remaining = 0;
            owner.rejected = None;
        });
        let cues = |app: &mut App| {
            app.world_mut()
                .resource_mut::<Messages<Feedback>>()
                .drain()
                .filter(|f| matches!(f, CraftFailure | CraftWork))
                .collect::<Vec<_>>()
        };
        frame(&mut app, 17);
        assert!(cues(&mut app).is_empty());
        let mut heard = Vec::new();
        for _ in 0..15 {
            server.update();
            frame(&mut app, 17);
            heard.extend(cues(&mut app));
        }
        assert_eq!(heard, [CraftFailure]);
    }

    fn craft_step(step: CraftStep) -> RegionIntent {
        RegionIntent::CraftAction {
            recipe: elnath_core::RECIPE_POT,
            step,
            option: elnath_core::craft_session::StepOption::None,
            catalyst: elnath_core::craft_session::Catalyst::None,
        }
    }

    /// The pack still shows a blade that the server has replaced with a pot.
    #[test]
    fn only_a_pack_from_after_the_answer_frees_g() {
        let mut old = network_snapshot().owner;
        old.seq = u32::MAX - 1;
        let made = |kind, tick| Item::crafted(kind, Maker::Actor(old.slot.into()), tick, 0, 0);
        old.inventory = pack_of(&[made(ItemKind::Blade, 1)]);
        // Submission numbers wrap.
        for intent in [
            RegionIntent::UseItem(0),
            RegionIntent::Craft(ItemKind::Pot),
            craft_step(CraftStep::Finish),
        ] {
            let mut spending = Spending::default();
            spending.submitted(u32::MAX, intent);
            spending.submitted(0, intent);
            let mut acked = old.clone();
            acked.seq = 0;
            assert!(!spending.settle(&old, &acked));
            // Well past 5 seconds of steps with nothing but acknowledgements.
            // What is confirmed is older than either submission.
            for settled in [None, Some(u32::MAX - 1)] {
                for _ in 0..10 * TICKS_PER_SECOND {
                    assert!(!spending.settle(&acked, &acked));
                    spending.confirm(settled);
                    assert_eq!(spending.spends.len() + spending.crafts.len(), 2);
                }
            }
            // Confirming the first says nothing about the second.
            spending.confirm(Some(u32::MAX));
            assert_eq!(spending.spends.len() + spending.crafts.len(), 1);
            let mut synced = acked.clone();
            synced.inventory = pack_of(&[made(ItemKind::Pot, 2)]);
            assert!(!spending.settle(&acked, &synced));
            spending.confirm(Some(0));
            assert!(spending.is_empty(), "{intent:?}");
            assert_eq!(
                newest_gift(&synced.inventory).unwrap().1.kind,
                ItemKind::Pot
            );
        }
    }

    #[test]
    fn another_seat_or_world_forgets_open_spends() {
        let old = network_snapshot().owner;
        let mut seat = old.clone();
        seat.slot += 1;
        let mut world = old.clone();
        world.world_id = elnath_net::WorldInstanceId::from_bytes([7; 16]);
        assert_ne!(world.world_id, old.world_id);
        for (new, kept) in [(&old, 2), (&seat, 0), (&world, 0)] {
            let mut spending = Spending::default();
            spending.submitted(9, RegionIntent::UseItem(0));
            spending.submitted(10, RegionIntent::Craft(ItemKind::Pot));
            assert!(!spending.settle(&old, new));
            assert_eq!(spending.spends.len() + spending.crafts.len(), kept);
        }
    }

    /// Two submissions reach the server in one tick, so the craft never runs and
    /// no ledger change follows. The ordered acknowledgement must free G.
    #[test]
    fn a_craft_replaced_before_it_ran_does_not_hold_g() {
        let solo = tonic_at_the_plaza();
        let (mut app, mut server) = connect(handover(&solo), "en-US");
        for _ in 0..20 {
            frame(&mut app, 17);
            server.update();
        }
        app.world_mut().resource_mut::<QueuedIntent>().0 = Some(RegionIntent::Craft(ItemKind::Pot));
        frame(&mut app, 17);
        assert!(!crate::online::settled(&app), "the craft is open");
        for _ in 0..3 {
            frame(&mut app, 17);
        }
        for _ in 0..20 {
            server.update();
            frame(&mut app, 17);
        }
        let owner = &app.world().resource::<crate::online::Snapshot>().owner;
        assert_eq!((&owner.rejected, owner.task), (&None, None), "it never ran");
        assert!(crate::online::settled(&app));
        press(&mut app, KeyCode::KeyG);
        for _ in 0..30 {
            frame(&mut app, 17);
            server.update();
        }
        assert_eq!(seat_items(&server), 0);
    }

    #[test]
    fn a_craft_is_pending_until_its_pack_arrives() {
        use elnath_net::Rejection;
        const POT: RegionIntent = RegionIntent::Craft(ItemKind::Pot);
        let mut old = network_snapshot().owner;
        old.seq = 4;
        old.inventory = pack_of(&[Item::raw(ItemKind::Clay), Item::raw(ItemKind::Clay)]);
        let mut acked = old.clone();
        acked.seq = 5;
        let product = |slot: u16| {
            let maker = Maker::Actor(slot.into());
            pack_of(&[Item::crafted(ItemKind::Pot, maker, 9, 0, 0)])
        };
        let pending = |intent| {
            let mut spending = Spending::default();
            spending.submitted(5, intent);
            assert!(!spending.is_empty(), "{intent:?}");
            spending
        };
        for intent in [POT, craft_step(CraftStep::Finish)] {
            let mut spending = pending(intent);
            assert!(!spending.settle(&old, &acked));
            assert!(!spending.is_empty(), "{intent:?}: only acknowledged");
            // An item someone else made proves nothing.
            let mut bought = acked.clone();
            bought.inventory = product(acked.slot + 1);
            assert!(!spending.settle(&acked, &bought));
            assert!(!spending.is_empty(), "{intent:?}: bought");
            let mut made = acked.clone();
            made.inventory = product(acked.slot);
            assert!(!spending.settle(&acked, &made), "a craft is no gift");
            assert!(spending.is_empty(), "{intent:?}: made");
            // Its own refusal or a later one ends it, an earlier one does not.
            for (seq, ends) in [(4, false), (5, true), (6, true)] {
                let mut refused = acked.clone();
                refused.rejected = Some(Rejection {
                    seq,
                    tick: 0,
                    reason: "no".into(),
                });
                let mut spending = pending(intent);
                spending.settle(&acked, &refused);
                assert_eq!(spending.is_empty(), ends, "{intent:?}: refused {seq}");
            }
        }
        // Acknowledged as let go while the last word on the task is older.
        let mut working = acked.clone();
        (working.remaining, working.task) = (50, Some((Task::Craft(ItemKind::Pot), 70)));
        let mut let_go = working.clone();
        (let_go.seq, let_go.remaining) = (6, 0);
        let mut spending = pending(POT);
        spending.settle(&old, &working);
        spending.settle(&working, &let_go);
        assert!(!spending.is_empty(), "the product may be on its way");
        let mut again = let_go.clone();
        again.task = Some((Task::Craft(ItemKind::Pot), 71));
        spending.settle(&let_go, &again);
        assert!(!spending.is_empty(), "progress is not an end");
        for task in [
            None,
            Some((Task::Gather, 72)),
            Some((Task::Craft(ItemKind::Pot), 1)),
        ] {
            let mut stopped = again.clone();
            stopped.task = task;
            let mut spending = pending(POT);
            spending.settle(&again, &stopped);
            assert!(spending.is_empty(), "{task:?}");
        }
        // The other steps leave the pack alone, so the answer is enough.
        for step in [CraftStep::Start, CraftStep::Work, CraftStep::Cancel] {
            let mut spending = pending(craft_step(step));
            spending.settle(&old, &acked);
            assert!(spending.is_empty(), "{step:?}");
        }
    }

    /// The order changes and changes back while an earlier spend is open.
    #[test]
    fn a_press_never_outlives_a_change_or_an_open_spend() {
        let bundle = elnath_worldgen::generate(REGION).unwrap();
        let valley = Valley::new(&bundle.region);
        let pack = pack_of(&[Item::crafted(
            ItemKind::HerbalTonic,
            Maker::Actor(0),
            10,
            0,
            0,
        )]);
        let [first, second, ..] = requests();
        let state = |request, settling| InputState {
            at: PositionMm([0; 3]),
            pack: &pack,
            nearby: Some((NpcId::Potter, RegionIntent::Greet(NpcId::Potter))),
            offer: gift_view(0, NpcId::Potter, request, &pack),
            settling,
        };
        for (request, settling, reason) in [
            (first, true, GIFT_CHANGED),
            (second, true, GIFT_CHANGED),
            (second, false, GIFT_CHANGED),
            (Request::Unknown, false, GIFT_UNKNOWN),
        ] {
            let mut controls = Controls {
                gift: true,
                gift_seen: Some(state(first, false).offer),
                ..default()
            };
            // A queued action does not hide the change.
            controls.queued = Some(RegionIntent::Gather);
            let refused = controls.intent(state(request, settling), &valley);
            assert_eq!(refused, Err(reason));
            let next = controls.intent(state(first, false), &valley);
            assert_eq!(next, Ok(RegionIntent::Gather));
            // The first order is back and nothing is open. Only a new press gives.
            let idle = controls.intent(state(first, false), &valley);
            assert_eq!(idle, Ok(RegionIntent::Move([0; 3])));
            controls.gift = true;
            controls.gift_seen = Some(state(first, false).offer);
            let gift = controls.intent(state(first, false), &valley);
            assert_eq!(gift, Ok(RegionIntent::Gift(NpcId::Potter, 0)));
        }
    }

    /// The resident leaves 2 m, but not the 8 m of the row, and comes back
    /// while an earlier action is outstanding.
    #[test]
    fn a_press_never_outlives_leaving_reach() {
        let bundle = elnath_worldgen::generate(REGION).unwrap();
        let valley = Valley::new(&bundle.region);
        let tonic = Item::crafted(ItemKind::HerbalTonic, Maker::Actor(0), 10, 0, 0);
        let pack = pack_of(&[tonic]);
        let offer = gift_view(0, NpcId::Potter, requests()[0], &pack);
        let state = |near: bool| InputState {
            at: PositionMm([0; 3]),
            pack: &pack,
            nearby: near.then_some((NpcId::Potter, RegionIntent::Greet(NpcId::Potter))),
            offer,
            settling: false,
        };
        let mut controls = Controls {
            gift: true,
            gift_seen: Some(offer),
            ..default()
        };
        // Connected `send` only reviews while the action is on its way.
        assert_eq!(controls.review_gift(&state(true)), Ok(()));
        assert!(controls.gift, "waits its turn");
        assert_eq!(controls.review_gift(&state(false)), Err(GIFT_TOO_FAR));
        assert!(!controls.gift && controls.gift_seen.is_none());
        assert_eq!(controls.review_gift(&state(false)), Ok(()), "said once");
        let back = controls.intent(state(true), &valley);
        assert_eq!(back, Ok(RegionIntent::Move([0; 3])));
        // Only a new press gives.
        controls.gift = true;
        controls.gift_seen = Some(offer);
        let gift = controls.intent(state(true), &valley);
        assert_eq!(gift, Ok(RegionIntent::Gift(NpcId::Potter, 0)));
    }

    #[test]
    fn a_solo_dodge_tick_spends_a_stale_press() {
        let mut app = tonic_at_the_plaza();
        swap_shown_maker(&mut app);
        let tick = sim(&app).tick();
        press(&mut app, KeyCode::KeyG);
        press(&mut app, KeyCode::ShiftLeft);
        while sim(&app).tick() == tick {
            frame(&mut app, 5);
        }
        // One tick, and the dodge had it.
        assert_eq!(sim(&app).tick(), tick + 1);
        assert!(sim(&app).dodge(0).is_some());
        assert!(!app.world().resource::<Controls>().gift);
        assert!(lines(&mut app).contains(GIFT_CHANGED));
        for _ in 0..60 {
            frame(&mut app, 17);
        }
        assert_eq!(sim(&app).inventory(0).unwrap().items().len(), 1);
    }

    /// Items the server's first seat holds.
    fn seat_items(server: &App) -> usize {
        let zone = server.world().resource::<elnath_net::ZoneServer>();
        zone.sim(0).unwrap().inventory(0).unwrap().items().len()
    }

    #[test]
    fn a_connected_craft_blocks_g_until_the_server_settles_it() {
        use crate::online::{Snapshot, deliver};
        const G: KeyCode = KeyCode::KeyG;
        let solo = tonic_at_the_plaza();
        // There is no workshop here, so the server refuses both.
        for craft in [
            RegionIntent::Craft(ItemKind::Pot),
            craft_step(CraftStep::Finish),
        ] {
            let (mut app, mut server) = connect(handover(&solo), "en-US");
            let play = |app: &mut App, server: &mut App, frames| {
                for _ in 0..frames {
                    frame(app, 17);
                    server.update();
                }
            };
            play(&mut app, &mut server, 20);
            app.world_mut().resource_mut::<QueuedIntent>().0 = Some(craft);
            // Acknowledged, with the refusal held back.
            let mut refusal = None;
            for _ in 0..20 {
                frame(&mut app, 17);
                server.update();
                deliver(&mut app, |owner| {
                    refusal = refusal.take().or(owner.rejected.take());
                });
                if refusal.is_some() {
                    break;
                }
            }
            assert!(refusal.is_some(), "the server refused {craft:?}");
            frame(&mut app, 17);
            // The ordered channel stays behind for over 5 seconds of ticks while
            // acknowledgements keep coming. G stays refused on every press.
            let start = app.world().resource::<Snapshot>().tick;
            let mut late = 0;
            while late <= 6 * u64::from(TICKS_PER_SECOND) {
                press(&mut app, G);
                for _ in 0..30 {
                    frame(&mut app, 17);
                    server.update();
                    deliver(&mut app, |_| {});
                }
                assert!(lines(&mut app).contains(GIFT_CHANGED), "{craft:?}");
                assert_eq!(seat_items(&server), 1, "{craft:?}, {late} ticks late");
                release(&mut app, G);
                let now = app.world().resource::<Snapshot>().tick;
                assert!(now > start + late, "the world runs");
                late = now - start;
            }
            assert!(!crate::online::settled(&app));
            deliver(&mut app, |owner| owner.rejected = refusal);
            play(&mut app, &mut server, 30);
            assert_eq!(seat_items(&server), 1, "nothing follows by itself");
            press(&mut app, G);
            play(&mut app, &mut server, 30);
            assert_eq!(seat_items(&server), 0, "{craft:?}");
            assert!(app.world().resource::<Snapshot>().owner.met.len() == 1);
        }
    }

    /// G goes down while a greeting is on its way to the server.
    #[test]
    fn a_connected_press_is_spent_when_the_order_changes_under_it() {
        use crate::online::{Snapshot, deliver};
        const G: KeyCode = KeyCode::KeyG;
        let solo = tonic_at_the_plaza();
        for changes in [false, true] {
            let (mut app, mut server) = connect(handover(&solo), "en-US");
            for _ in 0..20 {
                frame(&mut app, 17);
                server.update();
            }
            let (slot, _, greet) = {
                let valley = app.world().resource::<Valley>();
                let snapshot = app.world().resource::<Snapshot>();
                snapshot.nearest(valley).unwrap()
            };
            app.world_mut().resource_mut::<QueuedIntent>().0 = Some(greet);
            frame(&mut app, 17);
            press(&mut app, G);
            frame(&mut app, 17);
            assert!(app.world().resource::<Controls>().gift, "waits its turn");
            if changes {
                let mut order = None;
                deliver(&mut app, |owner| order = owner.commissions[slot].take());
                assert!(order.is_some(), "an open order");
                frame(&mut app, 17);
                assert!(!app.world().resource::<Controls>().gift);
                assert!(lines(&mut app).contains(GIFT_CHANGED));
                deliver(&mut app, |owner| owner.commissions[slot] = order);
            }
            for _ in 0..30 {
                frame(&mut app, 17);
                server.update();
            }
            assert_eq!(seat_items(&server), usize::from(changes));
        }
    }

    #[test]
    fn paired_tea_histories_preserve_each_visitors_solo_play() {
        use Checkpoint::*;
        use History::*;
        use KeyCode::{KeyT, KeyW};

        #[derive(Clone, Copy, Debug, PartialEq)]
        enum History {
            Stay,
            Decline,
            Leave,
        }

        #[derive(Clone, Copy, Debug, PartialEq)]
        enum Checkpoint {
            Invite,
            Toggle,
            Walk,
            Restart,
        }

        let histories = [Stay, Decline, Leave];
        for first in histories {
            for second in histories {
                for order in [[0, 1], [1, 0]] {
                    let pair = [first, second];
                    let mut visitors = pair.map(|_| [client(), client()]);
                    for (step, checkpoint) in
                        [Invite, Toggle, Walk, Restart].into_iter().enumerate()
                    {
                        let before = visitors
                            .each_ref()
                            .map(|[app, _]| sim(app).actor(0).unwrap());
                        for (i, [app, control]) in visitors.iter_mut().enumerate() {
                            match checkpoint {
                                Invite if pair[i] != Decline => press(app, KeyT),
                                Toggle if pair[i] == Leave => press(app, KeyT),
                                Walk => {
                                    press(app, KeyW);
                                    press(control, KeyW);
                                }
                                Restart => press(app, KeyT),
                                _ => {}
                            }
                        }
                        // Sample the edge without a tick, then advance one tick.
                        // A new break only gains positive weight on its next frame.
                        for ms in [0, 17] {
                            for i in order {
                                for app in &mut visitors[i] {
                                    frame(app, ms);
                                    if checkpoint == Walk && ms == 0 {
                                        assert!(!sipping(app));
                                        assert_eq!(sim(app).tick(), step as u64);
                                        assert_eq!(sim(app).actor(0).unwrap(), before[i]);
                                    }
                                }
                            }
                        }
                        for (i, [app, control]) in visitors.iter_mut().enumerate() {
                            let active = match pair[i] {
                                Stay => [true, true, false, true],
                                Decline => [false, false, false, true],
                                Leave => [true, false, false, true],
                            };
                            assert_eq!(
                                sipping(app),
                                active[step],
                                "pair={pair:?} order={order:?} visitor={i} {checkpoint:?}"
                            );
                            assert!(!sipping(control));
                            assert_eq!(sim(app).tick(), step as u64 + 1);
                            assert_eq!(sim(app).tick(), sim(control).tick());
                            assert_eq!(sim(app).inventory(0), sim(control).inventory(0));
                            assert_eq!(sim(app).digest().unwrap(), sim(control).digest().unwrap());
                            assert_same_play(app, control);
                            if checkpoint == Walk {
                                assert_ne!(sim(app).actor(0).unwrap(), before[i]);
                            }
                            release_all(app);
                            release_all(control);
                        }
                    }
                }
            }
        }
    }
}
