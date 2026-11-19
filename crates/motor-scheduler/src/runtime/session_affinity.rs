// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Session-to-instance affinity table for endpoint stickiness.
//!
//! Ported from `motor/coordinator/scheduler/runtime/session_affinity.py`
//! (frozen Python reference `bed3374c`) and its shared-memory sibling
//! [`super::session_affinity_shared`].
//!
//! Motor's KV-cache affinity is content-prefix driven; when the prefix hash
//! misses, or a spreading policy scatters a session's requests across
//! instances, the engine-side prefix cache stops hitting and prefill is
//! recomputed. The affinity table adds endpoint stickiness on top: once a
//! request of a session has been scheduled onto an instance, later requests
//! carrying the same session id are pinned back onto it.
//!
//! Rules kept verbatim from the reference:
//!
//! * entries are keyed by `(role, session_id)`, so a prefill pin never leaks
//!   into the decode pool;
//! * an entry stores the request's `session.epoch`; a later epoch bump
//!   invalidates the pin (`Epoch` outcome) instead of reusing stale KV;
//! * a missing own pin falls back to the parent session's pin for the same
//!   role;
//! * pins are only applied when the target is still in the eligible pool
//!   (and not circuit-broken); a stale pin is dropped, never fails a request;
//! * the table is bounded and evicts the least-recently-used entry.

use std::collections::{BTreeMap, BTreeSet};
use std::io;

use super::session_affinity_shared::SharedSessionAffinityTable;
pub use super::session_affinity_shared::{SessionPin, DEFAULT_MAX_ENTRIES};

/// Environment flag that enables the affinity table (`AFFINITY_ENV_FLAG`).
pub const AFFINITY_ENV_FLAG: &str = "MOTOR_SESSION_AFFINITY";
/// Optional entry bound (`AFFINITY_MAX_ENV`).
pub const AFFINITY_MAX_ENV: &str = "MOTOR_SESSION_AFFINITY_MAX";
/// Cross-process table flag (`AFFINITY_SHARED_ENV_FLAG`).
pub const AFFINITY_SHARED_ENV_FLAG: &str = "MOTOR_SESSION_AFFINITY_SHARED";
/// Shared-memory key (`AFFINITY_SHM_KEY_ENV`).
pub const AFFINITY_SHM_KEY_ENV: &str = "MOTOR_SESSION_AFFINITY_SHM_KEY";
/// Placement mode (`AFFINITY_PLACEMENT_ENV`).
pub const AFFINITY_PLACEMENT_ENV: &str = "MOTOR_SESSION_AFFINITY_PLACEMENT";
/// Route override (`AFFINITY_ROUTE_ENV`).
pub const AFFINITY_ROUTE_ENV: &str = "MOTOR_SESSION_AFFINITY_ROUTE";

/// Placement mode for decisions that create a NEW pin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlacementMode {
    /// Default: fall through to the normal scheduling policy.
    Policy,
    /// Pick the least-sticky-loaded instance so fresh sessions spread out.
    Balanced,
}

impl PlacementMode {
    /// Frozen mode string used by the reference.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Policy => "policy",
            Self::Balanced => "balanced",
        }
    }
}

/// Outcome of a pin resolution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AffinityOutcome {
    /// The session's own pin was applied.
    Hit,
    /// The parent session's pin was propagated.
    Parent,
    /// No usable pin existed; the normal policy decides.
    Fresh,
    /// The own pin pointed at an instance that left the pool / is broken.
    Stale,
    /// The own pin was invalidated by a `session.epoch` bump.
    Epoch,
    /// Affinity disabled or no session identity on the request.
    None,
}

impl AffinityOutcome {
    /// Frozen outcome string used by the reference.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Hit => "hit",
            Self::Parent => "parent",
            Self::Fresh => "fresh",
            Self::Stale => "stale",
            Self::Epoch => "epoch",
            Self::None => "none",
        }
    }

    /// Whether this outcome creates a new pin and re-runs placement.
    #[must_use]
    pub const fn creates_new_pin(self) -> bool {
        matches!(self, Self::Fresh | Self::Stale | Self::Epoch)
    }
}

/// Result of [`resolve_session_pin`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AffinityDecision {
    /// Chosen instance, or `None` when the normal policy decides.
    pub instance_id: Option<i64>,
    /// Why the decision was made.
    pub outcome: AffinityOutcome,
    /// Endpoint (DP rank) carried by the applied pin.
    pub endpoint_id: Option<i64>,
}

impl AffinityDecision {
    /// Build a decision without endpoint information.
    #[must_use]
    pub const fn new(instance_id: Option<i64>, outcome: AffinityOutcome) -> Self {
        Self {
            instance_id,
            outcome,
            endpoint_id: None,
        }
    }
}

#[derive(Debug)]
struct Entry {
    pin: SessionPin,
    tick: u64,
}

