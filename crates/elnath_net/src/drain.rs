//! Deterministic pure-integer 60-second graceful shard drain state machine.
//!
//! Progresses through:
//! `Active -> StopNewLogins -> FreezeOrderBook -> FlushCommitWorker -> DisconnectClean -> Drained`
//! within a 60-second (`3_600`-tick) budget while guaranteeing a strict commit
//! flush barrier (`0` lost items / `0` uncommitted transactions) before final
//! shutdown.

use elnath_core::TICKS_PER_SECOND;

/// Total graceful shard drain budget in authoritative simulation ticks (60 s at 60 Hz).
pub const DRAIN_BUDGET_TICKS: u32 = 60 * TICKS_PER_SECOND;

/// Default grace window for `StopNewLogins` before freezing the order book (5 s).
pub const DEFAULT_STOP_LOGINS_TICKS: u32 = 5 * TICKS_PER_SECOND;

/// Default grace window for `FreezeOrderBook` before entering commit flush (5 s).
pub const DEFAULT_FREEZE_ORDER_BOOK_TICKS: u32 = 5 * TICKS_PER_SECOND;

/// Default grace window for `DisconnectClean` before forcing remaining links closed (5 s).
pub const DEFAULT_DISCONNECT_GRACE_TICKS: u32 = 5 * TICKS_PER_SECOND;

/// Monotonic phases of a graceful shard drain.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DrainPhase {
    /// Normal live shard operation.
    Active,
    /// Reject all new logins/seat admissions while existing clients stay connected.
    StopNewLogins,
    /// Reject new market/order-book mutations while waiting for in-flight order ops to settle.
    FreezeOrderBook,
    /// Strict persistence barrier: poll `CommitWorker` until `0` uncommitted transactions remain.
    FlushCommitWorker,
    /// Disconnect remaining seated clients cleanly once all commits are durable.
    DisconnectClean,
    /// Terminal clean state: all commits confirmed durable, all clients disconnected, ready to exit.
    Drained,
    /// Terminal error state: commit persistence failed (permanent store refusal or
    /// worker fault); shard must NOT report clean durability or exit with success.
    Failed,
}

/// High-level outcome of a graceful shard drain.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DrainOutcome {
    /// Shard is live or drain is still in progress.
    Pending,
    /// All commits confirmed durable and all clients disconnected cleanly.
    Drained,
    /// Commit persistence failed (permanent store refusal or worker fault).
    Failed,
}

/// Pure-integer tick budget configuration for [`DrainController`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DrainConfig {
    /// Hard total drain budget in ticks (`3_600` = 60 s at 60 Hz).
    pub total_budget_ticks: u32,
    /// Ticks spent in `StopNewLogins` before moving to `FreezeOrderBook`.
    pub stop_logins_ticks: u32,
    /// Ticks spent in `FreezeOrderBook` before moving to `FlushCommitWorker`.
    pub freeze_order_book_ticks: u32,
    /// Grace ticks in `DisconnectClean` before requesting forced closure of remaining links.
    pub disconnect_grace_ticks: u32,
}

impl Default for DrainConfig {
    fn default() -> Self {
        Self {
            total_budget_ticks: DRAIN_BUDGET_TICKS,
            stop_logins_ticks: DEFAULT_STOP_LOGINS_TICKS,
            freeze_order_book_ticks: DEFAULT_FREEZE_ORDER_BOOK_TICKS,
            disconnect_grace_ticks: DEFAULT_DISCONNECT_GRACE_TICKS,
        }
    }
}

/// Live shard observations passed into [`DrainController::advance`] once per tick.
/// All fields are pure integer / boolean snapshots — no wall-clock reads.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DrainStatus {
    /// Uncommitted transactions still queued or in-flight in `CommitWorker`.
    pub pending_commits: usize,
    /// Transactions permanently refused by the transactional store (`RepairCommits::stats().refused`).
    pub refused_commits: u64,
    /// In-flight market / order-book mutations still settling.
    pub pending_order_book_ops: usize,
    /// Currently connected seated clients.
    pub connected_clients: usize,
    /// True if the commit worker thread has already terminated unexpectedly.
    pub commit_worker_stopped: bool,
}

