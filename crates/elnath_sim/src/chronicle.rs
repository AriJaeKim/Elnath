//! Deterministic *Kawaraban* editorial desk (`EditorialDesk`) and pure-integer
//! distance-weighted *Omiyage* gift reciprocity (`omiyage_goodwill_bonus_bp`).
//!
//! - **Zero-alloc steady-state scoring:** [`EditorialDesk`] stores candidate
//!   events in a fixed stack array and selects up to
//!   [`MAX_HEADLINES_PER_ISSUE`] (`3`) headlines with deterministic total-order
//!   tie-breaking and zero heap allocations.
//! - **Rate-limited publication:** at most one `Daily` edition and one urgent
//!   `Gogai` extra bulletin per region day.
//! - **Overflow-safe *Omiyage* reciprocity:** rewards distant and cross-biome
//!   *meibutsu* regional specialties while decaying monotonically with repeat
//!   identical gifts so infinite repeats stay strictly bounded (`< 2x` initial
//!   bonus), preventing day-78 trust saturation.

use elnath_core::chronicle::{
    BroadsheetArchive, BroadsheetIssue, BroadsheetTemplate, ChronicleError, EditionKind,
    HeadlineEntry, HeadlineList, MAX_HEADLINE_SALIENCE, MAX_HEADLINES_PER_ISSUE, MeibutsuStamp,
    OriginBiome,
};
use elnath_core::{ItemKind, RegionId};
use serde::ser::SerializeStruct;
use serde::{Deserialize, Serialize, Serializer};
use std::cmp::Ordering;
use std::fmt;

/// Fixed candidate event capacity held by an [`EditorialDesk`] (zero heap).
pub const MAX_EDITORIAL_CANDIDATES: usize = 32;
/// Maximum age in days before a candidate event is considered stale.
pub const MAX_EVENT_AGE_DAYS: u64 = 3;
/// Daily recency salience decay per elapsed day.
pub const SALIENCE_DECAY_PER_DAY: u16 = 150;
/// Minimum salience required for an urgent event to trigger a *gogai* bulletin.
pub const GOGAI_SALIENCE_THRESHOLD: u16 = 850;

/// Basis-point unity (`10_000 bp = 100.00%`).
pub const OMIYAGE_BP_SCALE: u16 = 10_000;
/// Maximum distance-derived *omiyage* goodwill bonus in basis points (`+60.00%`).
pub const MAX_DISTANCE_BONUS_BP: u16 = 6_000;
/// Cross-biome *meibutsu* novelty bonus in basis points (`+20.00%`).
pub const CROSS_BIOME_NOVELTY_BP: u16 = 2_000;
/// Maximum total *omiyage* goodwill bonus in basis points (`+80.00%`).
pub const MAX_OMIYAGE_BONUS_BP: u16 = MAX_DISTANCE_BONUS_BP + CROSS_BIOME_NOVELTY_BP;
/// Quarter-region Euclidean distance (`Q4`) where distance bonus reaches 50% (`4.0` regions).
pub const DISTANCE_HALF_SAT_Q4: u64 = 16;
/// Clamped upper distance in `Q4` quarter-region units (`1,024` regions) for saturation.
pub const MAX_CLAMPED_DIST_Q4: u64 = 4_096;
/// Repeat-count threshold at or above which geometric decay reaches `0 bp`.
pub const OMIYAGE_ZERO_REPEAT_THRESHOLD: u32 = 16;
/// Maximum distinct `(OriginBiome, [x, z], ItemKind)` entries tracked per recipient.
pub const MAX_OMIYAGE_HISTORY: usize = 64;

/// Typed simulation event submitted to [`EditorialDesk`] (zero free text).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EditorialEvent {
    pub event_id: u64,
    pub day: u64,
    pub tick: u64,
    pub template: BroadsheetTemplate,
    pub subject_id: u32,
    pub secondary_id: u32,
    pub value: u32,
    pub magnitude: u16,
    pub urgent: bool,
}

impl EditorialEvent {
    fn same_story(&self, other: &Self) -> bool {
        self.template == other.template && self.subject_id == other.subject_id
    }

    /// Convert this candidate event and its computed salience into a wire [`HeadlineEntry`].
    pub const fn to_headline(self, salience: u16) -> HeadlineEntry {
        HeadlineEntry {
            template: self.template,
            subject: self.subject_id,
            secondary: self.secondary_id,
            value: self.value,
            salience,
        }
    }
}

/// Typed editorial desk publication errors.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EditorialError {
    NoEligibleEvents,
    DailyAlreadyPublished { day: u64 },
    GogaiAlreadyPublished { day: u64 },
    NoUrgentGogaiEvent,
    IssueNumberOverflow,
    Chronicle(ChronicleError),
}

impl EditorialError {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NoEligibleEvents => "No eligible events available for broadsheet publication",
            Self::DailyAlreadyPublished { .. } => "Daily broadsheet already published for this day",
            Self::GogaiAlreadyPublished { .. } => "Gogai bulletin already published for this day",
            Self::NoUrgentGogaiEvent => "No urgent event meets the Gogai salience threshold",
            Self::IssueNumberOverflow => "Broadsheet issue counter overflowed",
            Self::Chronicle(err) => err.as_str(),
        }
    }
}

impl fmt::Display for EditorialError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl std::error::Error for EditorialError {}

impl From<ChronicleError> for EditorialError {
    fn from(err: ChronicleError) -> Self {
        Self::Chronicle(err)
    }
}

/// Base salience weight per [`BroadsheetTemplate`] before magnitude and recency.
pub const fn template_base_salience(template: BroadsheetTemplate) -> u16 {
    match template {
        BroadsheetTemplate::GogaiBulletin => 950,
        BroadsheetTemplate::BridgeRepaired => 900,
        BroadsheetTemplate::ArcResolved => 850,
        BroadsheetTemplate::ShortageStarted => 820,
        BroadsheetTemplate::ShortageCleared => 800,
        BroadsheetTemplate::CraftMasterwork => 720,
        BroadsheetTemplate::FestivalEve => 700,
        BroadsheetTemplate::MeibutsuArrived => 680,
        BroadsheetTemplate::DuskGathering => 640,
        BroadsheetTemplate::MarketRecord => 600,
        BroadsheetTemplate::CommissionDone => 550,
        BroadsheetTemplate::StormShelter => 500,
    }
}

/// Uncapped gross salience (`base + min(magnitude * 2, 200)`) before recency decay or clamping.
const fn uncapped_gross_salience(event: &EditorialEvent) -> u32 {
    let base = template_base_salience(event.template) as u32;
    let mag_bonus = (event.magnitude as u32).saturating_mul(2);
    let capped_bonus = if mag_bonus > 200 { 200 } else { mag_bonus };
    base.saturating_add(capped_bonus)
}

/// Pure-integer salience score (`0..=MAX_HEADLINE_SALIENCE`) for one candidate event.
pub const fn score_event_salience(event: &EditorialEvent, current_day: u64) -> u16 {
    let age_days = current_day.saturating_sub(event.day);
    let decay = age_days.saturating_mul(SALIENCE_DECAY_PER_DAY as u64);
    let gross = uncapped_gross_salience(event) as u64;
    let net = gross.saturating_sub(decay);
    if net > MAX_HEADLINE_SALIENCE as u64 {
        MAX_HEADLINE_SALIENCE
    } else {
        net as u16
    }
}