/// Bounded LRU mapping of `(role, session_id)` to a pinned instance.
#[derive(Debug)]
pub struct SessionAffinityTable {
    max_entries: usize,
    entries: std::collections::HashMap<(String, String), Entry>,
    tick: u64,
}

impl SessionAffinityTable {
    /// Build a table with the given entry bound (clamped to at least 1).
    #[must_use]
    pub fn new(max_entries: usize) -> Self {
        Self {
            max_entries: max_entries.max(1),
            entries: std::collections::HashMap::new(),
            tick: 0,
        }
    }

    /// Configured entry bound.
    #[must_use]
    pub const fn max_entries(&self) -> usize {
        self.max_entries
    }

    /// Number of stored pins.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the table is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    fn key(session_id: &str, role: &str) -> (String, String) {
        (role.to_string(), session_id.to_string())
    }

    fn touch(&mut self, key: &(String, String)) {
        self.tick = self.tick.wrapping_add(1);
        if let Some(entry) = self.entries.get_mut(key) {
            entry.tick = self.tick;
        }
    }

    fn evict_lru(&mut self) {
        while self.entries.len() > self.max_entries {
            let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_key, entry)| entry.tick)
                .map(|(key, _entry)| key.clone())
            else {
                return;
            };
            self.entries.remove(&oldest);
        }
    }

    /// Return the pinned entry, refreshing recency on hit.
    pub fn get(&mut self, session_id: &str, role: &str) -> Option<SessionPin> {
        if session_id.is_empty() {
            return None;
        }
        let key = Self::key(session_id, role);
        let pin = self.entries.get(&key).map(|entry| entry.pin.clone())?;
        self.touch(&key);
        Some(pin)
    }

    /// Pin `session_id` to `instance_id` for `role`, evicting the LRU entry.
    pub fn record(
        &mut self,
        session_id: &str,
        instance_id: i64,
        role: &str,
        epoch: Option<i64>,
        endpoint_id: Option<i64>,
    ) {
        if session_id.is_empty() {
            return;
        }
        let key = Self::key(session_id, role);
        self.tick = self.tick.wrapping_add(1);
        self.entries.insert(
            key,
            Entry {
                pin: SessionPin::new(instance_id, epoch, endpoint_id),
                tick: self.tick,
            },
        );
        self.evict_lru();
    }

    /// Forget the pin for `(role, session_id)`; no-op when absent.
    pub fn drop_entry(&mut self, session_id: &str, role: &str) {
        self.entries.remove(&Self::key(session_id, role));
    }

    /// Count pinned sessions per instance for one role pool.
    #[must_use]
    pub fn count_pins_by_instance(&self, role: &str) -> BTreeMap<i64, usize> {
        let mut counts = BTreeMap::new();
        for ((entry_role, _session), entry) in &self.entries {
            if entry_role == role {
                *counts.entry(entry.pin.instance_id).or_insert(0) += 1;
            }
        }
        counts
    }

    /// Select-and-commit one balanced fresh pin.
    ///
    /// A blank session id has nothing to pin and returns `None`, so the caller
    /// falls back to the normal policy.
    #[allow(clippy::too_many_arguments)]
    pub fn record_balanced<F>(
        &mut self,
        session_id: &str,
        candidate_instance_ids: &[i64],
        role: &str,
        epoch: Option<i64>,
        load_fn: F,
        placement_seq: i64,
        endpoint_id: Option<i64>,
    ) -> Option<i64>
    where
        F: FnOnce() -> BTreeMap<i64, f64>,
    {
        if session_id.is_empty() {
            return None;
        }
        let counts = self.count_pins_by_instance(role);
        let active_tokens = load_fn();
        let loads: BTreeMap<i64, f64> = candidate_instance_ids
            .iter()
            .map(|id| (*id, active_tokens.get(id).copied().unwrap_or(0.0)))
            .collect();
        let chosen =
            select_balanced_instance(candidate_instance_ids, &counts, &loads, placement_seq)?;
        self.record(session_id, chosen, role, epoch, endpoint_id);
        Some(chosen)
    }

    /// Forget every role pin for `session_id`; returns the number removed.
    pub fn drop_all_roles(&mut self, session_id: &str) -> usize {
        if session_id.is_empty() {
            return 0;
        }
        let dropped: Vec<(String, String)> = self
            .entries
            .keys()
            .filter(|(_, session)| session == session_id)
            .cloned()
            .collect();
        for key in &dropped {
            self.entries.remove(key);
        }
        dropped.len()
    }
}

