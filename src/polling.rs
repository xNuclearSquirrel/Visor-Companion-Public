//! Scheduling only: these hints never authorize or retry a device operation.
use crate::json::Json;
use std::time::{Duration, Instant};

pub struct Cadence {
    idle_round: u8,
    recent_command_until: Instant,
    random: u64,
}

pub struct Decision {
    pub active: bool,
    pub delay: Duration,
}

impl Cadence {
    pub fn new(now: Instant, seed: u64) -> Self {
        Self { idle_round: 0, recent_command_until: now, random: seed.max(1) }
    }

    pub fn received(&mut self, response: &Json, now: Instant) -> Decision {
        let command = response.get("command").is_some();
        let hint = match response.get("operation_active") {
            Some(Json::Bool(value)) => Some(*value),
            _ => None,
        };
        let initial_install = response.get("installing_visor") == Some(&Json::Bool(true));
        if command {
            self.recent_command_until = now + Duration::from_secs(2);
        }
        let active = command || hint == Some(true) || initial_install
            || (hint.is_none() && now < self.recent_command_until);
        if active {
            self.idle_round = 0;
            return Decision { active: true, delay: if command { Duration::ZERO }
                else { Duration::from_millis(200) } };
        }
        // Older servers omit the general activity hint. Keep their old idle
        // cadence rather than guessing that a managed operation is inactive.
        if hint.is_none() {
            return Decision { active: false, delay: Duration::from_secs(1) };
        }
        let base = 1000u64 << self.idle_round.min(2);
        self.idle_round = (self.idle_round + 1).min(2);
        self.random ^= self.random << 13;
        self.random ^= self.random >> 7;
        self.random ^= self.random << 17;
        let percent = 90 + self.random % 21;
        Decision { active: false, delay: Duration::from_millis(base * percent / 100) }
    }
}

pub fn heartbeat_due(active: bool, since_last: Duration) -> bool {
    active || since_last >= Duration::from_secs(9)
}

// Re-establish transport only; an interrupted command is never resent here.
pub fn reconnect_delay(attempt: u32) -> Duration {
    Duration::from_secs((1u64 << attempt.min(6)).min(60))
}

pub fn reconnect_wait(attempt:u32,retry_after:Option<Duration>,jitter:u64)->Duration {
    reconnect_delay(attempt).max(retry_after.unwrap_or_default())
        + Duration::from_millis(jitter%1000)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn response(active: Option<bool>) -> Json {
        let mut value = Json::obj();
        if let Some(active) = active { value.set("operation_active", Json::Bool(active)); }
        value
    }

    #[test]
    fn settled_idle_reduces_requests_with_a_bounded_command_pickup_delay() {
        let started = Instant::now();
        let mut cadence = Cadence::new(started, 41);
        let mut now = started;
        let mut polls = 0;
        while now.duration_since(started) < Duration::from_secs(120) {
            let decision = cadence.received(&response(Some(false)), now);
            assert!(!decision.active);
            assert!(decision.delay <= Duration::from_millis(4400));
            assert!(decision.delay >= Duration::from_millis(900));
            now += decision.delay;
            polls += 1;
        }
        assert!(polls < 40, "idle polling must materially improve on 120 requests");
    }

    #[test]
    fn commands_and_receipts_are_immediate_after_deep_idle() {
        let now = Instant::now();
        let mut cadence = Cadence::new(now, 17);
        for _ in 0..10 { cadence.received(&response(Some(false)), now); }
        let mut command = response(Some(true));
        command.set("command", Json::obj());
        let decision = cadence.received(&command, now);
        assert!(decision.active);
        assert_eq!(decision.delay, Duration::ZERO);
        assert_eq!(cadence.received(&response(Some(true)), now).delay, Duration::from_millis(200));
    }

    #[test]
    fn every_server_reported_operation_keeps_fast_polling() {
        let now = Instant::now();
        let mut cadence = Cadence::new(now, 3);
        for _ in 0..100 {
            let decision = cadence.received(&response(Some(true)), now);
            assert!(decision.active);
            assert_eq!(decision.delay, Duration::from_millis(200));
        }
        let mut conflicting = response(Some(false));
        conflicting.set("installing_visor", Json::Bool(true));
        assert!(cadence.received(&conflicting, now).active);
    }

    #[test]
    fn older_or_malformed_hints_keep_legacy_idle_cadence() {
        let now = Instant::now();
        let mut cadence = Cadence::new(now, 2);
        let mut malformed = response(None);
        malformed.set("operation_active", Json::Str("false".into()));
        for value in [response(None), malformed] {
            for _ in 0..8 {
                assert_eq!(cadence.received(&value, now).delay, Duration::from_secs(1));
            }
        }
        let mut command = response(None);command.set("command", Json::obj());
        cadence.received(&command, now);
        assert!(cadence.received(&response(None), now + Duration::from_secs(1)).active);
        assert!(!cadence.received(&response(None), now + Duration::from_secs(3)).active);
    }

    #[test]
    fn idle_heartbeat_stays_inside_liveness_grace_and_active_work_wakes_it() {
        assert!(!heartbeat_due(false, Duration::from_secs(3)));
        assert!(!heartbeat_due(false, Duration::from_secs(6)));
        assert!(heartbeat_due(false, Duration::from_secs(9)));
        assert!(heartbeat_due(true, Duration::from_secs(3)));
    }

    #[test]
    fn persistent_outage_does_not_exhaust_the_start_rate_budget() {
        let mut elapsed = Duration::ZERO;
        let mut starts = 1; // Initial connect at t=0.
        for attempt in 0..20 {
            elapsed += reconnect_delay(attempt);
            if elapsed >= Duration::from_secs(300) { break; }
            starts += 1;
        }
        assert!(starts <= 10);
        assert_eq!(reconnect_delay(50), Duration::from_secs(60));
        assert_eq!(reconnect_wait(0,Some(Duration::from_secs(200)),37),Duration::from_millis(200037));
        assert_eq!(reconnect_wait(6,Some(Duration::from_secs(10)),500),Duration::from_millis(60500));
    }
}