/// Insertion-order-independent canonical retention priority for full-buffer eviction.
///
/// Equals `day * SALIENCE_DECAY_PER_DAY + uncapped_gross_salience`, which preserves
/// exact linear decay ordering across every future reference day `D` without
/// depending on mutable desk state or `1,000`-cap tie reversals.
const fn eviction_retention_score(event: &EditorialEvent) -> u128 {
    (event.day as u128) * (SALIENCE_DECAY_PER_DAY as u128)
        + (uncapped_gross_salience(event) as u128)
}

/// Strict total order over candidate events for full-buffer eviction
/// (`Ordering::Less` = higher priority to retain). Depends strictly on the two
/// events so the surviving set of `MAX_EDITORIAL_CANDIDATES` is invariant under
/// arbitrary insertion permutations.
fn compare_eviction(a: &EditorialEvent, b: &EditorialEvent) -> Ordering {
    eviction_retention_score(b)
        .cmp(&eviction_retention_score(a))
        .then_with(|| b.day.cmp(&a.day))
        .then_with(|| b.tick.cmp(&a.tick))
        .then_with(|| a.template.cmp(&b.template))
        .then_with(|| a.event_id.cmp(&b.event_id))
        .then_with(|| a.subject_id.cmp(&b.subject_id))
}

/// Canonical total order comparing two scored events (`Ordering::Less` = higher priority).
///
/// Order: `salience DESC`, `day DESC`, `tick DESC`, `template ASC`,
/// `event_id ASC`, `subject_id ASC`. Completely independent of insertion order.
fn compare_ranked(
    a_salience: u16,
    a: &EditorialEvent,
    b_salience: u16,
    b: &EditorialEvent,
) -> Ordering {
    b_salience
        .cmp(&a_salience)
        .then_with(|| b.day.cmp(&a.day))
        .then_with(|| b.tick.cmp(&a.tick))
        .then_with(|| a.template.cmp(&b.template))
        .then_with(|| a.event_id.cmp(&b.event_id))
        .then_with(|| a.subject_id.cmp(&b.subject_id))
}

/// Deterministic salience-scored *Kawaraban* editorial desk with zero heap
/// allocations in steady-state recording, scoring, and publication.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditorialDesk {
    candidates: [Option<EditorialEvent>; MAX_EDITORIAL_CANDIDATES],
    candidate_count: usize,
    next_issue: u32,
    last_daily_day: Option<u64>,
    last_gogai_day: Option<u64>,
}

impl Default for EditorialDesk {
    fn default() -> Self {
        Self::new()
    }
}

impl EditorialDesk {
    pub const fn new() -> Self {
        Self {
            candidates: [None; MAX_EDITORIAL_CANDIDATES],
            candidate_count: 0,
            next_issue: 1,
            last_daily_day: None,
            last_gogai_day: None,
        }
    }

    /// Construct a fresh editorial desk resuming monotonic issue numbering and
    /// daily/gogai rate-limit guards from an existing [`BroadsheetArchive`]
    /// (zero heap allocations).
    pub fn for_archive(archive: &BroadsheetArchive) -> Self {
        let next_issue = archive
            .latest()
            .map_or(1, |last| last.issue.saturating_add(1));
        let last_daily_day = archive
            .issues()
            .iter()
            .rev()
            .find(|issue| issue.edition == EditionKind::Daily)
            .map(|issue| issue.day);
        let last_gogai_day = archive
            .issues()
            .iter()
            .rev()
            .find(|issue| issue.edition == EditionKind::Gogai)
            .map(|issue| issue.day);
        Self {
            candidates: [None; MAX_EDITORIAL_CANDIDATES],
            candidate_count: 0,
            next_issue,
            last_daily_day,
            last_gogai_day,
        }
    }

    pub const fn candidate_count(&self) -> usize {
        self.candidate_count
    }

    pub const fn next_issue_number(&self) -> u32 {
        self.next_issue
    }

