// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Bounded per-session `cache_control` declarations with TTL expiry
//! (`domain/cache_declaration.py`, design 20261015-03).
//!
//! Only declarations carrying an **explicit** TTL enter the table. Expiry is
//! never lost: lazy expiry moves a declaration into a pending-release queue
//! instead of dropping it, so the keeper still sees it on its next `sweep`.
//! The table never fails a request — callers decide what an outcome means.
//!
//! Environment reading is kept out of the crate: [`CacheLifecycleSettings`] is
//! built from a caller-provided lookup closure, so this module stays pure and
//! p17 owns the `std::env` wiring.

use std::collections::{BTreeMap, HashMap};

use serde::Serialize;

/// Environment flag enabling the feature.
pub const LIFECYCLE_ENV_FLAG: &str = "MOTOR_CACHE_CONTROL_LIFECYCLE";
/// Environment knob for the capacity bound.
pub const LIFECYCLE_MAX_ENV: &str = "MOTOR_CACHE_CONTROL_MAX";
/// Environment knob for the TTL ceiling.
pub const LIFECYCLE_TTL_MAX_ENV: &str = "MOTOR_CACHE_CONTROL_TTL_MAX_S";
/// Environment knob for the keeper period.
pub const LIFECYCLE_SWEEP_ENV: &str = "MOTOR_CACHE_CONTROL_SWEEP_INTERVAL_S";

/// Default keeper period in seconds.
pub const DEFAULT_SWEEP_INTERVAL_S: i64 = 5;
/// Minimum keeper period in seconds.
pub const MIN_SWEEP_INTERVAL_S: i64 = 1;
/// The only declaration type accepted (`type=pin` was removed).
pub const DECL_TYPE_EPHEMERAL: &str = "ephemeral";
/// Spec floor for a declaration TTL.
pub const TTL_MIN_S: i64 = 60;
/// Spec/default ceiling for a declaration TTL.
pub const TTL_MAX_S: i64 = 3600;
/// Default capacity bound (matched to the affinity table default).
pub const DEFAULT_MAX_DECLARATIONS: i64 = 65_536;

/// One session's declared cache retention (server-side view).
#[derive(Debug, Clone, PartialEq)]
pub struct CacheDeclaration {
    pub session_id: String,
    pub decl_type: String,
    pub ttl_s: i64,
    pub msg_offset: Option<i64>,
    pub created_ms: i64,
    pub expire_ms: i64,
    pub roles: Vec<String>,
    /// Wall-clock stamp of the last declare/renew.
    pub wall_created_s: f64,
    /// Pins released when the keeper acted on this declaration.
    pub dropped: u64,
}

impl CacheDeclaration {
    /// Seconds until expiry; 0 once expired.
    #[must_use]
    pub fn remaining_s(&self, now_ms: i64) -> i64 {
        ((self.expire_ms - now_ms) / 1000).max(0)
    }

    /// Seconds since the declaration was (last) recorded.
    #[must_use]
    pub fn age_s(&self, now_ms: i64) -> i64 {
        ((now_ms - self.created_ms) / 1000).max(0)
    }

    /// Whether the declared retention has elapsed.
    #[must_use]
    pub fn is_expired(&self, now_ms: i64) -> bool {
        now_ms >= self.expire_ms
    }

    /// JSON-friendly diagnostic view (no raw monotonic stamps).
    #[must_use]
    pub fn to_view(&self) -> CacheDeclarationView {
        CacheDeclarationView {
            session_id: self.session_id.clone(),
            decl_type: self.decl_type.clone(),
            ttl_s: self.ttl_s,
            msg_offset: self.msg_offset,
            roles: self.roles.clone(),
        }
    }
}

/// Serialised diagnostic view of a declaration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CacheDeclarationView {
    pub session_id: String,
    #[serde(rename = "type")]
    pub decl_type: String,
    pub ttl_s: i64,
    pub msg_offset: Option<i64>,
    pub roles: Vec<String>,
}

/// Insertion-ordered map with LRU-style `move_to_end` semantics.
#[derive(Debug)]
struct OrderedMap<T> {
    next_seq: i64,
    order: BTreeMap<i64, String>,
    seq_of: HashMap<String, i64>,
    values: HashMap<String, T>,
}

impl<T> OrderedMap<T> {
    fn new() -> Self {
        Self {
            next_seq: 0,
            order: BTreeMap::new(),
            seq_of: HashMap::new(),
            values: HashMap::new(),
        }
    }

    fn len(&self) -> usize {
        self.values.len()
    }

    fn get(&self, key: &str) -> Option<&T> {
        self.values.get(key)
    }

    fn insert(&mut self, key: String, value: T) {
        if let Some(previous) = self.seq_of.remove(&key) {
            self.order.remove(&previous);
        }
        let seq = self.next_seq;
        self.next_seq += 1;
        self.order.insert(seq, key.clone());
        self.seq_of.insert(key.clone(), seq);
        self.values.insert(key, value);
    }

