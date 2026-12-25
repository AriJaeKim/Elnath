//! Satoyama tea garden plots seam (`TendPlot` + midnight catch-up).
use super::*;
use elnath_core::agronomy::{Cultivar, TeaPlot};
use std::collections::BTreeMap;

/// Maximum terraced tea plots per region.
pub const MAX_REGION_PLOTS: usize = 8;

/// Player gardening action submitted via [`RegionIntent::TendPlot`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PlotAction {
    Plant(Cultivar),
    Water,
    Mulch,
    Shade(bool),
    Prune,
    Harvest,
}

/// Persistent regional tea garden plots (omitted when empty).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plots {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub plots: BTreeMap<u8, TeaPlot>,
}

impl Plots {
    pub fn is_empty(&self) -> bool {
        self.plots.is_empty()
    }

    pub fn valid(&self, day: u64) -> bool {
        self.plots.len() <= MAX_REGION_PLOTS
            && self.plots.iter().all(|(&slot, plot)| {
                usize::from(slot) < MAX_REGION_PLOTS && u64::from(plot.last_updated_day()) <= day
            })
    }
}

/// Public plots board summary for Wave 1 `N0` protocol wiring.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlotsView {
    pub plots: Vec<(u8, TeaPlot)>,
}

pub(super) fn check(
    _sim: &Simulation,
    _actor: usize,
    plot: u8,
    _action: PlotAction,
) -> Result<(), &'static str> {
    if usize::from(plot) >= MAX_REGION_PLOTS {
        return Err("Plot index out of range");
    }
    Err(NOT_YET_IMPLEMENTED)
}

pub(super) fn apply(_plots: &mut Plots, _actor: usize, _plot: u8, _action: PlotAction) {}

/// Midnight plot advancement hook. Returns `true` if `plots` changed.
pub(super) fn midnight(_plots: &mut Plots, _day: u64) -> bool {
    false
}

pub fn view(plots: &Plots) -> PlotsView {
    PlotsView {
        plots: plots.plots.iter().map(|(&k, &v)| (k, v)).collect(),
    }
}