/// Deterministic, pure-integer graceful shard drain controller.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DrainController {
    phase: DrainPhase,
    config: DrainConfig,
    started_at_tick: Option<u64>,
    elapsed_ticks: u32,
    phase_ticks: u32,
    refused_logins: u64,
    frozen_orders_rejected: u64,
    disconnected_clients: u64,
    refused_commits: u64,
    commits_flushed: bool,
    budget_exceeded: bool,
    commit_worker_fault: bool,
}

impl Default for DrainController {
    fn default() -> Self {
        Self::new()
    }
}

impl DrainController {
    /// Create a controller in [`DrainPhase::Active`] with the standard 60 s budget.
    pub fn new() -> Self {
        Self::with_config(DrainConfig::default())
    }

    /// Create a controller in [`DrainPhase::Active`] with an explicit integer tick config.
    pub fn with_config(config: DrainConfig) -> Self {
        Self {
            phase: DrainPhase::Active,
            config,
            started_at_tick: None,
            elapsed_ticks: 0,
            phase_ticks: 0,
            refused_logins: 0,
            frozen_orders_rejected: 0,
            disconnected_clients: 0,
            refused_commits: 0,
            commits_flushed: false,
            budget_exceeded: false,
            commit_worker_fault: false,
        }
    }

    /// Start graceful drain from `current_tick`.
    ///
    /// Idempotent: calling `initiate` again while already draining or drained is a
    /// no-op and returns `false` without resetting progress or regressing phase.
    pub fn initiate(&mut self, current_tick: u64) -> bool {
        if self.phase != DrainPhase::Active {
            return false;
        }
        self.phase = DrainPhase::StopNewLogins;
        self.started_at_tick = Some(current_tick);
        self.elapsed_ticks = 0;
        self.phase_ticks = 0;
        true
    }

    /// Start graceful drain with an explicit config if still `Active`.
    ///
    /// Idempotent: if already draining or drained, keeps the active config and
    /// state and returns `false`.
    pub fn initiate_with_config(&mut self, current_tick: u64, config: DrainConfig) -> bool {
        if self.phase != DrainPhase::Active {
            return false;
        }
        self.config = config;
        self.initiate(current_tick)
    }

    /// Current phase of the drain state machine.
    pub fn phase(&self) -> DrainPhase {
        self.phase
    }

    /// Active integer tick configuration.
    pub fn config(&self) -> DrainConfig {
        self.config
    }

    /// Zone tick at which drain was initiated, or `None` while `Active`.
    pub fn started_at_tick(&self) -> Option<u64> {
        self.started_at_tick
    }

    /// Integer ticks elapsed since drain began (frozen once `Drained`).
    pub fn elapsed_ticks(&self) -> u32 {
        self.elapsed_ticks
    }

    /// Integer ticks remaining in the configured budget (`0` once exhausted).
    pub fn remaining_budget_ticks(&self) -> u32 {
        self.config
            .total_budget_ticks
            .saturating_sub(self.elapsed_ticks)
    }

    /// True once drain has been initiated and has not yet completed or failed.
    pub fn is_draining(&self) -> bool {
        !matches!(
            self.phase,
            DrainPhase::Active | DrainPhase::Drained | DrainPhase::Failed
        )
    }

    /// True once the shard has reached [`DrainPhase::Drained`].
    pub fn is_drained(&self) -> bool {
        self.phase == DrainPhase::Drained
    }

    /// True once drain has terminated in [`DrainPhase::Failed`].
    pub fn is_failed(&self) -> bool {
        self.phase == DrainPhase::Failed
    }

    /// Current high-level drain outcome.
    pub fn outcome(&self) -> DrainOutcome {
        match self.phase {
            DrainPhase::Drained => DrainOutcome::Drained,
            DrainPhase::Failed => DrainOutcome::Failed,
            _ => DrainOutcome::Pending,
        }
    }

    /// Permanent store commit refusals observed during drain.
    pub fn refused_commits(&self) -> u64 {
        self.refused_commits
    }