    fn remove(&mut self, key: &str) -> Option<T> {
        let seq = self.seq_of.remove(key)?;
        self.order.remove(&seq);
        self.values.remove(key)
    }

    fn pop_front(&mut self) -> Option<T> {
        let (&seq, key) = self.order.iter().next()?;
        let key = key.clone();
        self.order.remove(&seq);
        self.seq_of.remove(&key);
        self.values.remove(&key)
    }

    fn values_oldest_first(&self) -> impl Iterator<Item = &T> {
        self.order.values().filter_map(|key| self.values.get(key))
    }

    fn values_newest_first(&self) -> Vec<T>
    where
        T: Clone,
    {
        self.order
            .values()
            .rev()
            .filter_map(|key| self.values.get(key).cloned())
            .collect()
    }

    fn clear(&mut self) {
        self.order.clear();
        self.seq_of.clear();
        self.values.clear();
    }
}

/// Bounded LRU map of `session_id` to [`CacheDeclaration`].
#[derive(Debug)]
pub struct CacheDeclarationTable {
    max_declarations: i64,
    ttl_max_s: i64,
    declarations: OrderedMap<CacheDeclaration>,
    pending_release: OrderedMap<CacheDeclaration>,
}

impl Default for CacheDeclarationTable {
    fn default() -> Self {
        Self::new(DEFAULT_MAX_DECLARATIONS, TTL_MAX_S)
    }
}

impl CacheDeclarationTable {
    /// Build a bounded table; both limits are clamped to their floors.
    #[must_use]
    pub fn new(max_declarations: i64, ttl_max_s: i64) -> Self {
        Self {
            max_declarations: max_declarations.max(1),
            ttl_max_s: normalize_ttl_max(ttl_max_s),
            declarations: OrderedMap::new(),
            pending_release: OrderedMap::new(),
        }
    }

    /// Configured capacity bound.
    #[must_use]
    pub fn max_declarations(&self) -> i64 {
        self.max_declarations
    }

    /// Normalised TTL ceiling in seconds.
    #[must_use]
    pub fn ttl_max_s(&self) -> i64 {
        self.ttl_max_s
    }

    /// Number of declarations in the table.
    #[must_use]
    pub fn len(&self) -> usize {
        self.declarations.len()
    }

    /// Whether the table holds no live declaration.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.declarations.len() == 0
    }

    /// Number of expired declarations awaiting the keeper's next sweep.
    #[must_use]
    pub fn pending_release_count(&self) -> usize {
        self.pending_release.len()
    }

    /// Hot-reload capacity and TTL ceiling.
    ///
    /// Shrinking capacity evicts least-recently-declared entries on the spot;
    /// eviction drops bookkeeping only and deliberately does not queue an
    /// affinity release.
    pub fn update_limits(&mut self, max_declarations: i64, ttl_max_s: i64, now_ms: i64) {
        self.max_declarations = max_declarations.max(1);
        self.ttl_max_s = normalize_ttl_max(ttl_max_s);
        self.expire_locked(now_ms);
        while self.declarations.len() as i64 > self.max_declarations {
            self.declarations.pop_front();
        }
    }

    /// Record (or renew) one session's retention; `None` when rejected.
    ///
    /// `ttl_s` is `Option` so the parser-facing "missing TTL" case is
    /// representable; a present value is clamped into `[60, ttl_max_s]`.
    #[allow(clippy::too_many_arguments)]
    pub fn declare(
        &mut self,
        session_id: &str,
        decl_type: &str,
        ttl_s: Option<i64>,
        msg_offset: Option<i64>,
        role: Option<&str>,
        now_ms: i64,
        wall_created_s: f64,
    ) -> Option<CacheDeclaration> {
        if session_id.is_empty() || decl_type != DECL_TYPE_EPHEMERAL {
            return None;
        }
        let ttl = self.clamp_ttl(ttl_s)?;
        let role = role.filter(|value| !value.is_empty());
        self.expire_locked(now_ms);

        let mut roles = self
            .declarations
            .get(session_id)
            .map_or_else(Vec::new, |previous| previous.roles.clone());
        if let Some(role) = role {
            if !roles.iter().any(|existing| existing == role) {
                roles.push(role.to_string());
            }
        }

        let declaration = CacheDeclaration {
            session_id: session_id.to_string(),
            decl_type: decl_type.to_string(),
            ttl_s: ttl,
            msg_offset,
            created_ms: now_ms,
            expire_ms: now_ms + ttl * 1000,
            roles,
            wall_created_s,
            dropped: 0,
        };
        // Renewal overwrites in place, refreshes recency and cancels a pending
        // release: the client just asked for the prefix again.
        self.pending_release.remove(session_id);
        self.declarations
            .insert(session_id.to_string(), declaration.clone());
        while self.declarations.len() as i64 > self.max_declarations {
            self.declarations.pop_front();
        }
        Some(declaration)
    }

    /// Return the active declaration without touching recency.
    pub fn get(&mut self, session_id: &str, now_ms: i64) -> Option<CacheDeclaration> {
        if session_id.is_empty() {
            return None;
        }
        self.expire_locked(now_ms);
        self.declarations.get(session_id).cloned()
    }

    /// Forget everything recorded for one session (`finalize` path).
    pub fn drop_session(&mut self, session_id: &str) -> bool {
        if session_id.is_empty() {
            return false;
        }
        let released = self.pending_release.remove(session_id).is_some();
        let active = self.declarations.remove(session_id).is_some();
        active || released
    }

    /// Return every declaration whose retention ended, oldest expiry first.
    pub fn sweep(&mut self, now_ms: i64) -> Vec<CacheDeclaration> {
        self.expire_locked(now_ms);
        let mut released = self.pending_release.values_newest_first();
        self.pending_release.clear();
        released.sort_by(|left, right| {
            (left.expire_ms, left.session_id.as_str())
                .cmp(&(right.expire_ms, right.session_id.as_str()))
        });
        released
    }

    /// Put a swept-but-not-released declaration back for the next keeper tick.
    pub fn requeue(&mut self, declaration: CacheDeclaration) {
        self.pending_release
            .insert(declaration.session_id.clone(), declaration);
    }

    /// Copy of the active declarations, most recent first.
    #[must_use]
    pub fn snapshot(&self) -> Vec<CacheDeclaration> {
        self.declarations.values_newest_first()
    }

    /// Active declarations, most recent first (keeper protection worklist).
    pub fn active(&mut self, now_ms: i64) -> Vec<CacheDeclaration> {
        self.expire_locked(now_ms);
        self.declarations.values_newest_first()
    }

    fn clamp_ttl(&self, ttl_s: Option<i64>) -> Option<i64> {
        let value = ttl_s?;
        Some(value.clamp(TTL_MIN_S, self.ttl_max_s))
    }

    fn expire_locked(&mut self, now_ms: i64) {
        let expired: Vec<String> = self
            .declarations
            .values_oldest_first()
            .filter(|declaration| declaration.is_expired(now_ms))
            .map(|declaration| declaration.session_id.clone())
            .collect();
        for session_id in expired {
            if let Some(declaration) = self.declarations.remove(&session_id) {
                self.pending_release.insert(session_id, declaration);
            }
        }
        while self.pending_release.len() as i64 > self.max_declarations {
            self.pending_release.pop_front();
        }
    }
}

