//! Deterministic rulebook policy engine shared by the desktop daemon and tests.
//!
//! It turns a stream of classified foreground observations into user-facing
//! policy events: the just-in-time classification pill after 20 seconds of
//! stability, zero-click study auto-start, a distraction speed bump, and the
//! 90-minute anti-burnout guardrail. No OS APIs live here, so the logic is
//! fully testable on every platform.

use serde::{Deserialize, Serialize};

pub const DWELL_MS: i64 = 20_000;
pub const AUTO_START_DWELL_MS: i64 = 20_000;
pub const SPEED_BUMP_COOLDOWN_MS: i64 = 10_000;
pub const BURNOUT_FLOW_MS: i64 = 90 * 60_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObservedClass {
    /// No rule exists yet; show the JIT pill after the dwell.
    Untagged,
    Study,
    DeskPaper,
    Utility,
    Distraction,
    Ignore,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PolicyEvent {
    ShowClassificationPill { subject: String, rule_key: String },
    AutoStartStudy { subject: String },
    ShowSpeedBump { subject: String },
    BurnoutGuardrail { flow_minutes: u32 },
}

#[derive(Debug, Clone)]
struct Candidate {
    key: String,
    subject: String,
    class: ObservedClass,
    since_ms: i64,
}

/// Dwell filter. Input changes reset the timer, so a brief glance at another
/// window never triggers a pill, auto-start, or speed bump.
#[derive(Debug, Default)]
pub struct PolicyEngine {
    candidate: Option<Candidate>,
    study_active: bool,
    speed_bump_active: bool,
    speed_bump_acknowledged: bool,
    speed_bump_shown_ms: Option<i64>,
    flow_started_ms: Option<i64>,
    burnout_emitted_for_flow: bool,
    last_focus_ms: Option<i64>,
}

impl PolicyEngine {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn study_active(&self) -> bool {
        self.study_active
    }

    pub fn set_study_active(&mut self, active: bool) {
        self.study_active = active;
    }

    pub fn speed_bump_active(&self) -> bool {
        self.speed_bump_active
    }

    /// The user has seen the speed bump long enough to continue deliberately.
    pub fn acknowledge_speed_bump(&mut self, now_ms: i64) -> bool {
        let waited = self
            .speed_bump_shown_ms
            .map(|shown| now_ms - shown)
            .unwrap_or(-1);
        if self.speed_bump_active && waited >= SPEED_BUMP_COOLDOWN_MS {
            self.speed_bump_acknowledged = true;
            true
        } else {
            false
        }
    }

    /// True once the deliberate pause is over. The caller decides what to do.
    pub fn speed_bump_ready(&self, now_ms: i64) -> bool {
        self.speed_bump_active
            && self.speed_bump_acknowledged
            && self
                .speed_bump_shown_ms
                .map(|shown| now_ms - shown >= SPEED_BUMP_COOLDOWN_MS)
                .unwrap_or(false)
    }

    /// Observe the current foreground subject. Call at any cadence; timing is
    /// derived from `now_ms`, not from the number of calls.
    pub fn observe(
        &mut self,
        now_ms: i64,
        rule_key: &str,
        subject: &str,
        class: ObservedClass,
    ) -> Vec<PolicyEvent> {
        let key = rule_key.trim().to_ascii_lowercase();
        let stable = self
            .candidate
            .as_ref()
            .map(|candidate| candidate.key == key && candidate.class == class)
            .unwrap_or(false);
        if !stable {
            self.candidate = Some(Candidate {
                key,
                subject: subject.to_string(),
                class,
                since_ms: now_ms,
            });
            // Leaving distraction ends that episode.
            if class != ObservedClass::Distraction {
                self.speed_bump_active = false;
                self.speed_bump_acknowledged = false;
                self.speed_bump_shown_ms = None;
            }
        } else if let Some(candidate) = self.candidate.as_mut() {
            candidate.subject = subject.to_string();
        }
        let candidate = self.candidate.as_ref().expect("candidate just set");
        let dwell = now_ms - candidate.since_ms;
        let mut events = Vec::new();

        match class {
            ObservedClass::Untagged if dwell >= DWELL_MS => {
                events.push(PolicyEvent::ShowClassificationPill {
                    subject: candidate.subject.clone(),
                    rule_key: candidate.key.clone(),
                })
            }
            ObservedClass::Study | ObservedClass::DeskPaper => {
                if dwell >= AUTO_START_DWELL_MS && !self.study_active {
                    self.study_active = true;
                    events.push(PolicyEvent::AutoStartStudy {
                        subject: candidate.subject.clone(),
                    });
                }
                // Continuous focus timer: a reset happens only when a non-focus
                // observation breaks the streak below (calls may be sparse).
                if self.flow_started_ms.is_none() {
                    self.flow_started_ms = Some(now_ms);
                }
                self.last_focus_ms = Some(now_ms);
                if let Some(started) = self.flow_started_ms {
                    if now_ms - started >= BURNOUT_FLOW_MS && !self.burnout_emitted_for_flow {
                        self.burnout_emitted_for_flow = true;
                        events.push(PolicyEvent::BurnoutGuardrail {
                            flow_minutes: ((now_ms - started) / 60_000) as u32,
                        });
                    }
                }
            }
            ObservedClass::Distraction => {
                if dwell >= DWELL_MS && !self.speed_bump_active && !self.speed_bump_acknowledged {
                    self.speed_bump_active = true;
                    self.speed_bump_shown_ms = Some(now_ms);
                    events.push(PolicyEvent::ShowSpeedBump {
                        subject: candidate.subject.clone(),
                    });
                }
                self.end_focus_streak(now_ms);
            }
            _ => {
                // Utility, Ignore, and early Untagged time never count as flow.
                self.end_focus_streak(now_ms);
                if class != ObservedClass::Untagged {
                    self.study_active = false;
                }
            }
        }
        events
    }

    fn end_focus_streak(&mut self, _now_ms: i64) {
        // Any classified non-focus time ends the continuous focus streak.
        self.last_focus_ms = None;
        self.flow_started_ms = None;
        self.burnout_emitted_for_flow = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn untagged_pill_waits_full_dwell_and_resets_on_change() {
        let mut engine = PolicyEngine::new();
        let t = 1_000_000;
        assert!(engine
            .observe(t, "mystery.com", "mystery.com", ObservedClass::Untagged)
            .is_empty());
        assert!(engine
            .observe(
                t + 19_999,
                "mystery.com",
                "mystery.com",
                ObservedClass::Untagged
            )
            .is_empty());
        // A glance at another window restarts the timer.
        assert!(engine
            .observe(
                t + 20_000,
                "docs.google.com",
                "docs.google.com",
                ObservedClass::Study
            )
            .is_empty());
        assert!(engine
            .observe(
                t + 21_000,
                "mystery.com",
                "mystery.com",
                ObservedClass::Untagged
            )
            .is_empty());
        let events = engine.observe(
            t + 41_000,
            "mystery.com",
            "mystery.com",
            ObservedClass::Untagged,
        );
        assert_eq!(
            events,
            vec![PolicyEvent::ShowClassificationPill {
                subject: "mystery.com".into(),
                rule_key: "mystery.com".into()
            }]
        );
    }

    #[test]
    fn study_auto_starts_once_after_twenty_seconds() {
        let mut engine = PolicyEngine::new();
        let t = 2_000_000;
        assert!(engine
            .observe(
                t,
                "docs.google.com",
                "docs.google.com",
                ObservedClass::Study
            )
            .is_empty());
        let events = engine.observe(
            t + AUTO_START_DWELL_MS,
            "docs.google.com",
            "docs.google.com",
            ObservedClass::Study,
        );
        assert_eq!(
            events,
            vec![PolicyEvent::AutoStartStudy {
                subject: "docs.google.com".into()
            }]
        );
        assert!(engine.study_active());
        assert!(engine
            .observe(
                t + AUTO_START_DWELL_MS + 5_000,
                "docs.google.com",
                "docs.google.com",
                ObservedClass::Study
            )
            .is_empty());
    }

    #[test]
    fn distraction_speed_bump_is_deliberate_and_fires_once_per_episode() {
        let mut engine = PolicyEngine::new();
        let t = 3_000_000;
        assert!(engine
            .observe(t, "youtube.com", "youtube.com", ObservedClass::Distraction)
            .is_empty());
        let events = engine.observe(
            t + 20_000,
            "youtube.com",
            "youtube.com",
            ObservedClass::Distraction,
        );
        assert_eq!(
            events,
            vec![PolicyEvent::ShowSpeedBump {
                subject: "youtube.com".into()
            }]
        );
        assert!(engine.speed_bump_active());
        assert!(!engine.acknowledge_speed_bump(t + 25_000));
        assert!(!engine.speed_bump_ready(t + 25_000));
        assert!(engine.acknowledge_speed_bump(t + 30_000));
        assert!(engine.speed_bump_ready(t + 30_000));
        // No repeated bump during the same episode.
        assert!(engine
            .observe(
                t + 31_000,
                "youtube.com",
                "youtube.com",
                ObservedClass::Distraction
            )
            .is_empty());
        // Switching away and back creates a new episode.
        engine.observe(
            t + 32_000,
            "docs.google.com",
            "docs.google.com",
            ObservedClass::Study,
        );
        engine.observe(
            t + 33_000,
            "youtube.com",
            "youtube.com",
            ObservedClass::Distraction,
        );
        let again = engine.observe(
            t + 53_000,
            "youtube.com",
            "youtube.com",
            ObservedClass::Distraction,
        );
        assert_eq!(again.len(), 1);
    }

    #[test]
    fn burnout_guardrail_fires_at_ninety_minutes_once_and_resets_after_break() {
        let mut engine = PolicyEngine::new();
        let t = 4_000_000;
        engine.observe(t, "overleaf.com", "overleaf.com", ObservedClass::Study);
        let mut fired = 0;
        for minute in 1..=120 {
            let events = engine.observe(
                t + minute * 60_000,
                "overleaf.com",
                "overleaf.com",
                ObservedClass::Study,
            );
            if events
                .iter()
                .any(|event| matches!(event, PolicyEvent::BurnoutGuardrail { .. }))
            {
                fired += 1;
                assert_eq!(
                    events,
                    vec![PolicyEvent::BurnoutGuardrail { flow_minutes: 90 }]
                );
            }
        }
        assert_eq!(fired, 1);
        // A real break resets flow; a new 90-minute stretch can warn again.
        engine.observe(t + 121 * 60_000, "camera", "away", ObservedClass::Utility);
        engine.observe(
            t + 140 * 60_000,
            "overleaf.com",
            "overleaf.com",
            ObservedClass::Study,
        );
        let mut fired_again = false;
        for minute in 141..=260 {
            let events = engine.observe(
                t + minute * 60_000,
                "overleaf.com",
                "overleaf.com",
                ObservedClass::Study,
            );
            if events
                .iter()
                .any(|event| matches!(event, PolicyEvent::BurnoutGuardrail { .. }))
            {
                fired_again = true;
            }
        }
        assert!(fired_again);
    }

    #[test]
    fn locked_youtube_distraction_cannot_auto_start_study() {
        let mut engine = PolicyEngine::new();
        let t = 5_000_000;
        engine.observe(t, "youtube.com", "youtube.com", ObservedClass::Distraction);
        let events = engine.observe(
            t + 20_000,
            "youtube.com",
            "youtube.com",
            ObservedClass::Distraction,
        );
        assert!(!events
            .iter()
            .any(|event| matches!(event, PolicyEvent::AutoStartStudy { .. })));
        assert!(!engine.study_active());
    }
}