    /// Choose the slot to write, or the current length to append. Compare the
    /// same uncapped, age-adjusted priority for repeats and capacity eviction
    /// so a later publication day cannot change which candidates survived.
    fn candidate_slot<'a>(
        events: impl Iterator<Item = &'a EditorialEvent> + Clone,
        len: usize,
        event: &EditorialEvent,
    ) -> Option<usize> {
        if events.clone().any(|held| held.event_id == event.event_id) {
            return None;
        }
        let mut worst = None;
        for (idx, held) in events.enumerate() {
            if held.same_story(event) {
                return compare_eviction(event, held).is_lt().then_some(idx);
            }
            if len == MAX_EDITORIAL_CANDIDATES
                && worst.is_none_or(|(_, old)| compare_eviction(held, old).is_gt())
            {
                worst = Some((idx, held));
            }
        }
        match worst {
            Some((idx, held)) => compare_eviction(event, held).is_lt().then_some(idx),
            None => Some(len),
        }
    }

    /// Record a story in the persisted civic buffer using the desk's ranking.
    pub(crate) fn record_bounded(events: &mut Vec<EditorialEvent>, event: EditorialEvent) -> bool {
        // A pre-coalescing save can be full of repeated stories. Reclaim a
        // redundant slot before a distinct story would have to compete for it.
        if events.len() == MAX_EDITORIAL_CANDIDATES
            && !events
                .iter()
                .any(|held| held.event_id == event.event_id || held.same_story(&event))
        {
            for (idx, held) in events.iter().enumerate() {
                if let Some(other) = events[..idx].iter().position(|old| old.same_story(held)) {
                    let loser = if compare_eviction(held, &events[other]).is_lt() {
                        other
                    } else {
                        idx
                    };
                    events[loser] = event;
                    return true;
                }
            }
        }
        let Some(slot) = Self::candidate_slot(events.iter(), events.len(), &event) else {
            return false;
        };
        if slot == events.len() {
            events.push(event);
        } else {
            events[slot] = event;
        }
        true
    }

    /// Record at most one candidate per story without allocating. A repeated
    /// event ID or a losing candidate leaves the desk unchanged.
    pub fn record_event(&mut self, event: EditorialEvent) -> bool {
        let held = self.candidates[..self.candidate_count].iter().flatten();
        let Some(slot) = Self::candidate_slot(held, self.candidate_count, &event) else {
            return false;
        };
        self.candidates[slot] = Some(event);
        if slot == self.candidate_count {
            self.candidate_count += 1;
        }
        true
    }

    /// Remove candidate events older than [`MAX_EVENT_AGE_DAYS`] (zero heap).
    pub fn prune_stale(&mut self, current_day: u64) -> usize {
        let mut write = 0usize;
        let mut removed = 0usize;
        for read in 0..self.candidate_count {
            if let Some(ev) = self.candidates[read] {
                if current_day.saturating_sub(ev.day) <= MAX_EVENT_AGE_DAYS {
                    self.candidates[write] = Some(ev);
                    write += 1;
                } else {
                    removed += 1;
                }
            }
        }
        for slot in &mut self.candidates[write..self.candidate_count] {
            *slot = None;
        }
        self.candidate_count = write;
        removed
    }

    /// Deterministically select up to [`MAX_HEADLINES_PER_ISSUE`] (`3`) ranked
    /// headlines into `out` with **zero heap allocations**.
    ///
    /// Deduplicates identical `(template, subject_id)` pairs so repeated events
    /// never crowd out distinct town news.
    pub fn select_top_headlines(
        &self,
        current_day: u64,
        urgent_only: bool,
        min_salience: u16,
        out: &mut HeadlineList,
    ) -> usize {
        *out = HeadlineList::new();
        // Best first, at most one per `(template, subject_id)`.
        let mut top = [None::<(u16, EditorialEvent)>; MAX_HEADLINES_PER_ISSUE];
        for &ev in self.candidates[..self.candidate_count].iter().flatten() {
            if ev.day > current_day || current_day.saturating_sub(ev.day) > MAX_EVENT_AGE_DAYS {
                continue;
            }
            if urgent_only && !ev.urgent {
                continue;
            }
            let sal = score_event_salience(&ev, current_day);
            if sal < min_salience {
                continue;
            }
            let outranks = |held: Option<(u16, EditorialEvent)>| {
                held.is_none_or(|(held_sal, held)| {
                    compare_ranked(sal, &ev, held_sal, &held) == Ordering::Less
                })
            };
            let Some(rank) = top.iter().position(|&held| outranks(held)) else {
                continue;
            };
            let same_story = top
                .iter()
                .position(|held| held.is_some_and(|(_, held)| held.same_story(&ev)));
            // The story already ranks higher.
            if same_story.is_some_and(|at| at < rank) {
                continue;
            }
            // Shift down into the old copy of this story, or off the end.
            let last = same_story.unwrap_or(MAX_HEADLINES_PER_ISSUE - 1);
            top[rank..=last].rotate_right(1);
            top[rank] = Some((sal, ev));
        }
        for &(sal, ev) in top.iter().flatten() {
            if out.push(ev.to_headline(sal)).is_err() {
                break;
            }
        }
        out.len()
    }

    /// Validate and construct the daily broadsheet without mutating desk state.
    fn prepare_daily(
        &self,
        region: [i32; 2],
        current_day: u64,
    ) -> Result<(BroadsheetIssue, u32), EditorialError> {
        if let Some(prev) = self.last_daily_day
            && current_day <= prev
        {
            return Err(EditorialError::DailyAlreadyPublished { day: current_day });
        }
        let mut headlines = HeadlineList::new();
        let count = self.select_top_headlines(current_day, false, 1, &mut headlines);
        if count == 0 {
            return Err(EditorialError::NoEligibleEvents);
        }
        let issue_num = self.next_issue;
        let next_issue = issue_num
            .checked_add(1)
            .ok_or(EditorialError::IssueNumberOverflow)?;
        let issue = BroadsheetIssue {
            issue: issue_num,
            day: current_day,
            region,
            edition: EditionKind::Daily,
            headlines,
        };
        issue.validate()?;
        Ok((issue, next_issue))
    }

    /// Publish at most one `Daily` broadsheet issue for `current_day` (zero heap).
    pub fn publish_daily(
        &mut self,
        region: [i32; 2],
        current_day: u64,
    ) -> Result<BroadsheetIssue, EditorialError> {
        let (issue, next_issue) = self.prepare_daily(region, current_day)?;
        self.next_issue = next_issue;
        self.last_daily_day = Some(current_day);
        self.prune_stale(current_day);
        Ok(issue)
    }

    /// Publish at most one urgent `Gogai` extra bulletin for `current_day` (zero heap).
    pub fn publish_gogai(
        &mut self,
        region: [i32; 2],
        current_day: u64,
    ) -> Result<BroadsheetIssue, EditorialError> {
        if let Some(prev) = self.last_gogai_day
            && current_day <= prev
        {
            return Err(EditorialError::GogaiAlreadyPublished { day: current_day });
        }
        let mut headlines = HeadlineList::new();
        let count =
            self.select_top_headlines(current_day, true, GOGAI_SALIENCE_THRESHOLD, &mut headlines);
        if count == 0 {
            return Err(EditorialError::NoUrgentGogaiEvent);
        }
        let issue_num = self.next_issue;
        let next_issue = issue_num
            .checked_add(1)
            .ok_or(EditorialError::IssueNumberOverflow)?;
        let issue = BroadsheetIssue {
            issue: issue_num,
            day: current_day,
            region,
            edition: EditionKind::Gogai,
            headlines,
        };
        issue.validate()?;
        self.next_issue = next_issue;
        self.last_gogai_day = Some(current_day);
        Ok(issue)
    }

    /// Publish the daily issue and record it in a bounded [`BroadsheetArchive`].
    ///
    /// Commits desk mutations (issue number increment, daily publication
    /// allowance, and stale pruning) ONLY after `archive.push` succeeds.
    pub fn publish_daily_into_archive(
        &mut self,
        region: [i32; 2],
        current_day: u64,
        archive: &mut BroadsheetArchive,
    ) -> Result<BroadsheetIssue, EditorialError> {
        let (issue, next_issue) = self.prepare_daily(region, current_day)?;
        archive.push(issue)?;
        self.next_issue = next_issue;
        self.last_daily_day = Some(current_day);
        self.prune_stale(current_day);
        Ok(issue)
    }
}

/// Exact integer floor square root of `n` (`u128`), pure integer, panic-free.
const fn isqrt_u128(n: u128) -> u128 {
    if n < 2 {
        return n;
    }
    let shift = (128 - n.leading_zeros()).div_ceil(2);
    let mut x = 1u128 << shift;
    loop {
        let next = (x + n / x) >> 1;
        if next >= x {
            return x;
        }
        x = next;
    }
}

/// Pure-integer Euclidean distance between two region coordinates in `Q4`
/// quarter-region units (`4 == 1.0` region), overflow-safe over the entire
/// `[i64::MIN..=i64::MAX]^2` domain via `abs_diff` and pre-squaring `u128`
/// saturation.
pub const fn region_distance_q4(origin_coords: [i64; 2], recipient_coords: [i64; 2]) -> u64 {
    const MAX_EXACT_AXIS_DELTA: u64 = 1u64 << 62;
    const MAX_EXACT_DIST_SQ: u128 = 1u128 << 124;

    let dx = origin_coords[0].abs_diff(recipient_coords[0]);
    let dz = origin_coords[1].abs_diff(recipient_coords[1]);
    if dx >= MAX_EXACT_AXIS_DELTA || dz >= MAX_EXACT_AXIS_DELTA {
        return u64::MAX;
    }
    // dx, dz < 2^62 -> dx^2, dz^2 < 2^124 -> dist_sq < 2^125 << u128::MAX.
    let dx_u128 = dx as u128;
    let dz_u128 = dz as u128;
    let dist_sq = dx_u128 * dx_u128 + dz_u128 * dz_u128;
    if dist_sq >= MAX_EXACT_DIST_SQ {
        return u64::MAX;
    }
    // dist_sq < 2^124 -> dist_sq * 16 < 2^128 -> root <= u64::MAX.
    let root = isqrt_u128(dist_sq << 4);
    if root > u64::MAX as u128 {
        u64::MAX
    } else {
        root as u64
    }
}