fn normalize_ttl_max(ttl_max_s: i64) -> i64 {
    ttl_max_s.max(TTL_MIN_S)
}

/// Lifecycle settings resolved from environment-style values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CacheLifecycleSettings {
    pub max_declarations: i64,
    pub ttl_max_s: i64,
    pub sweep_interval_s: i64,
}

/// Whether a boolean env flag is set to a truthy value.
#[must_use]
pub fn is_truthy_flag(raw: Option<&str>) -> bool {
    raw.map(|value| value.trim().to_ascii_lowercase())
        .is_some_and(|value| matches!(value.as_str(), "1" | "true" | "yes" | "on"))
}

/// Read a positive integer from an env-style value, falling back to `default`.
#[must_use]
pub fn positive_int_or(raw: Option<&str>, default: i64) -> i64 {
    let Some(text) = raw.map(str::trim).filter(|text| !text.is_empty()) else {
        return default;
    };
    match text.parse::<i64>() {
        Ok(value) if value > 0 => value,
        _ => default,
    }
}

/// Keeper period in seconds (`MOTOR_CACHE_CONTROL_SWEEP_INTERVAL_S`).
#[must_use]
pub fn cache_lifecycle_sweep_interval_s(raw: Option<&str>) -> i64 {
    positive_int_or(raw, DEFAULT_SWEEP_INTERVAL_S).max(MIN_SWEEP_INTERVAL_S)
}

/// Resolve lifecycle settings from a lookup closure; `None` when the feature
/// is off, keeping the request path and keeper completely inert.
pub fn cache_lifecycle_settings<F>(mut lookup: F) -> Option<CacheLifecycleSettings>
where
    F: FnMut(&str) -> Option<String>,
{
    if !is_truthy_flag(lookup(LIFECYCLE_ENV_FLAG).as_deref()) {
        return None;
    }
    let max_declarations = positive_int_or(
        lookup(LIFECYCLE_MAX_ENV).as_deref(),
        DEFAULT_MAX_DECLARATIONS,
    );
    let ttl_raw = lookup(LIFECYCLE_TTL_MAX_ENV);
    let ttl_max_s = positive_int_or(ttl_raw.as_deref(), TTL_MAX_S);
    let sweep_interval_s = cache_lifecycle_sweep_interval_s(lookup(LIFECYCLE_SWEEP_ENV).as_deref());
    Some(CacheLifecycleSettings {
        max_declarations,
        ttl_max_s: normalize_ttl_max(ttl_max_s),
        sweep_interval_s,
    })
}