    /// False once drain enters `StopNewLogins` or any later phase.
    pub fn accepts_new_logins(&self) -> bool {
        self.phase == DrainPhase::Active
    }

    /// True from `FreezeOrderBook` onward; blocks new market/order-book mutations.
    pub fn order_book_frozen(&self) -> bool {
        self.phase >= DrainPhase::FreezeOrderBook
    }

    /// True from `FreezeOrderBook` onward; blocks all commit-producing actions
    /// (expedition repairs and market/order-book mutations) before `FlushCommitWorker`.
    pub fn commits_frozen(&self) -> bool {
        self.phase >= DrainPhase::FreezeOrderBook
    }

    /// True once `FlushCommitWorker` has confirmed `0` pending commits and `0` failures.
    pub fn commits_flushed(&self) -> bool {
        self.commits_flushed
    }

    /// True if drain reached the end of `total_budget_ticks` while a safety barrier
    /// (such as pending commits) prevented completion.
    pub fn budget_exceeded(&self) -> bool {
        self.budget_exceeded
    }

    /// True if the commit worker stopped unexpectedly or refused a commit during drain.
    pub fn commit_worker_fault(&self) -> bool {
        self.commit_worker_fault
    }

    /// True when the server should close remaining connected links in `DisconnectClean`.
    /// Never true if commits are not confirmed flushed (`pending_commits > 0` or failure).
    pub fn should_disconnect_clients(&self) -> bool {
        self.phase == DrainPhase::DisconnectClean
            && self.commits_flushed
            && (self.phase_ticks >= self.config.disconnect_grace_ticks
                || self.elapsed_ticks >= self.config.total_budget_ticks)
    }

    /// Count of new logins rejected because the shard was draining.
    pub fn refused_logins(&self) -> u64 {
        self.refused_logins
    }

    /// Count of order-book / market intents rejected while the order book was frozen.
    pub fn frozen_orders_rejected(&self) -> u64 {
        self.frozen_orders_rejected
    }

    /// Count of clients cleanly disconnected by the drain controller.
    pub fn disconnected_clients(&self) -> u64 {
        self.disconnected_clients
    }

    pub fn record_login_refused(&mut self) {
        self.refused_logins = self.refused_logins.saturating_add(1);
    }

    pub fn record_frozen_order_rejected(&mut self) {
        self.frozen_orders_rejected = self.frozen_orders_rejected.saturating_add(1);
    }

    pub fn record_client_disconnected(&mut self) {
        self.disconnected_clients = self.disconnected_clients.saturating_add(1);
    }

    fn enter(&mut self, next: DrainPhase) {
        self.phase = next;
        self.phase_ticks = 0;
    }