/// Pure-integer distance-weighted *omiyage* gift reciprocity bonus in basis
/// points (`0..=MAX_OMIYAGE_BONUS_BP`).
///
/// - **Distance monotonicity:** farther regional origins yield monotonically
///   non-decreasing bonuses via concave hyperbolic saturation
///   `(MAX_DISTANCE_BONUS_BP * d) / (d + DISTANCE_HALF_SAT_Q4)`.
/// - **Cross-biome novelty:** gifts from a different biome receive
///   `+CROSS_BIOME_NOVELTY_BP` (`+2_000 bp`) over same-biome gifts at equal
///   distance.
/// - **Repeat-gift decay:** identical repeat gifts halve per repeat
///   (`raw >> repeat_count`, saturating to `0` at `repeat_count >= 16`),
///   strictly bounding the infinite sum to `< 2x` initial bonus to prevent
///   day-78 trust saturation.
/// - **Overflow safety:** completely panic-free over the full `i64` and `u32`
///   input ranges.
pub const fn omiyage_goodwill_bonus_bp(
    origin_coords: [i64; 2],
    recipient_coords: [i64; 2],
    same_biome: bool,
    repeat_count: u32,
) -> u16 {
    if repeat_count >= OMIYAGE_ZERO_REPEAT_THRESHOLD {
        return 0;
    }
    let raw_dist_q4 = region_distance_q4(origin_coords, recipient_coords);
    let clamped_dist = if raw_dist_q4 > MAX_CLAMPED_DIST_Q4 {
        MAX_CLAMPED_DIST_Q4
    } else {
        raw_dist_q4
    };
    let dist_bonus_bp =
        ((MAX_DISTANCE_BONUS_BP as u64) * clamped_dist) / (clamped_dist + DISTANCE_HALF_SAT_Q4);
    let biome_bonus_bp = if same_biome {
        0u64
    } else {
        CROSS_BIOME_NOVELTY_BP as u64
    };
    let gross_bp = dist_bonus_bp + biome_bonus_bp;
    let capped_bp = if gross_bp > MAX_OMIYAGE_BONUS_BP as u64 {
        MAX_OMIYAGE_BONUS_BP as u64
    } else {
        gross_bp
    };
    (capped_bp >> repeat_count) as u16
}

/// Convenience wrapper computing [`omiyage_goodwill_bonus_bp`] directly from a
/// [`MeibutsuStamp`], recipient [`RegionId`], and recipient [`OriginBiome`].
pub const fn omiyage_goodwill_bonus_for_stamp_bp(
    stamp: &MeibutsuStamp,
    recipient_region: RegionId,
    recipient_biome: OriginBiome,
    repeat_count: u32,
) -> u16 {
    let origin = stamp.origin_coords();
    omiyage_goodwill_bonus_bp(
        [origin[0] as i64, origin[1] as i64],
        [recipient_region.x as i64, recipient_region.z as i64],
        stamp.is_same_biome(recipient_biome),
        repeat_count,
    )
}

/// Apply an *omiyage* basis-point bonus to an integer base goodwill value
/// without floats or overflow.
pub const fn apply_omiyage_bonus(base_goodwill: u32, bonus_bp: u16) -> u32 {
    let extra = ((base_goodwill as u64) * (bonus_bp as u64)) / (OMIYAGE_BP_SCALE as u64);
    let total = (base_goodwill as u64).saturating_add(extra);
    if total > u32::MAX as u64 {
        u32::MAX
    } else {
        total as u32
    }
}

/// Canonical gift provenance key tracked for monotonic repeat-gift decay.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OmiyageKey {
    pub origin_biome: OriginBiome,
    pub origin_coords: [i32; 2],
    pub item: ItemKind,
}

/// One persisted repeat-gift record inside [`OmiyageGiftTracker`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OmiyageEntry {
    pub key: OmiyageKey,
    pub count: u32,
}

/// Bounded per-resident repeat tracker for *omiyage* gifts (`<= 64` distinct
/// provenance keys, canonically sorted by [`OmiyageKey`], JSON and positional
/// binary safe, `0 B` JSON when empty).
#[derive(Debug, Default, Clone, PartialEq, Eq, Deserialize)]
#[serde(try_from = "RawOmiyageGiftTracker")]
pub struct OmiyageGiftTracker {
    entries: Vec<OmiyageEntry>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawOmiyageGiftTracker {
    #[serde(default)]
    entries: Vec<OmiyageEntry>,
}

impl TryFrom<RawOmiyageGiftTracker> for OmiyageGiftTracker {
    type Error = &'static str;

    fn try_from(raw: RawOmiyageGiftTracker) -> Result<Self, Self::Error> {
        let tracker = Self {
            entries: raw.entries,
        };
        if !tracker.is_valid() {
            return Err(
                "OmiyageGiftTracker violates capacity, nonzero count, or sorted unique key invariants",
            );
        }
        Ok(tracker)
    }
}

impl Serialize for OmiyageGiftTracker {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let include_entries = !serializer.is_human_readable() || !self.entries.is_empty();
        let mut st =
            serializer.serialize_struct("OmiyageGiftTracker", usize::from(include_entries))?;
        if include_entries {
            st.serialize_field("entries", &self.entries)?;
        }
        st.end()
    }
}

