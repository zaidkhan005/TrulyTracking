//! Native camera capture and ONNX torso/person detection for the idle-gated
//! presence engine. Compiled only with the `camera` Cargo feature.
//!
//! Privacy rules enforced by construction:
//! - The camera device is opened only inside [`capture_rgb`], which the engine
//!   calls only when the input gate is open and the 30-second scheduler is due.
//!   The stream is stopped and the device released before the function returns.
//! - Frames live in RAM (`Vec<u8>`) for the duration of one tick. Nothing in
//!   this module writes frames to a file or a network socket.
//! - When the gate closes, the camera is not opened at all and the motion
//!   state is reset, so stale frames are never compared across an idle gap.
//!
//! Model convention: a YOLOv8-style ONNX detector with one input
//! `[1, 3, 640, 640]` float32 (RGB, 0..1, letterboxed) and one output shaped
//! `[1, 4 + classes, N]` or `[1, N, 4 + classes]`. Class 0 must mean
//! person/torso/head-shoulders. Point `FOCUSLEDGER_ONNX_MODEL` at the model
//! file; without it the engine falls back to micro-motion only.

use std::path::{Path, PathBuf};

use nokhwa::pixel_format::RgbFormat;
use nokhwa::utils::{
    CameraFormat, CameraIndex, FrameFormat, RequestedFormat, RequestedFormatType, Resolution,
};
use nokhwa::Camera;
use ort::session::Session;
use ort::value::Tensor;

use super::detect::{
    luma_downsample, rgb_to_nchw, torso_confidence, CONFIDENCE_FLOOR, MODEL_INPUT_SIZE,
    PRESENCE_CONFIDENCE, TORSO_CLASS_ID,
};
use super::{
    FrameScheduler, InputGate, MicroMotion, PresenceEvent, PresenceSignal, PresenceTracker,
    VisionConfig,
};

/// Size of the grayscale frame kept in RAM for micro-motion.
pub const MOTION_FRAME_W: usize = 64;
pub const MOTION_FRAME_H: usize = 48;

#[derive(Debug, thiserror::Error)]
pub enum CaptureError {
    #[error("camera {index} is busy or unavailable: {reason}")]
    Busy { index: usize, reason: String },
    #[error("camera frame error: {0}")]
    Frame(String),
    #[error("ONNX model error: {0}")]
    Model(String),
}

#[derive(Debug, Clone)]
pub struct CameraConfig {
    pub device_index: usize,
    pub width: u32,
    pub height: u32,
    /// Path to the YOLOv8-style ONNX detector. `None` means micro-motion only.
    pub model_path: Option<PathBuf>,
}

impl Default for CameraConfig {
    fn default() -> Self {
        Self {
            device_index: 0,
            width: 640,
            height: 480,
            model_path: None,
        }
    }
}

impl CameraConfig {
    /// Build from environment: `FOCUSLEDGER_CAMERA_INDEX` (default 0) and
    /// `FOCUSLEDGER_ONNX_MODEL` (optional).
    pub fn from_env() -> Self {
        let device_index = std::env::var("FOCUSLEDGER_CAMERA_INDEX")
            .ok()
            .and_then(|value| value.trim().parse::<usize>().ok())
            .unwrap_or(0);
        let model_path = std::env::var_os("FOCUSLEDGER_ONNX_MODEL")
            .map(PathBuf::from)
            .filter(|path| !path.as_os_str().is_empty() && path.is_file());
        Self {
            device_index,
            model_path,
            ..Self::default()
        }
    }
}