/// Pick the new-pin instance minimizing `(pinned sessions, active tokens, seq)`.
///
/// Lexicographic keys: stickiness commitment, instantaneous in-flight load,
/// then a monotonic per-worker counter as the race-free spread for bursts where
/// concurrent readers see the same stale snapshot.
#[must_use]
pub fn select_balanced_instance(
    eligible_instance_ids: &[i64],
    pin_counts: &BTreeMap<i64, usize>,
    instance_active_tokens: &BTreeMap<i64, f64>,
    placement_seq: i64,
) -> Option<i64> {
    let mut ids: Vec<i64> = eligible_instance_ids.to_vec();
    ids.sort_unstable();
    ids.dedup();
    if ids.is_empty() {
        return None;
    }
    let score = |id: i64| {
        (
            pin_counts.get(&id).copied().unwrap_or(0),
            instance_active_tokens.get(&id).copied().unwrap_or(0.0),
        )
    };
    let best = ids
        .iter()
        .map(|id| score(*id))
        .min_by(|left, right| {
            left.0
                .cmp(&right.0)
                .then_with(|| left.1.total_cmp(&right.1))
        })
        .expect("ids is non-empty");
    let tied: Vec<i64> = ids.into_iter().filter(|id| score(*id) == best).collect();
    if tied.len() == 1 {
        return tied.first().copied();
    }
    let index = usize::try_from(placement_seq.rem_euclid(tied.len() as i64)).unwrap_or(0);
    tied.get(index).copied()
}

/// Minimal table surface used by [`resolve_session_pin`].
pub trait AffinityOps {
    /// Look up a pin (refreshing recency on hit).
    fn affinity_get(&mut self, session_id: &str, role: &str) -> io::Result<Option<SessionPin>>;
    /// Drop one pin (no-op when absent).
    fn affinity_drop(&mut self, session_id: &str, role: &str) -> io::Result<()>;
}

impl AffinityOps for SessionAffinityTable {
    fn affinity_get(&mut self, session_id: &str, role: &str) -> io::Result<Option<SessionPin>> {
        Ok(self.get(session_id, role))
    }

    fn affinity_drop(&mut self, session_id: &str, role: &str) -> io::Result<()> {
        self.drop_entry(session_id, role);
        Ok(())
    }
}

impl AffinityOps for SharedSessionAffinityTable {
    fn affinity_get(&mut self, session_id: &str, role: &str) -> io::Result<Option<SessionPin>> {
        self.get(session_id, role)
    }

    fn affinity_drop(&mut self, session_id: &str, role: &str) -> io::Result<()> {
        self.drop_entry(session_id, role)
    }
}

/// Resolve the instance pin for one request (side effects only on `table`).
///
/// Resolution order: own-session pin (epoch-checked), then parent-session pin.
/// A dropped own pin does not block parent propagation: a context rewrite on
/// the child does not sever the shared-prefix link to its parent.
///
/// # Errors
///
/// Propagates backing-store failures (shared-memory I/O).
pub fn resolve_session_pin<S: AffinityOps + ?Sized>(
    table: Option<&mut S>,
    session_id: Option<&str>,
    parent_session_id: Option<&str>,
    epoch: Option<i64>,
    role: &str,
    eligible_instance_ids: Option<&BTreeSet<i64>>,
) -> io::Result<AffinityDecision> {
    let own = session_id.filter(|value| !value.is_empty());
    let parent = parent_session_id.filter(|value| !value.is_empty());
    let Some(table) = table else {
        return Ok(AffinityDecision::new(None, AffinityOutcome::None));
    };
    if own.is_none() && parent.is_none() {
        return Ok(AffinityDecision::new(None, AffinityOutcome::None));
    }
    let empty = BTreeSet::new();
    let eligible = eligible_instance_ids.unwrap_or(&empty);

    let mut own_dropped: Option<AffinityOutcome> = None;
    if let Some(session) = own {
        if let Some(entry) = table.affinity_get(session, role)? {
            if entry.epoch.is_some() && epoch.is_some() && entry.epoch != epoch {
                table.affinity_drop(session, role)?;
                own_dropped = Some(AffinityOutcome::Epoch);
            } else if eligible.contains(&entry.instance_id) {
                return Ok(AffinityDecision {
                    instance_id: Some(entry.instance_id),
                    outcome: AffinityOutcome::Hit,
                    endpoint_id: entry.endpoint_id,
                });
            } else {
                table.affinity_drop(session, role)?;
                own_dropped = Some(AffinityOutcome::Stale);
            }
        }
    }

    if let Some(parent_id) = parent {
        if let Some(entry) = table.affinity_get(parent_id, role)? {
            if eligible.contains(&entry.instance_id) {
                return Ok(AffinityDecision {
                    instance_id: Some(entry.instance_id),
                    outcome: AffinityOutcome::Parent,
                    endpoint_id: entry.endpoint_id,
                });
            }
        }
    }

    Ok(AffinityDecision::new(
        None,
        own_dropped.unwrap_or(AffinityOutcome::Fresh),
    ))
}