impl OmiyageGiftTracker {
    pub const fn new() -> Self {
        Self {
            entries: Vec::new(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn entries(&self) -> &[OmiyageEntry] {
        &self.entries
    }

    pub fn repeat_count(&self, key: OmiyageKey) -> u32 {
        match self.entries.binary_search_by_key(&key, |entry| entry.key) {
            Ok(idx) => self.entries[idx].count,
            Err(_) => 0,
        }
    }

    /// Record a delivered *omiyage* gift and return the bonus basis points for
    /// this delivery (evaluated using the pre-delivery repeat count).
    pub fn record_gift(
        &mut self,
        stamp: &MeibutsuStamp,
        item: ItemKind,
        recipient_region: RegionId,
        recipient_biome: OriginBiome,
    ) -> u16 {
        let key = OmiyageKey {
            origin_biome: stamp.origin_biome,
            origin_coords: stamp.origin_coords(),
            item,
        };
        let search = self.entries.binary_search_by_key(&key, |entry| entry.key);
        let prior = match search {
            Ok(idx) => self.entries[idx].count,
            Err(_) => 0,
        };
        let bonus =
            omiyage_goodwill_bonus_for_stamp_bp(stamp, recipient_region, recipient_biome, prior);
        match search {
            Ok(idx) => {
                self.entries[idx].count = prior.saturating_add(1);
            }
            Err(insert_idx) => {
                if self.entries.len() >= MAX_OMIYAGE_HISTORY {
                    // Deterministic eviction: drop the lexicographically smallest
                    // key among entries with the lowest repeat count.
                    if let Some((evict_idx, _)) = self
                        .entries
                        .iter()
                        .enumerate()
                        .min_by_key(|&(_, entry)| (entry.count, entry.key))
                    {
                        self.entries.remove(evict_idx);
                    }
                    let adjusted = match self.entries.binary_search_by_key(&key, |entry| entry.key)
                    {
                        Ok(idx) | Err(idx) => idx,
                    };
                    self.entries
                        .insert(adjusted, OmiyageEntry { key, count: 1 });
                } else {
                    self.entries
                        .insert(insert_idx, OmiyageEntry { key, count: 1 });
                }
            }
        }
        bonus
    }

    /// Validate capacity, nonzero counts, and strictly sorted unique keys.
    pub fn is_valid(&self) -> bool {
        if self.entries.len() > MAX_OMIYAGE_HISTORY {
            return false;
        }
        let mut prev: Option<OmiyageKey> = None;
        for entry in &self.entries {
            if entry.count == 0 {
                return false;
            }
            if let Some(p) = prev
                && entry.key <= p
            {
                return false;
            }
            prev = Some(entry.key);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::heap::allocated;
    use proptest::prelude::*;

    fn make_event(
        event_id: u64,
        day: u64,
        tick: u64,
        template: BroadsheetTemplate,
        subject_id: u32,
        magnitude: u16,
        urgent: bool,
    ) -> EditorialEvent {
        EditorialEvent {
            event_id,
            day,
            tick,
            template,
            subject_id,
            secondary_id: 1,
            value: 90,
            magnitude,
            urgent,
        }
    }

    /// The previous selection: rescan every candidate once per headline.
    fn rescanned_headlines(
        desk: &EditorialDesk,
        current_day: u64,
        urgent_only: bool,
        min_salience: u16,
    ) -> HeadlineList {
        let mut out = HeadlineList::new();
        let mut chosen: Vec<EditorialEvent> = Vec::new();
        while chosen.len() < MAX_HEADLINES_PER_ISSUE {
            let best = desk
                .candidates
                .iter()
                .flatten()
                .filter(|ev| {
                    ev.day <= current_day
                        && current_day - ev.day <= MAX_EVENT_AGE_DAYS
                        && (!urgent_only || ev.urgent)
                        && score_event_salience(ev, current_day) >= min_salience
                        && !chosen.iter().any(|prev| {
                            prev.template == ev.template && prev.subject_id == ev.subject_id
                        })
                })
                .min_by(|a, b| {
                    compare_ranked(
                        score_event_salience(a, current_day),
                        a,
                        score_event_salience(b, current_day),
                        b,
                    )
                });
            let Some(&ev) = best else {
                break;
            };
            out.push(ev.to_headline(score_event_salience(&ev, current_day)))
                .unwrap();
            chosen.push(ev);
        }
        out
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(512))]

        /// Few templates, subjects and values, so stories and ties collide.
        #[test]
        fn single_pass_ranking_matches_the_rescan(
            events in prop::collection::vec(
                (0_u64..12, 0_u64..3, 0_usize..3, 0_u32..3, 0_u16..3, any::<bool>()),
                0..40,
            ),
            current_day in 0_u64..16,
            urgent_only: bool,
            min_salience in 0_u16..800,
        ) {
            let templates = [
                BroadsheetTemplate::StormShelter,
                BroadsheetTemplate::MarketRecord,
                BroadsheetTemplate::CommissionDone,
            ];
            let mut desk = EditorialDesk::new();
            for (id, (day, tick, template, subject, magnitude, urgent)) in
                events.into_iter().enumerate()
            {
                desk.record_event(make_event(
                    id as u64,
                    day,
                    tick,
                    templates[template],
                    subject,
                    magnitude * 50,
                    urgent,
                ));
            }
            let mut out = HeadlineList::new();
            let count = desk.select_top_headlines(current_day, urgent_only, min_salience, &mut out);
            prop_assert_eq!(count, out.len());
            prop_assert_eq!(
                out,
                rescanned_headlines(&desk, current_day, urgent_only, min_salience)
            );
        }
    }

    #[test]
    fn editorial_desk_scoring_is_zero_alloc_and_permutation_invariant() {
        let events = [
            make_event(10, 5, 100, BroadsheetTemplate::StormShelter, 1, 20, false),
            make_event(
                11,
                5,
                200,
                BroadsheetTemplate::CraftMasterwork,
                2,
                80,
                false,
            ),
            make_event(12, 5, 300, BroadsheetTemplate::BridgeRepaired, 3, 50, true),
            make_event(13, 5, 300, BroadsheetTemplate::ArcResolved, 4, 75, false),
            // Duplicate (template, subject_id) with lower magnitude must not take two slots.
            make_event(
                14,
                5,
                150,
                BroadsheetTemplate::CraftMasterwork,
                2,
                10,
                false,
            ),
        ];

        let mut desk_fwd = EditorialDesk::new();
        for ev in events {
            assert_eq!(desk_fwd.record_event(ev), ev.event_id != 14);
        }
        // Duplicate event_id ignored.
        assert!(!desk_fwd.record_event(events[0]));

        let mut desk_rev = EditorialDesk::new();
        for ev in events.into_iter().rev() {
            assert!(desk_rev.record_event(ev));
        }

        let mut out_fwd = HeadlineList::new();
        let mut out_rev = HeadlineList::new();
        let (count_fwd, alloc_fwd) =
            allocated(|| desk_fwd.select_top_headlines(5, false, 1, &mut out_fwd));
        let (count_rev, alloc_rev) =
            allocated(|| desk_rev.select_top_headlines(5, false, 1, &mut out_rev));

        assert_eq!(count_fwd, 3);
        assert_eq!(count_rev, 3);
        assert_eq!(out_fwd, out_rev);
        assert_eq!(alloc_fwd.calls, 0);
        assert_eq!(alloc_fwd.bytes, 0);
        assert_eq!(alloc_rev.calls, 0);
        assert_eq!(alloc_rev.bytes, 0);

        // Publish daily and gogai with zero heap allocations and rate limits enforced.
        let (daily_res, daily_alloc) = allocated(|| desk_fwd.publish_daily([1, -1], 5));
        assert_eq!(daily_alloc.calls, 0);
        assert_eq!(daily_alloc.bytes, 0);
        let daily = daily_res.unwrap();
        assert_eq!(daily.issue, 1);
        assert_eq!(daily.edition, EditionKind::Daily);
        assert_eq!(daily.headlines.len(), 3);
        assert_eq!(
            daily.headlines.as_slice()[0].template,
            BroadsheetTemplate::BridgeRepaired
        );

        assert_eq!(
            desk_fwd.publish_daily([1, -1], 5),
            Err(EditorialError::DailyAlreadyPublished { day: 5 })
        );

        let (gogai_res, gogai_alloc) = allocated(|| desk_fwd.publish_gogai([1, -1], 5));
        assert_eq!(gogai_alloc.calls, 0);
        assert_eq!(gogai_alloc.bytes, 0);
        let gogai = gogai_res.unwrap();
        assert_eq!(gogai.issue, 2);
        assert_eq!(gogai.edition, EditionKind::Gogai);
        assert_eq!(
            desk_fwd.publish_gogai([1, -1], 5),
            Err(EditorialError::GogaiAlreadyPublished { day: 5 })
        );
    }

    #[test]
    fn editorial_desk_deterministic_tie_breaking_and_archive_integration() {
        // Identical salience, day, tick, and template -> breaks ties by event_id ASC.
        let a = make_event(
            200,
            4,
            500,
            BroadsheetTemplate::MeibutsuArrived,
            9,
            40,
            false,
        );
        let b = make_event(
            100,
            4,
            500,
            BroadsheetTemplate::MeibutsuArrived,
            8,
            40,
            false,
        );
        let c = make_event(
            150,
            4,
            500,
            BroadsheetTemplate::MeibutsuArrived,
            7,
            40,
            false,
        );

        let mut desk = EditorialDesk::new();
        desk.record_event(a);
        desk.record_event(b);
        desk.record_event(c);

        let mut archive = BroadsheetArchive::new();
        let issue = desk
            .publish_daily_into_archive([0, 0], 4, &mut archive)
            .unwrap();
        let subjects: Vec<u32> = issue
            .headlines
            .as_slice()
            .iter()
            .map(|h| h.subject)
            .collect();
        assert_eq!(subjects, vec![8, 7, 9]);
        assert_eq!(archive.len(), 1);
    }

    fn surviving_event_ids(desk: &EditorialDesk) -> Vec<u64> {
        let mut ids: Vec<u64> = desk.candidates[..desk.candidate_count]
            .iter()
            .flatten()
            .map(|ev| ev.event_id)
            .collect();
        ids.sort_unstable();
        ids
    }

    fn burst() -> Vec<EditorialEvent> {
        (1..=34)
            .map(|id| {
                let template = if id <= 2 {
                    BroadsheetTemplate::StormShelter
                } else {
                    BroadsheetTemplate::CraftMasterwork
                };
                make_event(id, 1, id, template, id.min(3) as u32, 60, false)
            })
            .collect()
    }

    #[test]
    fn burst_preserves_three_stories_across_restore() {
        let events = burst();
        let mut civic = crate::Civics::default();
        let mut direct = EditorialDesk::new();
        for &event in &events[..17] {
            EditorialDesk::record_bounded(&mut civic.events_today, event);
        }
        let saved = serde_json::to_vec(&civic).unwrap();
        let mut restored: crate::Civics = serde_json::from_slice(&saved).unwrap();
        for &event in &events[17..] {
            EditorialDesk::record_bounded(&mut civic.events_today, event);
            EditorialDesk::record_bounded(&mut restored.events_today, event);
        }
        assert_eq!(civic, restored);
        assert_eq!(restored.events_today.len(), 3);
        let mut rebuilt = EditorialDesk::for_archive(&restored.broadsheets);
        for event in restored.events_today {
            rebuilt.record_event(event);
        }
        for event in events {
            direct.record_event(event);
        }
        assert_eq!(surviving_event_ids(&direct), [1, 2, 34]);
        let issue = rebuilt.publish_daily([0, 0], 1).unwrap();
        assert_eq!(issue.headlines.len(), 3);
        assert_eq!(issue, direct.publish_daily([0, 0], 1).unwrap());
    }

    #[test]
    fn repeated_story_keeps_best_score_then_tick_then_id_in_any_order() {
        let mut events = burst();
        events[8].magnitude = 90;
        events[9].magnitude = 90;
        events[10].magnitude = 90;
        events[10].tick = 10;
        for shift in 0..events.len() {
            events.rotate_left(shift);
            events.reverse();
            let mut desk = EditorialDesk::new();
            let mut saved = Vec::with_capacity(MAX_EDITORIAL_CANDIDATES);
            let (_, alloc) = allocated(|| {
                for &event in &events {
                    desk.record_event(event);
                    EditorialDesk::record_bounded(&mut saved, event);
                }
            });
            assert_eq!(alloc.calls, 0);
            assert_eq!(surviving_event_ids(&desk), [1, 2, 10]);
            saved.sort_by_key(|ev| ev.event_id);
            assert_eq!(
                saved.iter().map(|ev| ev.event_id).collect::<Vec<_>>(),
                [1, 2, 10]
            );
        }
    }

    #[test]
    fn full_legacy_buffer_reclaims_repeats_before_eviction() {
        let events = burst();
        let mut legacy = events[2..].to_vec();
        for &event in &events[..2] {
            assert!(EditorialDesk::record_bounded(&mut legacy, event));
        }
        let mut desk = EditorialDesk::new();
        for event in legacy {
            desk.record_event(event);
        }
        assert_eq!(surviving_event_ids(&desk), [1, 2, 34]);
    }

    #[test]
    fn editorial_desk_full_buffer_eviction_is_permutation_invariant_across_days_and_caps() {
        // Construct > 32 candidates spanning multiple days, including explicit
        // 1,000-cap ties (uncapped 1,150 vs 1,000 on day 1) that would flip
        // depending on whether a later-day event arrived before or after eviction.
        let mut candidates = Vec::with_capacity(40);
        // Two day-1 events that both cap at 1,000 on day 1, but diverge after decay:
        // id=200 has uncapped gross 1,150 (GogaiBulletin 950 + 200);
        // id=100 has uncapped gross 1,000 (BridgeRepaired 900 + 100).
        candidates.push(make_event(
            200,
            1,
            50,
            BroadsheetTemplate::GogaiBulletin,
            1,
            100,
            true,
        ));
        candidates.push(make_event(
            100,
            1,
            50,
            BroadsheetTemplate::BridgeRepaired,
            2,
            50,
            false,
        ));
        // 30 more day-1 events with varying templates/magnitudes (some also hitting 1,000 cap).
        for i in 0u64..30 {
            let tpl = BroadsheetTemplate::ALL[(i as usize) % BroadsheetTemplate::ALL.len()];
            candidates.push(make_event(
                300 + i,
                1,
                10 + i,
                tpl,
                (10 + i) as u32,
                ((i * 17) % 120) as u16,
                i % 5 == 0,
            ));
        }
        // 8 later-day events (days 2 and 3) that shift max observed day when inserted early vs late.
        for i in 0u64..8 {
            candidates.push(make_event(
                500 + i,
                2 + (i % 2),
                200 + i,
                BroadsheetTemplate::CraftMasterwork,
                (100 + i) as u32,
                (i * 15) as u16,
                false,
            ));
        }
        assert_eq!(candidates.len(), 40);

        let mut rotated = candidates.clone();
        rotated.rotate_left(17);

        let mut interleaved = Vec::with_capacity(candidates.len());
        for i in 0..(candidates.len() / 2) {
            interleaved.push(candidates[candidates.len() - 1 - i]);
            interleaved.push(candidates[i]);
        }

        let permutations: [&[EditorialEvent]; 4] = [
            &candidates,
            &candidates.iter().copied().rev().collect::<Vec<_>>(),
            &rotated,
            &interleaved,
        ];

        let mut baseline_ids: Option<Vec<u64>> = None;
        let mut baseline_headlines: Option<HeadlineList> = None;

        for perm in permutations {
            let mut desk = EditorialDesk::new();
            let (_, alloc) = allocated(|| {
                for &ev in perm {
                    let _ = desk.record_event(ev);
                }
            });
            assert_eq!(alloc.calls, 0);
            assert_eq!(alloc.bytes, 0);
            assert_eq!(desk.candidate_count(), MAX_EDITORIAL_CANDIDATES);

            let ids = surviving_event_ids(&desk);
            let mut out = HeadlineList::new();
            desk.select_top_headlines(3, false, 1, &mut out);

            if let Some(ref expected_ids) = baseline_ids {
                assert_eq!(&ids, expected_ids);
            } else {
                baseline_ids = Some(ids);
            }
            if let Some(ref expected_out) = baseline_headlines {
                assert_eq!(&out, expected_out);
            } else {
                baseline_headlines = Some(out);
            }
        }
    }

    #[test]
    fn failed_archive_insertion_leaves_editorial_desk_unchanged() {
        let mut desk = EditorialDesk::new();
        // Record one stale event (day 1) and one current event (day 5).
        assert!(desk.record_event(make_event(
            1,
            1,
            10,
            BroadsheetTemplate::StormShelter,
            1,
            10,
            false,
        )));
        assert!(desk.record_event(make_event(
            2,
            5,
            20,
            BroadsheetTemplate::BridgeRepaired,
            2,
            60,
            true,
        )));

        // Pre-populate archive with issue #5 so inserting issue #1 fails NonMonotonicArchiveOrder.
        let mut archive = BroadsheetArchive::new();
        let existing_headlines = HeadlineList::from_slice(&[HeadlineEntry {
            template: BroadsheetTemplate::ArcResolved,
            subject: 9,
            secondary: 0,
            value: 0,
            salience: 850,
        }])
        .unwrap();
        archive
            .push(BroadsheetIssue {
                issue: 5,
                day: 4,
                region: [0, 0],
                edition: EditionKind::Daily,
                headlines: existing_headlines,
            })
            .unwrap();

        let desk_before = desk.clone();
        let err = desk
            .publish_daily_into_archive([0, 0], 5, &mut archive)
            .unwrap_err();
        assert_eq!(
            err,
            EditorialError::Chronicle(ChronicleError::NonMonotonicArchiveOrder {
                previous: 5,
                current: 1,
            })
        );
        // Issue number, daily publication allowance, and stale candidates must remain untouched.
        assert_eq!(desk, desk_before);
        assert_eq!(desk.next_issue_number(), 1);
        assert_eq!(desk.candidate_count(), 2);

        // Retrying on the SAME day against a valid empty archive succeeds with issue #1.
        let mut fresh_archive = BroadsheetArchive::new();
        let published = desk
            .publish_daily_into_archive([0, 0], 5, &mut fresh_archive)
            .unwrap();
        assert_eq!(published.issue, 1);
        assert_eq!(desk.next_issue_number(), 2);
        assert_eq!(fresh_archive.len(), 1);
        // Daily allowance is now consumed after the successful commit.
        assert_eq!(
            desk.publish_daily_into_archive([0, 0], 5, &mut fresh_archive),
            Err(EditorialError::DailyAlreadyPublished { day: 5 })
        );
    }

    #[test]
    fn omiyage_and_distance_handle_full_i64_coordinate_domain_without_overflow() {
        // Extreme i64::MIN / i64::MAX diagonal and axial spans saturate cleanly to u64::MAX.
        assert_eq!(
            region_distance_q4([i64::MIN, i64::MIN], [i64::MAX, i64::MAX]),
            u64::MAX
        );
        assert_eq!(region_distance_q4([i64::MIN, 0], [i64::MAX, 0]), u64::MAX);
        assert_eq!(region_distance_q4([0, i64::MIN], [0, i64::MAX]), u64::MAX);
        // Exact pre-squaring saturation threshold: dx = 2^62 - 1 is exact (u64::MAX - 3),
        // while dx = 2^62 and diagonal (2^62 - 1, 2^62 - 1) saturate cleanly to u64::MAX.
        let max_exact_axis = (1i64 << 62) - 1;
        assert_eq!(
            region_distance_q4([0, 0], [max_exact_axis, 0]),
            u64::MAX - 3
        );
        assert_eq!(region_distance_q4([0, 0], [1i64 << 62, 0]), u64::MAX);
        assert_eq!(
            region_distance_q4([0, 0], [max_exact_axis, max_exact_axis]),
            u64::MAX
        );
        // Relative distances near i64::MIN stay exact.
        assert_eq!(
            region_distance_q4([i64::MIN, i64::MIN], [i64::MIN + 3, i64::MIN + 4]),
            20
        );
        // Integer floor square root at u128::MAX stays exact without overflow.
        assert_eq!(isqrt_u128(u128::MAX), u128::from(u64::MAX));

        // omiyage_goodwill_bonus_bp stays panic-free, symmetric, and bounded over i64 extremes.
        let extreme_cross =
            omiyage_goodwill_bonus_bp([i64::MIN, i64::MIN], [i64::MAX, i64::MAX], false, 0);
        let extreme_same =
            omiyage_goodwill_bonus_bp([i64::MIN, i64::MIN], [i64::MAX, i64::MAX], true, 0);
        assert!(extreme_cross <= MAX_OMIYAGE_BONUS_BP);
        assert_eq!(extreme_cross - extreme_same, CROSS_BIOME_NOVELTY_BP);
        assert_eq!(
            omiyage_goodwill_bonus_bp([i64::MAX, i64::MAX], [i64::MIN, i64::MIN], false, 0),
            extreme_cross
        );
        assert_eq!(
            omiyage_goodwill_bonus_bp([i64::MIN, i64::MIN], [i64::MAX, i64::MAX], false, u32::MAX),
            0
        );

        // Checked deserialization on OmiyageGiftTracker rejects zero counts, unsorted keys, and unknown fields.
        assert!(serde_json::from_str::<OmiyageGiftTracker>(r#"{"entries":[],"extra":1}"#).is_err());
        let zero_count = r#"{"entries":[{"key":{"origin_biome":"CoastalMist","origin_coords":[0,0],"item":"Pot"},"count":0}]}"#;
        assert!(serde_json::from_str::<OmiyageGiftTracker>(zero_count).is_err());
        let dup_keys = r#"{"entries":[{"key":{"origin_biome":"CoastalMist","origin_coords":[0,0],"item":"Pot"},"count":1},{"key":{"origin_biome":"CoastalMist","origin_coords":[0,0],"item":"Pot"},"count":2}]}"#;
        assert!(serde_json::from_str::<OmiyageGiftTracker>(dup_keys).is_err());
    }

    #[test]
    fn omiyage_rewards_distance_and_cross_biome_and_prevents_day78_saturation() {
        // Local same-biome gift has 0 bonus.
        assert_eq!(omiyage_goodwill_bonus_bp([0, 0], [0, 0], true, 0), 0);

        // Distance strictly increases bonus across short/medium/long ranges.
        let d0 = omiyage_goodwill_bonus_bp([0, 0], [0, 0], true, 0);
        let d1 = omiyage_goodwill_bonus_bp([0, 0], [1, 0], true, 0);
        let d4 = omiyage_goodwill_bonus_bp([0, 0], [4, 0], true, 0);
        let d12 = omiyage_goodwill_bonus_bp([0, 0], [12, 0], true, 0);
        assert!(d0 < d1 && d1 < d4 && d4 < d12);

        // Cross-biome specialty outranks same-biome at equal distance.
        let same = omiyage_goodwill_bonus_bp([0, 0], [4, 0], true, 0);
        let cross = omiyage_goodwill_bonus_bp([0, 0], [4, 0], false, 0);
        assert_eq!(cross - same, CROSS_BIOME_NOVELTY_BP);

        // Repeating the identical gift 78 times has strictly bounded cumulative bonus (< 2x first).
        let first = u64::from(omiyage_goodwill_bonus_bp([0, 0], [8, 6], false, 0));
        let mut cumulative = 0u64;
        let mut prev = u16::MAX;
        for repeat in 0u32..78 {
            let cur = omiyage_goodwill_bonus_bp([0, 0], [8, 6], false, repeat);
            assert!(cur <= prev);
            cumulative += u64::from(cur);
            prev = cur;
        }
        assert!(cumulative < first * 2);
        assert_eq!(omiyage_goodwill_bonus_bp([0, 0], [8, 6], false, 77), 0);

        // Overflow safety at extreme i64 / u32 bounds.
        let extreme =
            omiyage_goodwill_bonus_bp([i64::MIN, i64::MIN], [i64::MAX, i64::MAX], false, 0);
        assert!(extreme <= MAX_OMIYAGE_BONUS_BP);
        assert!(extreme > d12);
        assert_eq!(
            omiyage_goodwill_bonus_bp([i64::MIN, i64::MIN], [i64::MAX, i64::MAX], false, u32::MAX),
            0
        );

        // Tracker integrates cleanly with MeibutsuStamp and decays repeat deliveries.
        let mut tracker = OmiyageGiftTracker::new();
        assert_eq!(serde_json::to_string(&tracker).unwrap(), "{}");
        let origin_region = RegionId {
            seed: 42,
            x: 10,
            z: -5,
        };
        let recipient_region = RegionId {
            seed: 42,
            x: 0,
            z: 0,
        };
        let stamp = MeibutsuStamp::new(OriginBiome::CoastalMist, origin_region, 3);
        let b0 = tracker.record_gift(
            &stamp,
            ItemKind::HerbalTonic,
            recipient_region,
            OriginBiome::HighlandPine,
        );
        let b1 = tracker.record_gift(
            &stamp,
            ItemKind::HerbalTonic,
            recipient_region,
            OriginBiome::HighlandPine,
        );
        let b2 = tracker.record_gift(
            &stamp,
            ItemKind::HerbalTonic,
            recipient_region,
            OriginBiome::HighlandPine,
        );
        assert!(b0 > b1 && b1 > b2);
        assert!(tracker.is_valid());
        let tracker_json = serde_json::to_string(&tracker).unwrap();
        assert_eq!(
            serde_json::from_str::<OmiyageGiftTracker>(&tracker_json).unwrap(),
            tracker
        );
        let tracker_bin = crate::arc::postcard_wire::to_allocvec(&tracker).unwrap();
        assert_eq!(
            crate::arc::postcard_wire::from_bytes::<OmiyageGiftTracker>(&tracker_bin).unwrap(),
            tracker
        );
        assert_eq!(apply_omiyage_bonus(100, 5_000), 150);
        assert_eq!(
            apply_omiyage_bonus(u32::MAX, MAX_OMIYAGE_BONUS_BP),
            u32::MAX
        );
    }

    fn arb_template() -> impl Strategy<Value = BroadsheetTemplate> {
        prop::sample::select(&BroadsheetTemplate::ALL)
    }

    proptest! {
        #[test]
        fn omiyage_distance_monotonicity_repeat_decay_and_overflow_safety(
            ox in any::<i64>(),
            oz in any::<i64>(),
            rx in any::<i64>(),
            rz in any::<i64>(),
            same_biome in any::<bool>(),
            repeat in any::<u32>(),
            near_step in 0i64..=200,
            far_delta in 0i64..=200,
        ) {
            // 1. Overflow safety and hard cap across full i64 x u32 space.
            let bonus = omiyage_goodwill_bonus_bp([ox, oz], [rx, rz], same_biome, repeat);
            prop_assert!(bonus <= MAX_OMIYAGE_BONUS_BP);

            // 2. Symmetry of distance.
            let symmetric = omiyage_goodwill_bonus_bp([rx, rz], [ox, oz], same_biome, repeat);
            prop_assert_eq!(bonus, symmetric);

            // 3. Monotonicity in distance (non-decreasing as distance grows).
            let near = omiyage_goodwill_bonus_bp([0, 0], [near_step, 0], same_biome, repeat);
            let far = omiyage_goodwill_bonus_bp([0, 0], [near_step + far_delta, 0], same_biome, repeat);
            prop_assert!(far >= near);

            // 4. Cross-biome novelty never underperforms same-biome at equal distance/repeat.
            let same_b = omiyage_goodwill_bonus_bp([ox, oz], [rx, rz], true, repeat);
            let diff_b = omiyage_goodwill_bonus_bp([ox, oz], [rx, rz], false, repeat);
            prop_assert!(diff_b >= same_b);

            // 5. Monotonic repeat-gift diminishing returns.
            let next_repeat = repeat.saturating_add(1);
            let next_bonus = omiyage_goodwill_bonus_bp([ox, oz], [rx, rz], same_biome, next_repeat);
            prop_assert!(next_bonus <= bonus);
            if bonus > 0 && repeat < u32::MAX {
                prop_assert!(next_bonus < bonus);
            }
        }

        #[test]
        fn editorial_desk_selection_is_order_independent(
            events_data in prop::collection::vec(
                (1u64..=10_000, 0u64..=5, 0u64..=50_000, arb_template(), 0u32..=20, 0u16..=500, any::<bool>()),
                1..=64
            )
        ) {
            let mut unique_events = Vec::new();
            let mut seen_ids = std::collections::BTreeSet::new();
            for (id, day, tick, tpl, subject, mag, urgent) in events_data {
                if seen_ids.insert(id) {
                    unique_events.push(make_event(id, day, tick, tpl, subject, mag, urgent));
                }
            }

            let mut desk_a = EditorialDesk::new();
            for &ev in &unique_events {
                desk_a.record_event(ev);
            }
            let mut desk_b = EditorialDesk::new();
            for &ev in unique_events.iter().rev() {
                desk_b.record_event(ev);
            }

            prop_assert_eq!(surviving_event_ids(&desk_a), surviving_event_ids(&desk_b));
            let mut out_a = HeadlineList::new();
            let mut out_b = HeadlineList::new();
            desk_a.select_top_headlines(5, false, 1, &mut out_a);
            desk_b.select_top_headlines(5, false, 1, &mut out_b);
            prop_assert_eq!(out_a, out_b);
        }
    }
}