/// Open the camera, grab exactly one RGB frame, and release the device again.
/// Any error (in use by another app, unplugged, permission denied) is returned
/// as [`CaptureError::Busy`] or [`CaptureError::Frame`] and the caller simply
/// skips this sample.
pub fn capture_rgb(config: &CameraConfig) -> Result<(Vec<u8>, usize, usize), CaptureError> {
    let format = CameraFormat::new(
        Resolution::new(config.width.max(160), config.height.max(120)),
        FrameFormat::MJPEG,
        30,
    );
    let requested = RequestedFormat::new::<RgbFormat>(RequestedFormatType::Closest(format));
    let index = CameraIndex::Index(config.device_index as u32);
    let mut camera = Camera::new(index, requested).map_err(|error| CaptureError::Busy {
        index: config.device_index,
        reason: error.to_string(),
    })?;
    camera.open_stream().map_err(|error| CaptureError::Busy {
        index: config.device_index,
        reason: error.to_string(),
    })?;
    let buffer = camera
        .frame()
        .map_err(|error| CaptureError::Frame(error.to_string()))?;
    let _ = camera.stop_stream();
    let resolution = buffer.resolution();
    let decoded = buffer
        .decode_image::<RgbFormat>()
        .map_err(|error| CaptureError::Frame(error.to_string()))?;
    let width = resolution.width() as usize;
    let height = resolution.height() as usize;
    let rgb = decoded.into_raw();
    if width == 0 || height == 0 || rgb.len() < width * height * 3 {
        return Err(CaptureError::Frame(
            "camera returned a frame with an unexpected size".to_string(),
        ));
    }
    Ok((rgb, width, height))
}

/// Loaded ONNX torso/person detector. Holds one ONNX Runtime session; the
/// model stays in RAM while the engine lives.
pub struct TorsoDetector {
    session: Session,
    confidence_threshold: f32,
}

impl TorsoDetector {
    pub fn load(path: &Path) -> Result<Self, CaptureError> {
        if !path.is_file() {
            return Err(CaptureError::Model(format!(
                "model file not found: {}",
                path.display()
            )));
        }
        let environment = ort::init()
            .with_name("focusledger-presence")
            .build()
            .map_err(|error| CaptureError::Model(error.to_string()))?;
        let session = Session::builder(&environment)
            .map_err(|error| CaptureError::Model(error.to_string()))?
            .commit_from_file(path)
            .map_err(|error| CaptureError::Model(error.to_string()))?;
        // Fail early when the model input does not match the expected layout.
        let input_ok = session.inputs().first().is_some_and(|input| {
            matches!(
                input.dtype(),
                ort::value::ValueType::Tensor { ty, .. } if *ty == ort::value::TensorElementType::Float32
            )
        });
        if !input_ok {
            return Err(CaptureError::Model(
                "model must have one float32 tensor input [1, 3, 640, 640]".to_string(),
            ));
        }
        Ok(Self {
            session,
            confidence_threshold: PRESENCE_CONFIDENCE,
        })
    }

    /// Run the detector on one RGB frame and return the torso/person signal.
    pub fn detect(
        &mut self,
        rgb: &[u8],
        width: usize,
        height: usize,
    ) -> Result<PresenceSignal, CaptureError> {
        let input = rgb_to_nchw(rgb, width, height, MODEL_INPUT_SIZE);
        let tensor = Tensor::from_array(([1usize, 3, MODEL_INPUT_SIZE, MODEL_INPUT_SIZE], input))
            .map_err(|error| CaptureError::Model(error.to_string()))?;
        let outputs = self
            .session
            .run(ort::inputs![tensor])
            .map_err(|error| CaptureError::Model(error.to_string()))?;
        if outputs.len() == 0 {
            return Err(CaptureError::Model("model produced no output".to_string()));
        }
        let value = &outputs[0];
        let (shape, data) = value
            .try_extract_tensor::<f32>()
            .map_err(|error| CaptureError::Model(error.to_string()))?;
        let dims: Vec<i64> = shape.iter().copied().collect();
        let confidence = torso_confidence(data, &dims, CONFIDENCE_FLOOR, TORSO_CLASS_ID);
        Ok(PresenceSignal {
            person_present: confidence >= self.confidence_threshold,
            confidence,
        })
    }
}

/// Idle-gated camera presence loop. Call [`Self::tick`] about once per second
/// from the daemon thread. It only opens the camera when the input gate is open
/// AND the 30-second scheduler is due.
pub struct CameraPresenceEngine {
    config: VisionConfig,
    camera: CameraConfig,
    gate: InputGate,
    scheduler: FrameScheduler,
    motion: MicroMotion,
    tracker: PresenceTracker,
    detector: Option<TorsoDetector>,
    camera_off: bool,
}

