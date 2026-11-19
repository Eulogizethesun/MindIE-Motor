// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Commit barrier for streaming responses.
//!
//! Ports the transport-independent half of
//! `motor/coordinator/router/stream_response.py`: HTTP 200 may only start once
//! every upstream leg accepted the request, and a failure after the commit
//! boundary must be surfaced as an SSE error chunk instead of an HTTP status.
//! The ASGI plumbing itself belongs to the service crate (p17).

use std::collections::BTreeSet;

/// Coordinate the upstream acceptance checks required before HTTP 200.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamCommitController {
    required_parts: BTreeSet<String>,
    attempt_id: i64,
    ready_parts: BTreeSet<String>,
    commit_started: bool,
    committed: bool,
}

impl StreamCommitController {
    /// Build a controller that commits once every listed part is ready.
    ///
    /// # Errors
    ///
    /// Returns an error when no readiness part is declared; a barrier that can
    /// never be checked would commit a broken stream.
    pub fn requiring<I, S>(parts: I) -> Result<Self, String>
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let required_parts: BTreeSet<String> = parts.into_iter().map(Into::into).collect();
        if required_parts.is_empty() {
            return Err(
                "Stream commit controller requires at least one readiness part".to_string(),
            );
        }
        Ok(Self {
            required_parts,
            attempt_id: 0,
            ready_parts: BTreeSet::new(),
            commit_started: false,
            committed: false,
        })
    }

    /// Start a new attempt.
    ///
    /// # Errors
    ///
    /// Returns an error after the commit boundary: a committed stream cannot be
    /// retried on the same controller.
    pub fn begin_attempt(&mut self, attempt_id: i64) -> Result<(), String> {
        if self.commit_sealed() {
            return Err(
                "Cannot start a new stream attempt after the response commit boundary".to_string(),
            );
        }
        self.attempt_id = attempt_id;
        self.ready_parts.clear();
        Ok(())
    }

    /// Mark one readiness part for the active attempt.
    ///
    /// # Errors
    ///
    /// Returns an error for a part that was never declared.
    pub fn mark_ready(&mut self, part: &str, attempt_id: i64) -> Result<(), String> {
        if attempt_id != self.attempt_id || self.commit_sealed() {
            return Ok(());
        }
        if !self.required_parts.contains(part) {
            return Err(format!("Unexpected stream readiness part: {part}"));
        }
        self.ready_parts.insert(part.to_string());
        Ok(())
    }

    /// Every required part is ready.
    #[must_use]
    pub fn ready_to_commit(&self) -> bool {
        self.required_parts.is_subset(&self.ready_parts)
    }

    /// The commit boundary is already decided.
    #[must_use]
    pub fn commit_sealed(&self) -> bool {
        self.ready_to_commit() || self.commit_started || self.committed
    }

    /// The response has been committed to the client.
    #[must_use]
    pub fn committed(&self) -> bool {
        self.committed
    }

    /// The HTTP 200 start message is being sent.
    pub fn mark_commit_started(&mut self) {
        self.commit_started = true;
    }

    /// The HTTP 200 start message has been sent.
    pub fn mark_committed(&mut self) {
        self.commit_started = true;
        self.committed = true;
    }
}

#[cfg(test)]
mod tests {
    use super::StreamCommitController;

    #[test]
    fn controller_requires_at_least_one_readiness_part() {
        assert!(StreamCommitController::requiring(Vec::<String>::new()).is_err());
    }

    #[test]
    fn controller_ignores_stale_attempt_readiness() {
        let mut controller = StreamCommitController::requiring(["prefill", "decode"]).unwrap();
        controller.begin_attempt(2).unwrap();
        controller.mark_ready("prefill", 1).unwrap();
        assert!(!controller.ready_to_commit());
        controller.mark_ready("prefill", 2).unwrap();
        controller.mark_ready("decode", 2).unwrap();
        assert!(controller.ready_to_commit());
        assert!(controller.commit_sealed());
    }

    #[test]
    fn controller_rejects_new_attempt_after_commit_boundary() {
        let mut controller = StreamCommitController::requiring(["engine"]).unwrap();
        controller.begin_attempt(1).unwrap();
        controller.mark_ready("engine", 1).unwrap();
        assert!(controller.begin_attempt(2).is_err());
    }

    #[test]
    fn controller_rejects_unknown_part_and_ignores_readiness_after_seal() {
        let mut controller = StreamCommitController::requiring(["engine"]).unwrap();
        controller.begin_attempt(1).unwrap();
        assert!(controller.mark_ready("other", 1).is_err());
        controller.mark_ready("engine", 1).unwrap();
        assert!(controller.commit_sealed());
        assert!(controller.mark_ready("other", 1).is_ok());
        controller.mark_commit_started();
        controller.mark_committed();
        assert!(controller.committed());
    }
}