    /// Advance the state machine by one simulation tick using the live shard snapshot.
    ///
    /// Returns the resulting [`DrainPhase`]. Never skips the `FlushCommitWorker`
    /// barrier while `status.pending_commits > 0`, rechecks outstanding commits
    /// in `DisconnectClean` before both disconnect and final `Drained` exit,
    /// and transitions to [`DrainPhase::Failed`] on permanent commit refusals
    /// or unexpected worker death.
    pub fn advance(&mut self, status: DrainStatus) -> DrainPhase {
        if matches!(
            self.phase,
            DrainPhase::Active | DrainPhase::Drained | DrainPhase::Failed
        ) {
            return self.phase;
        }
        self.elapsed_ticks = self.elapsed_ticks.saturating_add(1);
        self.phase_ticks = self.phase_ticks.saturating_add(1);

        match self.phase {
            DrainPhase::StopNewLogins => {
                if self.phase_ticks >= self.config.stop_logins_ticks {
                    self.enter(DrainPhase::FreezeOrderBook);
                }
            }
            DrainPhase::FreezeOrderBook => {
                if self.phase_ticks >= self.config.freeze_order_book_ticks
                    && status.pending_order_book_ops == 0
                {
                    self.enter(DrainPhase::FlushCommitWorker);
                } else if self.elapsed_ticks >= self.config.total_budget_ticks {
                    self.budget_exceeded = true;
                }
            }
            DrainPhase::FlushCommitWorker => {
                if status.refused_commits > 0 || status.commit_worker_stopped {
                    self.commits_flushed = false;
                    self.refused_commits = status.refused_commits;
                    self.commit_worker_fault |= status.commit_worker_stopped;
                    self.enter(DrainPhase::Failed);
                } else if status.pending_commits == 0 {
                    self.commits_flushed = true;
                    self.enter(DrainPhase::DisconnectClean);
                } else if self.elapsed_ticks >= self.config.total_budget_ticks {
                    self.budget_exceeded = true;
                }
            }
            DrainPhase::DisconnectClean => {
                if status.refused_commits > 0 || status.commit_worker_stopped {
                    self.commits_flushed = false;
                    self.refused_commits = status.refused_commits;
                    self.commit_worker_fault |= status.commit_worker_stopped;
                    self.enter(DrainPhase::Failed);
                } else if status.pending_commits > 0 {
                    self.commits_flushed = false;
                    if self.elapsed_ticks >= self.config.total_budget_ticks {
                        self.budget_exceeded = true;
                    }
                } else {
                    self.commits_flushed = true;
                    if status.connected_clients == 0 {
                        self.enter(DrainPhase::Drained);
                    } else if self.elapsed_ticks >= self.config.total_budget_ticks {
                        self.budget_exceeded = true;
                    }
                }
            }
            DrainPhase::Active | DrainPhase::Drained | DrainPhase::Failed => {}
        }

        self.phase
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normal_60s_drain_progresses_through_all_phases_within_budget() {
        let mut drain = DrainController::new();
        assert_eq!(drain.phase(), DrainPhase::Active);
        assert!(drain.accepts_new_logins());
        assert!(!drain.order_book_frozen());
        assert!(!drain.is_draining());
        assert!(!drain.is_drained());
        assert_eq!(drain.remaining_budget_ticks(), DRAIN_BUDGET_TICKS);

        assert!(drain.initiate(100));
        assert_eq!(drain.phase(), DrainPhase::StopNewLogins);
        assert_eq!(drain.started_at_tick(), Some(100));
        assert!(!drain.accepts_new_logins());
        assert!(!drain.order_book_frozen());
        assert!(drain.is_draining());

        // Phase 1: StopNewLogins (300 ticks).
        for _ in 0..DEFAULT_STOP_LOGINS_TICKS - 1 {
            assert_eq!(
                drain.advance(DrainStatus {
                    pending_commits: 2,
                    refused_commits: 0,
                    pending_order_book_ops: 0,
                    connected_clients: 3,
                    commit_worker_stopped: false,
                }),
                DrainPhase::StopNewLogins
            );
        }
        assert_eq!(
            drain.advance(DrainStatus {
                pending_commits: 2,
                refused_commits: 0,
                pending_order_book_ops: 0,
                connected_clients: 3,
                commit_worker_stopped: false,
            }),
            DrainPhase::FreezeOrderBook
        );
        assert!(drain.order_book_frozen());
        assert!(drain.commits_frozen());

        // Phase 2: FreezeOrderBook (300 ticks).
        for _ in 0..DEFAULT_FREEZE_ORDER_BOOK_TICKS - 1 {
            assert_eq!(
                drain.advance(DrainStatus {
                    pending_commits: 2,
                    refused_commits: 0,
                    pending_order_book_ops: 0,
                    connected_clients: 3,
                    commit_worker_stopped: false,
                }),
                DrainPhase::FreezeOrderBook
            );
        }
        assert_eq!(
            drain.advance(DrainStatus {
                pending_commits: 2,
                refused_commits: 0,
                pending_order_book_ops: 0,
                connected_clients: 3,
                commit_worker_stopped: false,
            }),
            DrainPhase::FlushCommitWorker
        );

        // Phase 3: FlushCommitWorker holds until pending_commits == 0.
        for _ in 0..120 {
            assert_eq!(
                drain.advance(DrainStatus {
                    pending_commits: 2,
                    refused_commits: 0,
                    pending_order_book_ops: 0,
                    connected_clients: 3,
                    commit_worker_stopped: false,
                }),
                DrainPhase::FlushCommitWorker
            );
            assert!(!drain.commits_flushed());
        }
        assert_eq!(
            drain.advance(DrainStatus {
                pending_commits: 0,
                refused_commits: 0,
                pending_order_book_ops: 0,
                connected_clients: 3,
                commit_worker_stopped: false,
            }),
            DrainPhase::DisconnectClean
        );
        assert!(drain.commits_flushed());

        // Phase 4: DisconnectClean waits for grace or clients leaving.
        for _ in 0..DEFAULT_DISCONNECT_GRACE_TICKS - 1 {
            assert_eq!(
                drain.advance(DrainStatus {
                    pending_commits: 0,
                    refused_commits: 0,
                    pending_order_book_ops: 0,
                    connected_clients: 3,
                    commit_worker_stopped: false,
                }),
                DrainPhase::DisconnectClean
            );
            assert!(!drain.should_disconnect_clients());
        }
        assert_eq!(
            drain.advance(DrainStatus {
                pending_commits: 0,
                refused_commits: 0,
                pending_order_book_ops: 0,
                connected_clients: 3,
                commit_worker_stopped: false,
            }),
            DrainPhase::DisconnectClean
        );
        assert!(drain.should_disconnect_clients());

        // Once clients disconnect cleanly, transitions to Drained within 3,600 ticks.
        assert_eq!(
            drain.advance(DrainStatus {
                pending_commits: 0,
                refused_commits: 0,
                pending_order_book_ops: 0,
                connected_clients: 0,
                commit_worker_stopped: false,
            }),
            DrainPhase::Drained
        );
        assert!(drain.is_drained());
        assert_eq!(drain.outcome(), DrainOutcome::Drained);
        assert!(!drain.is_draining());
        assert!(!drain.budget_exceeded());
        assert!(drain.elapsed_ticks() <= DRAIN_BUDGET_TICKS);
        let finished_ticks = drain.elapsed_ticks();
        // Further ticks after Drained are strict no-ops.
        assert_eq!(drain.advance(DrainStatus::default()), DrainPhase::Drained);
        assert_eq!(drain.elapsed_ticks(), finished_ticks);
    }

    #[test]
    fn duplicate_drain_initiation_is_idempotent() {
        let mut drain = DrainController::with_config(DrainConfig {
            total_budget_ticks: 600,
            stop_logins_ticks: 2,
            freeze_order_book_ticks: 2,
            disconnect_grace_ticks: 2,
        });
        assert!(drain.initiate(50));
        assert!(!drain.initiate(51));
        assert_eq!(drain.started_at_tick(), Some(50));

        // Advance into FreezeOrderBook and call initiate again; must not reset or regress.
        drain.advance(DrainStatus::default());
        drain.advance(DrainStatus::default());
        assert_eq!(drain.phase(), DrainPhase::FreezeOrderBook);
        assert!(!drain.initiate(999));
        assert!(!drain.initiate_with_config(999, DrainConfig::default()));
        assert_eq!(drain.phase(), DrainPhase::FreezeOrderBook);
        assert_eq!(drain.started_at_tick(), Some(50));
        assert_eq!(drain.elapsed_ticks(), 2);
        assert_eq!(drain.config().total_budget_ticks, 600);
    }

    #[test]
    fn flush_barrier_never_drops_uncommitted_transactions_past_budget() {
        let mut drain = DrainController::with_config(DrainConfig {
            total_budget_ticks: 20,
            stop_logins_ticks: 2,
            freeze_order_book_ticks: 2,
            disconnect_grace_ticks: 2,
        });
        assert!(drain.initiate(0));
        let busy = DrainStatus {
            pending_commits: 1,
            refused_commits: 0,
            pending_order_book_ops: 0,
            connected_clients: 1,
            commit_worker_stopped: false,
        };
        for _ in 0..30 {
            drain.advance(busy);
        }
        // Barrier held past budget: never skipped to DisconnectClean or Drained!
        assert_eq!(drain.phase(), DrainPhase::FlushCommitWorker);
        assert!(!drain.commits_flushed());
        assert!(drain.budget_exceeded());
        assert_eq!(drain.remaining_budget_ticks(), 0);

        // Once the commit finally settles, drain finishes cleanly with 0 lost items.
        assert_eq!(
            drain.advance(DrainStatus {
                pending_commits: 0,
                refused_commits: 0,
                pending_order_book_ops: 0,
                connected_clients: 1,
                commit_worker_stopped: false,
            }),
            DrainPhase::DisconnectClean
        );
        assert!(drain.commits_flushed());
        assert!(drain.should_disconnect_clients());
        assert_eq!(drain.advance(DrainStatus::default()), DrainPhase::Drained);
    }

    #[test]
    fn disconnect_clean_blocks_disconnect_and_exit_if_new_commits_appear() {
        let mut drain = DrainController::with_config(DrainConfig {
            total_budget_ticks: 40,
            stop_logins_ticks: 1,
            freeze_order_book_ticks: 1,
            disconnect_grace_ticks: 1,
        });
        assert!(drain.initiate(0));
        assert_eq!(
            drain.advance(DrainStatus::default()),
            DrainPhase::FreezeOrderBook
        );
        assert_eq!(
            drain.advance(DrainStatus::default()),
            DrainPhase::FlushCommitWorker
        );
        assert_eq!(
            drain.advance(DrainStatus {
                connected_clients: 1,
                ..DrainStatus::default()
            }),
            DrainPhase::DisconnectClean
        );
        // Suddenly a pending commit appears during DisconnectClean: must NOT disconnect or drain!
        assert_eq!(
            drain.advance(DrainStatus {
                pending_commits: 1,
                connected_clients: 1,
                ..DrainStatus::default()
            }),
            DrainPhase::DisconnectClean
        );
        assert!(!drain.commits_flushed());
        assert!(!drain.should_disconnect_clients());
        // Even if connected_clients drops to 0, pending_commits > 0 blocks Drained!
        assert_eq!(
            drain.advance(DrainStatus {
                pending_commits: 1,
                connected_clients: 0,
                ..DrainStatus::default()
            }),
            DrainPhase::DisconnectClean
        );
        assert!(!drain.is_drained());
        // Once pending_commits settles to 0, drain finishes cleanly.
        assert_eq!(drain.advance(DrainStatus::default()), DrainPhase::Drained);
        assert_eq!(drain.outcome(), DrainOutcome::Drained);
    }

    #[test]
    fn permanent_commit_refusal_or_worker_fault_transitions_to_failed_never_drained() {
        for status in [
            DrainStatus {
                pending_commits: 0,
                refused_commits: 1,
                pending_order_book_ops: 0,
                connected_clients: 0,
                commit_worker_stopped: false,
            },
            DrainStatus {
                pending_commits: 1,
                refused_commits: 0,
                pending_order_book_ops: 0,
                connected_clients: 0,
                commit_worker_stopped: true,
            },
        ] {
            let mut drain = DrainController::with_config(DrainConfig {
                total_budget_ticks: 40,
                stop_logins_ticks: 1,
                freeze_order_book_ticks: 1,
                disconnect_grace_ticks: 1,
            });
            assert!(drain.initiate(0));
            assert_eq!(
                drain.advance(DrainStatus::default()),
                DrainPhase::FreezeOrderBook
            );
            assert_eq!(
                drain.advance(DrainStatus::default()),
                DrainPhase::FlushCommitWorker
            );
            assert_eq!(drain.advance(status), DrainPhase::Failed);
            assert!(drain.is_failed());
            assert!(!drain.is_drained());
            assert!(!drain.is_draining());
            assert!(!drain.commits_flushed());
            assert_eq!(drain.outcome(), DrainOutcome::Failed);
            // Terminal: further ticks remain Failed and never become Drained.
            assert_eq!(drain.advance(DrainStatus::default()), DrainPhase::Failed);
        }
    }
}
