//! Idle-gated camera presence engine (pure logic).
//!
//! Privacy rules enforced here:
//! - Camera sampling is impossible while the input gate has been idle for at
//!   least 45 seconds. In that state the camera device and ONNX model are off.
//! - Frames are borrowed in RAM only (`&[u8]`); this module has no file or
//!   network APIs, so frames cannot be persisted or uploaded.
//! - One frame is examined at most every 30 seconds (micro-motion needs the
//!   next scheduled sample, never a tight loop).
//! - A 90-second bio-grace absorbs quick reaches or looking away before an
//!   away-break is logged.
//!
//! The platform camera capture and ONNX torso detector plug into this engine
//! via the `PresenceSignal` inputs. The gating, cadence, motion math, grace
//! timer, and resulting actions are real and tested here.

use serde::{Deserialize, Serialize};

#[cfg(feature = "camera")]
pub mod camera;
pub mod detect;

pub const INPUT_IDLE_MS: i64 = 45_000;
pub const SAMPLE_CADENCE_MS: i64 = 30_000;
pub const BIO_GRACE_MS: i64 = 90_000;
pub const DEFAULT_MOTION_THRESHOLD: f32 = 0.015;
pub const MIN_CHANGED_PIXEL_DELTA: u8 = 18;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InputKind {
    Keyboard,
    Mouse,
    Touch,
    Stylus,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VisionConfig {
    pub input_idle_ms: i64,
    pub sample_cadence_ms: i64,
    pub bio_grace_ms: i64,
    pub motion_threshold: f32,
}

impl Default for VisionConfig {
    fn default() -> Self {
        Self {
            input_idle_ms: INPUT_IDLE_MS,
            sample_cadence_ms: SAMPLE_CADENCE_MS,
            bio_grace_ms: BIO_GRACE_MS,
            motion_threshold: DEFAULT_MOTION_THRESHOLD,
        }
    }
}

/// Input-first gate. Any keyboard/mouse/touch event wakes the camera for the
/// next scheduled sample; 45 seconds without input powers it down completely.
#[derive(Debug, Clone)]
pub struct InputGate {
    config: VisionConfig,
    last_input_ms: Option<i64>,
}

impl InputGate {
    pub fn new(config: VisionConfig) -> Self {
        Self {
            config,
            last_input_ms: None,
        }
    }

    pub fn record_input(&mut self, now_ms: i64) {
        self.last_input_ms = Some(now_ms);
    }

    pub fn idle_for_ms(&self, now_ms: i64) -> Option<i64> {
        self.last_input_ms.map(|last| (now_ms - last).max(0))
    }

    /// True means camera and model must stay off.
    pub fn camera_must_be_off(&self, now_ms: i64) -> bool {
        match self.last_input_ms {
            None => true,
            Some(last) => now_ms - last >= self.config.input_idle_ms,
        }
    }
}

/// Schedules at most one frame per cadence while input is active. A fresh
/// input after an idle period allows an immediate sample, then resumes cadence.
#[derive(Debug, Default)]
pub struct FrameScheduler {
    next_due_ms: Option<i64>,
    was_gated_off: bool,
}

impl FrameScheduler {
    pub fn new() -> Self {
        Self {
            next_due_ms: None,
            was_gated_off: true,
        }
    }

    /// Returns true when the caller should capture one frame now.
    pub fn should_sample(
        &mut self,
        now_ms: i64,
        camera_must_be_off: bool,
        cadence_ms: i64,
    ) -> bool {
        if camera_must_be_off {
            self.next_due_ms = None;
            self.was_gated_off = true;
            return false;
        }
        let due = match self.next_due_ms {
            None => true,
            Some(due_ms) => now_ms >= due_ms,
        };
        if due || self.was_gated_off {
            self.was_gated_off = false;
            self.next_due_ms = Some(now_ms + cadence_ms.max(1_000));
            true
        } else {
            false
        }
    }

    pub fn next_due_ms(&self) -> Option<i64> {
        self.next_due_ms
    }
}

/// Fraction of sampled pixels that changed by more than `pixel_delta`.
/// Frames must be equal-sized grayscale buffers; mismatched or tiny frames
/// return 0.0 instead of guessing.
pub fn frame_change_ratio(previous: &[u8], current: &[u8], pixel_delta: u8) -> f32 {
    if previous.is_empty() || previous.len() != current.len() {
        return 0.0;
    }
    let mut changed = 0usize;
    for (a, b) in previous.iter().zip(current.iter()) {
        if a.abs_diff(*b) >= pixel_delta {
            changed += 1;
        }
    }
    changed as f32 / previous.len() as f32
}

/// Consecutive-frame micro-motion detector. A single changed frame is not
/// enough: two consecutive comparisons above the threshold are required, which
/// rejects camera noise and a single shadow/notification flash.
#[derive(Debug, Default)]
pub struct MicroMotion {
    previous: Option<Vec<u8>>,
    streak: u8,
    last_ratio: f32,
}

impl MicroMotion {
    pub fn push(&mut self, frame: &[u8], threshold: f32) -> bool {
        let Some(previous) = self.previous.as_deref() else {
            self.previous = Some(frame.to_vec());
            self.streak = 0;
            return false;
        };
        let ratio = frame_change_ratio(previous, frame, MIN_CHANGED_PIXEL_DELTA);
        self.last_ratio = ratio;
        self.previous = Some(frame.to_vec());
        if ratio >= threshold {
            self.streak = self.streak.saturating_add(1);
        } else {
            self.streak = 0;
        }
        self.streak >= 2
    }

    pub fn last_ratio(&self) -> f32 {
        self.last_ratio
    }

    /// Called when the camera is gated off so stale frames are not compared
    /// across a long idle gap.
    pub fn reset(&mut self) {
        self.previous = None;
        self.streak = 0;
        self.last_ratio = 0.0;
    }
}

/// Result of the ONNX torso/head-shoulders detector for one sampled frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PresenceSignal {
    pub person_present: bool,
    pub confidence: f32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PresenceEvent {
    /// Camera must be released; the input gate is closed.
    CameraOff,
    /// After 90 s without a present person, begin an away break.
    AwayStarted { at_ms: i64 },
    /// Person is back after an away break; auto-resume study/player.
    Returned { at_ms: i64 },
}

#[derive(Debug, Clone)]
struct Presence {
    away: bool,
    absent_since_ms: Option<i64>,
}

/// Bio-grace presence state machine. Inputs are sampled signals, not frames.
#[derive(Debug, Clone)]
pub struct PresenceTracker {
    config: VisionConfig,
    presence: Presence,
}

impl PresenceTracker {
    pub fn new(config: VisionConfig) -> Self {
        Self {
            config,
            presence: Presence {
                away: false,
                absent_since_ms: None,
            },
        }
    }

    pub fn is_away(&self) -> bool {
        self.presence.away
    }

    /// Feed one sampled result. `present` is true if the detector found a
    /// torso with enough confidence OR micro-motion confirmed a seated person.
    pub fn observe(&mut self, now_ms: i64, present: bool, confidence: f32) -> Vec<PresenceEvent> {
        let mut events = Vec::new();
        let present = present && confidence >= 0.5;
        if present {
            self.presence.absent_since_ms = None;
            if self.presence.away {
                self.presence.away = false;
                events.push(PresenceEvent::Returned { at_ms: now_ms });
            }
        } else if !self.presence.away {
            let since = *self.presence.absent_since_ms.get_or_insert(now_ms);
            if now_ms - since >= self.config.bio_grace_ms {
                self.presence.away = true;
                events.push(PresenceEvent::AwayStarted { at_ms: now_ms });
            }
        }
        events
    }

    /// The input gate closed. Release the camera and reset motion state. We do
    /// not immediately log an away break: the user may simply be reading.
    pub fn gate_closed(&mut self, _now_ms: i64) -> Vec<PresenceEvent> {
        vec![PresenceEvent::CameraOff]
    }

    pub fn reset_grace(&mut self) {
        self.presence.absent_since_ms = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_gate_keeps_camera_off_until_fresh_input() {
        let mut gate = InputGate::new(VisionConfig::default());
        assert!(gate.camera_must_be_off(1_000));
        gate.record_input(1_000);
        assert!(!gate.camera_must_be_off(1_000));
        assert!(!gate.camera_must_be_off(45_999));
        assert!(gate.camera_must_be_off(46_000));
        gate.record_input(50_000);
        assert!(!gate.camera_must_be_off(50_000));
    }

    #[test]
    fn scheduler_samples_at_most_once_per_thirty_seconds_and_never_when_gated() {
        let mut scheduler = FrameScheduler::new();
        assert!(!scheduler.should_sample(1_000, true, SAMPLE_CADENCE_MS));
        assert!(scheduler.should_sample(2_000, false, SAMPLE_CADENCE_MS));
        assert!(!scheduler.should_sample(20_000, false, SAMPLE_CADENCE_MS));
        assert!(scheduler.should_sample(32_000, false, SAMPLE_CADENCE_MS));
        // Gated off for a while resets the schedule.
        assert!(!scheduler.should_sample(100_000, true, SAMPLE_CADENCE_MS));
        assert!(scheduler.should_sample(101_000, false, SAMPLE_CADENCE_MS));
    }

    #[test]
    fn frame_change_ratio_counts_changed_pixels_and_rejects_mismatched_frames() {
        let a = vec![10u8; 100];
        let b = vec![10u8; 100];
        assert_eq!(frame_change_ratio(&a, &b, 18), 0.0);
        let mut c = vec![10u8; 100];
        for pixel in c.iter_mut().take(20) {
            *pixel = 40;
        }
        assert!((frame_change_ratio(&a, &c, 18) - 0.2).abs() < 1e-6);
        assert_eq!(frame_change_ratio(&a, &c[..50], 18), 0.0);
        assert_eq!(frame_change_ratio(&[], &[], 18), 0.0);
    }

    #[test]
    fn micro_motion_needs_two_consecutive_changed_frames() {
        let mut motion = MicroMotion::default();
        let base = vec![20u8; 64];
        let moved = vec![80u8; 64];
        assert!(!motion.push(&base, 0.015));
        assert!(!motion.push(&moved, 0.015)); // first changed comparison
        assert!(motion.push(&base, 0.015)); // second consecutive
        assert!(motion.push(&moved, 0.015)); // still moving
        assert!(!motion.push(&moved, 0.015)); // static frame resets streak
        assert!(!motion.push(&moved, 0.015));
        motion.reset();
        assert!(!motion.push(&moved, 0.015));
    }

    #[test]
    fn presence_grace_absorbs_short_absences_and_logs_away_after_ninety_seconds() {
        let mut tracker = PresenceTracker::new(VisionConfig::default());
        let t = 10_000;
        assert!(tracker.observe(t, false, 0.0).is_empty());
        // 89.999 s absent: still not away.
        assert!(tracker.observe(t + 89_999, false, 0.0).is_empty());
        assert!(!tracker.is_away());
        let events = tracker.observe(t + 90_000, false, 0.0);
        assert_eq!(
            events,
            vec![PresenceEvent::AwayStarted { at_ms: t + 90_000 }]
        );
        assert!(tracker.is_away());
        // Returning emits one event and resets.
        let back = tracker.observe(t + 100_000, true, 0.9);
        assert_eq!(back, vec![PresenceEvent::Returned { at_ms: t + 100_000 }]);
        assert!(tracker.observe(t + 130_000, true, 0.9).is_empty());
        assert!(!tracker.is_away());
    }

    #[test]
    fn a_person_detected_before_grace_expires_resets_absent_timer() {
        let mut tracker = PresenceTracker::new(VisionConfig::default());
        let t = 50_000;
        assert!(tracker.observe(t, false, 0.0).is_empty());
        assert!(tracker.observe(t + 80_000, true, 0.9).is_empty());
        assert!(tracker.observe(t + 90_000, false, 0.0).is_empty());
        assert!(tracker.observe(t + 170_000, false, 0.0).is_empty());
        assert!(!tracker.is_away());
        assert_eq!(
            tracker.observe(t + 180_000, false, 0.0),
            vec![PresenceEvent::AwayStarted { at_ms: t + 180_000 }]
        );
        // Low-confidence detections are treated as absent.
        assert!(tracker.observe(t + 200_000, true, 0.2).is_empty());
        assert!(tracker.is_away());
    }

    #[test]
    fn closing_the_gate_releases_camera_without_logging_an_away_break() {
        let mut tracker = PresenceTracker::new(VisionConfig::default());
        assert_eq!(tracker.gate_closed(123), vec![PresenceEvent::CameraOff]);
        assert!(!tracker.is_away());
    }
}