/// Whether a recorded pin may override the routing policy.
///
/// `MOTOR_SESSION_AFFINITY_ROUTE=0` keeps recording pins as a location ledger
/// but never routes by them. Unset or any other value stays on the historical
/// affinity-routing behavior.
#[must_use]
pub fn session_affinity_route_enabled() -> bool {
    let raw = std::env::var(AFFINITY_ROUTE_ENV)
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    !matches!(raw.as_str(), "0" | "false" | "off" | "no" | "disabled")
}

/// Placement mode for new-pin decisions (env-read, cheap per call).
///
/// Unset or `policy` keeps the historical behavior; `balanced` enables
/// least-sticky-loaded placement. An unknown value falls back to `policy`, so
/// a typo can never break scheduling.
#[must_use]
pub fn session_affinity_placement_mode() -> PlacementMode {
    match std::env::var(AFFINITY_PLACEMENT_ENV)
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "" | "policy" => PlacementMode::Policy,
        "balanced" => PlacementMode::Balanced,
        _ => PlacementMode::Policy,
    }
}

/// Session-affinity backend selected at startup.
#[derive(Debug)]
pub enum AffinityTable {
    /// Single-process table.
    InProcess(SessionAffinityTable),
    /// Cross-process `/dev/shm` table.
    Shared(SharedSessionAffinityTable),
}

impl AffinityOps for AffinityTable {
    fn affinity_get(&mut self, session_id: &str, role: &str) -> io::Result<Option<SessionPin>> {
        match self {
            Self::InProcess(table) => table.affinity_get(session_id, role),
            Self::Shared(table) => table.affinity_get(session_id, role),
        }
    }

    fn affinity_drop(&mut self, session_id: &str, role: &str) -> io::Result<()> {
        match self {
            Self::InProcess(table) => table.affinity_drop(session_id, role),
            Self::Shared(table) => table.affinity_drop(session_id, role),
        }
    }
}

impl AffinityTable {
    /// Pin one session onto an instance.
    ///
    /// # Errors
    ///
    /// Propagates shared-memory I/O failures.
    pub fn record(
        &mut self,
        session_id: &str,
        instance_id: i64,
        role: &str,
        epoch: Option<i64>,
        endpoint_id: Option<i64>,
    ) -> io::Result<()> {
        match self {
            Self::InProcess(table) => {
                table.record(session_id, instance_id, role, epoch, endpoint_id);
                Ok(())
            }
            Self::Shared(table) => table.record(session_id, instance_id, role, epoch, endpoint_id),
        }
    }

    /// Number of stored pins.
    ///
    /// # Errors
    ///
    /// Propagates shared-memory I/O failures.
    pub fn len(&self) -> io::Result<usize> {
        match self {
            Self::InProcess(table) => Ok(table.len()),
            Self::Shared(table) => table.len(),
        }
    }

    /// Whether the table holds no pins.
    ///
    /// # Errors
    ///
    /// Propagates shared-memory I/O failures.
    pub fn is_empty(&self) -> io::Result<bool> {
        Ok(self.len()? == 0)
    }
}

/// Build the affinity table when `MOTOR_SESSION_AFFINITY=1`; otherwise `None`.
///
/// `MOTOR_SESSION_AFFINITY_MAX` bounds the table (default 65536); an
/// unparseable value falls back to the default. With
/// `MOTOR_SESSION_AFFINITY_SHARED=1` the cross-process table is attempted and
/// any attach failure falls back to the in-process table, exactly like the
/// reference (`OSError`/`ImportError` path).
#[must_use]
pub fn create_session_affinity_from_env() -> Option<AffinityTable> {
    if std::env::var(AFFINITY_ENV_FLAG).unwrap_or_default().trim() != "1" {
        return None;
    }
    let raw_max = std::env::var(AFFINITY_MAX_ENV).unwrap_or_default();
    let raw_max = raw_max.trim();
    let max_entries = if raw_max.is_empty() {
        DEFAULT_MAX_ENTRIES
    } else {
        raw_max
            .parse::<i64>()
            .map_or(DEFAULT_MAX_ENTRIES, |value| value.max(1) as usize)
    };
    if std::env::var(AFFINITY_SHARED_ENV_FLAG)
        .unwrap_or_default()
        .trim()
        == "1"
    {
        let shm_key = std::env::var(AFFINITY_SHM_KEY_ENV).unwrap_or_default();
        let shm_key = shm_key.trim();
        let shm_key = if shm_key.is_empty() {
            "default"
        } else {
            shm_key
        };
        if let Ok(table) = SharedSessionAffinityTable::new(max_entries, shm_key) {
            return Some(AffinityTable::Shared(table));
        }
    }
    Some(AffinityTable::InProcess(SessionAffinityTable::new(
        max_entries,
    )))
}