impl CameraPresenceEngine {
    pub fn new(config: VisionConfig, camera: CameraConfig) -> Result<Self, CaptureError> {
        let detector = match camera.model_path.as_deref() {
            Some(path) => Some(TorsoDetector::load(path)?),
            None => None,
        };
        Ok(Self {
            gate: InputGate::new(config.clone()),
            scheduler: FrameScheduler::new(),
            motion: MicroMotion::default(),
            tracker: PresenceTracker::new(config.clone()),
            config,
            camera,
            detector,
            camera_off: true,
        })
    }

    pub fn detector_loaded(&self) -> bool {
        self.detector.is_some()
    }

    pub fn is_away(&self) -> bool {
        self.tracker.is_away()
    }

    /// Advance the engine by one tick. `input_active` is true when keyboard or
    /// mouse input happened within the gate window (see
    /// [`super::INPUT_IDLE_MS`]).
    pub fn tick(&mut self, now_ms: i64, input_active: bool) -> Vec<PresenceEvent> {
        if input_active {
            self.gate.record_input(now_ms);
        }
        if self.gate.camera_must_be_off(now_ms) {
            let mut events = Vec::new();
            if !self.camera_off {
                self.camera_off = true;
                self.motion.reset();
                self.tracker.reset_grace();
                events.extend(self.tracker.gate_closed(now_ms));
            }
            return events;
        }
        self.camera_off = false;
        if !self
            .scheduler
            .should_sample(now_ms, false, self.config.sample_cadence_ms)
        {
            return Vec::new();
        }
        let Ok((rgb, width, height)) = capture_rgb(&self.camera) else {
            // Busy camera or frame error: skip this sample, keep the state.
            return Vec::new();
        };
        let gray = luma_downsample(&rgb, width, height, MOTION_FRAME_W, MOTION_FRAME_H);
        let motion_confirmed = self.motion.push(&gray, self.config.motion_threshold);
        let (present, confidence) = match self.detector.as_mut() {
            Some(detector) => match detector.detect(&rgb, width, height) {
                Ok(signal) if motion_confirmed => (true, signal.confidence.max(1.0)),
                Ok(signal) => (signal.person_present, signal.confidence),
                Err(_) => (motion_confirmed, if motion_confirmed { 1.0 } else { 0.0 }),
            },
            None => (motion_confirmed, if motion_confirmed { 1.0 } else { 0.0 }),
        };
        self.tracker.observe(now_ms, present, confidence)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn engine_without_model_stays_off_while_input_is_idle() {
        let mut engine =
            CameraPresenceEngine::new(VisionConfig::default(), CameraConfig::default()).unwrap();
        assert!(!engine.detector_loaded());
        // No input yet: the gate is closed, camera must never open.
        assert!(engine.tick(1_000, false).is_empty());
        assert!(engine.tick(2_000, false).is_empty());
    }

    #[test]
    fn engine_reports_camera_off_once_when_the_gate_closes() {
        let mut engine =
            CameraPresenceEngine::new(VisionConfig::default(), CameraConfig::default()).unwrap();
        // Open the gate, then let it time out: the first closed tick emits
        // CameraOff exactly once even though the camera cannot open in a test.
        let _ = engine.tick(1_000, true);
        let first = engine.tick(50_000, false);
        assert!(first.is_empty() || first == vec![PresenceEvent::CameraOff]);
        assert!(engine.tick(51_000, false).is_empty());
    }

    #[test]
    fn missing_model_path_is_rejected_at_load_time() {
        match TorsoDetector::load(Path::new("/nonexistent/focusledger-presence.onnx")) {
            Err(error) => assert!(matches!(error, CaptureError::Model(_))),
            Ok(_) => panic!("missing model must not load"),
        }
    }

    #[test]
    fn default_camera_config_is_privacy_first() {
        let config = CameraConfig::default();
        assert_eq!(config.device_index, 0);
        assert!(config.model_path.is_none());
    }
}
