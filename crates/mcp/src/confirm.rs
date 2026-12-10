// SPDX-License-Identifier: GPL-3.0-or-later
//! Confirmation step for destructive MCP tools (MCP-003).
//!
//! A destructive call (delete a project, replace a library from a backup, overwrite a project from a
//! backup, discard a recovery session, delete a template) does nothing the first time. It answers with
//! `CONFIRMATION_REQUIRED`, a preview of what would change and a one-time `confirm_token`. Repeating the
//! same call (same tool, same arguments) with `confirm_token` performs it. A token is bound to the exact
//! call, works once and expires after [`TTL`]; a token for a different call is refused and stays valid.
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// How long a confirmation token stays valid.
pub const TTL: Duration = Duration::from_secs(300);
/// Pending confirmations kept at once; the oldest are dropped first.
const CAPACITY: usize = 64;

#[derive(Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The token was never issued, was used already or was dropped.
    Unknown,
    /// The token's time is over; ask again for a preview.
    Expired,
    /// The token belongs to a different tool or different arguments.
    Mismatch,
}

struct Pending { fingerprint: String, expires: Instant }

#[derive(Default)]
pub struct Tokens { pending: HashMap<String, Pending>, counter: u64 }

impl Tokens {
    /// Issue a token for the call with this fingerprint (see `idempotency::fingerprint`).
    pub fn issue(&mut self, fingerprint: &str, now: Instant) -> String {
        self.pending.retain(|_, p| p.expires > now);
        while self.pending.len() >= CAPACITY {
            let Some(oldest) = self.pending.iter().min_by_key(|(_, p)| p.expires).map(|(k, _)| k.clone()) else { break };
            self.pending.remove(&oldest);
        }
        self.counter += 1;
        let token = new_token(self.counter);
        self.pending.insert(token.clone(), Pending { fingerprint: fingerprint.to_string(), expires: now + TTL });
        token
    }

    /// Accept the token for this call. A token that matches is consumed; an expired one is removed.
    pub fn redeem(&mut self, token: &str, fingerprint: &str, now: Instant) -> Result<(), Refusal> {
        let Some(p) = self.pending.get(token) else { return Err(Refusal::Unknown) };
        if p.expires <= now { self.pending.remove(token); return Err(Refusal::Expired); }
        if p.fingerprint != fingerprint { return Err(Refusal::Mismatch); }
        self.pending.remove(token);
        Ok(())
    }

    #[cfg(test)]
    pub fn pending(&self) -> usize { self.pending.len() }
}

fn new_token(counter: u64) -> String {
    use std::hash::{BuildHasher, Hasher};
    let mut a = std::collections::hash_map::RandomState::new().build_hasher();
    a.write_u64(counter);
    a.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0));
    let first = a.finish();
    let mut b = std::collections::hash_map::RandomState::new().build_hasher();
    b.write_u64(first);
    format!("cf-{first:016x}{:016x}", b.finish())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_token_works_once_for_the_same_call_and_expires() {
        let t0 = Instant::now();
        let mut t = Tokens::default();
        let token = t.issue("call-a", t0);
        assert!(token.starts_with("cf-") && token.len() == 35);
        assert_ne!(token, t.issue("call-a", t0), "every preview gets its own token");
        // Another call's token is refused and stays usable for its own call.
        assert_eq!(t.redeem(&token, "call-b", t0), Err(Refusal::Mismatch));
        assert_eq!(t.redeem(&token, "call-a", t0 + Duration::from_secs(10)), Ok(()));
        assert_eq!(t.redeem(&token, "call-a", t0), Err(Refusal::Unknown), "one use only");
        let late = t.issue("call-a", t0);
        assert_eq!(t.redeem(&late, "call-a", t0 + TTL), Err(Refusal::Expired));
        assert_eq!(t.redeem(&late, "call-a", t0), Err(Refusal::Unknown), "expired tokens are removed");
        assert_eq!(t.redeem("cf-made-up", "call-a", t0), Err(Refusal::Unknown));
    }

    #[test]
    fn pending_confirmations_are_bounded() {
        let t0 = Instant::now();
        let mut t = Tokens::default();
        let first = t.issue("x", t0);
        for i in 0..CAPACITY + 5 { t.issue(&format!("c{i}"), t0 + Duration::from_secs(i as u64 + 1)); }
        assert!(t.pending() <= CAPACITY);
        assert_eq!(t.redeem(&first, "x", t0), Err(Refusal::Unknown));
    }
}
