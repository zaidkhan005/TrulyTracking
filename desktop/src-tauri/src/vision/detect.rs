//! Pure preprocessing and postprocessing for the camera presence engine.
//!
//! The ONNX torso/person detector (see [`super::camera`]) uses these helpers:
//! letterbox an RGB frame into a 640x640 float tensor, decode a YOLOv8-style
//! output, run non-maximum suppression, and find the highest torso/person
//! confidence. Micro-motion uses [`luma_downsample`] to shrink a frame to a
//! tiny in-RAM grayscale buffer. Nothing here touches the camera, the model, or
//! the disk, so every function is unit-testable.

pub const MODEL_INPUT_SIZE: usize = 640;
/// Class index that means "person / torso / head-shoulders" in the model.
/// COCO YOLOv8 models use 0 for person; a custom torso model must use 0 too.
pub const TORSO_CLASS_ID: usize = 0;
/// Confidence at or above which a detection counts as a present person.
pub const PRESENCE_CONFIDENCE: f32 = 0.35;
/// Soft floor so the reported confidence is informative even when low.
pub const CONFIDENCE_FLOOR: f32 = 0.05;
pub const NMS_IOU_THRESHOLD: f32 = 0.45;

/// Placement of a source frame inside the square model input after an
/// aspect-preserving resize.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Letterbox {
    pub scale: f32,
    pub resized_w: usize,
    pub resized_h: usize,
    pub pad_x: usize,
    pub pad_y: usize,
}

pub fn letterbox_params(src_w: usize, src_h: usize, dst: usize) -> Letterbox {
    if src_w == 0 || src_h == 0 || dst == 0 {
        return Letterbox {
            scale: 1.0,
            resized_w: dst,
            resized_h: dst,
            pad_x: 0,
            pad_y: 0,
        };
    }
    let scale = (dst as f32 / src_w as f32).min(dst as f32 / src_h as f32);
    let resized_w = ((src_w as f32 * scale).round() as usize).clamp(1, dst);
    let resized_h = ((src_h as f32 * scale).round() as usize).clamp(1, dst);
    Letterbox {
        scale,
        resized_w,
        resized_h,
        pad_x: (dst - resized_w) / 2,
        pad_y: (dst - resized_h) / 2,
    }
}

/// Convert an RGB frame to a `3 x dst x dst` NCHW float tensor letterboxed to
/// the model input. Pixel values are scaled to 0..1; padding is gray 114/255
/// (the usual YOLO fill). A frame whose length does not match its dimensions
/// yields an all-padding tensor instead of reading out of bounds.
pub fn rgb_to_nchw(rgb: &[u8], src_w: usize, src_h: usize, dst: usize) -> Vec<f32> {
    let fill = 114.0 / 255.0;
    let mut out = vec![fill; 3 * dst * dst];
    if dst == 0 || src_w == 0 || src_h == 0 || rgb.len() < src_w * src_h * 3 {
        return out;
    }
    let lb = letterbox_params(src_w, src_h, dst);
    let plane = dst * dst;
    for y in 0..lb.resized_h {
        let sy = (((y as f32 + 0.5) * src_h as f32 / lb.resized_h as f32) as usize).min(src_h - 1);
        for x in 0..lb.resized_w {
            let sx =
                (((x as f32 + 0.5) * src_w as f32 / lb.resized_w as f32) as usize).min(src_w - 1);
            let src = (sy * src_w + sx) * 3;
            let at = (y + lb.pad_y) * dst + (x + lb.pad_x);
            out[at] = rgb[src] as f32 / 255.0;
            out[plane + at] = rgb[src + 1] as f32 / 255.0;
            out[2 * plane + at] = rgb[src + 2] as f32 / 255.0;
        }
    }
    out
}

/// One raw detection in model-input pixels (center x/y and width/height).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Candidate {
    pub class_id: usize,
    pub score: f32,
    pub cx: f32,
    pub cy: f32,
    pub w: f32,
    pub h: f32,
}

/// Decode a YOLOv8-style output tensor. Both `[1, 4 + classes, N]` and
/// `[1, N, 4 + classes]` layouts are accepted; the layout is inferred from the
/// two trailing dimensions (the smaller one is the channel count). Each anchor
/// row is `cx, cy, w, h` followed by one probability per class. Returns every
/// anchor whose best class score is above `conf_threshold`.
pub fn decode_yolo_output(data: &[f32], dims: &[i64], conf_threshold: f32) -> Vec<Candidate> {
    if dims.len() != 3 || dims[0] != 1 {
        return Vec::new();
    }
    let Some((channels_first, channels, anchors)) = yolo_layout(dims, data.len()) else {
        return Vec::new();
    };
    let classes = channels - 4;
    let at = |anchor: usize, channel: usize| -> f32 {
        if channels_first {
            data[channel * anchors + anchor]
        } else {
            data[anchor * channels + channel]
        }
    };
    let mut out = Vec::new();
    for anchor in 0..anchors {
        let mut best_class = 0usize;
        let mut best_score = f32::NEG_INFINITY;
        for class in 0..classes {
            let score = at(anchor, 4 + class);
            if score > best_score {
                best_score = score;
                best_class = class;
            }
        }
        if best_score.is_finite() && best_score >= conf_threshold {
            let w = at(anchor, 2);
            let h = at(anchor, 3);
            if w > 0.0 && h > 0.0 {
                out.push(Candidate {
                    class_id: best_class,
                    score: best_score,
                    cx: at(anchor, 0),
                    cy: at(anchor, 1),
                    w,
                    h,
                });
            }
        }
    }
    out
}

/// Detect the YOLO output layout. Returns `(channels_first, channels, anchors)`
/// for `[1, C, N]` or `[1, N, C]` outputs. A channel count is `4 + classes`
/// (between 5 and 512). When both trailing dimensions could be a channel
/// count, the smaller one is the channel count (YOLOv8 at 640 has 84 channels
/// and 8400 anchors).
fn yolo_layout(dims: &[i64], data_len: usize) -> Option<(bool, usize, usize)> {
    if dims.len() != 3 || dims[0] != 1 {
        return None;
    }
    let (d1, d2) = (dims[1], dims[2]);
    if d1 < 1 || d2 < 1 || data_len != (d1 as usize) * (d2 as usize) {
        return None;
    }
    let looks_like_channels = |d: i64| (5..=512).contains(&d);
    let channels_first = match (looks_like_channels(d1), looks_like_channels(d2)) {
        (true, false) => true,
        (false, true) => false,
        (true, true) => d1 <= d2,
        (false, false) => return None,
    };
    if channels_first {
        Some((true, d1 as usize, d2 as usize))
    } else {
        Some((false, d2 as usize, d1 as usize))
    }
}

fn area_bounds(c: &Candidate) -> (f32, f32, f32, f32) {
    (
        c.cx - c.w / 2.0,
        c.cy - c.h / 2.0,
        c.cx + c.w / 2.0,
        c.cy + c.h / 2.0,
    )
}

/// Intersection over union of two boxes in the same pixel space.
pub fn iou(a: &Candidate, b: &Candidate) -> f32 {
    let (ax1, ay1, ax2, ay2) = area_bounds(a);
    let (bx1, by1, bx2, by2) = area_bounds(b);
    let inter_w = (ax2.min(bx2) - ax1.max(bx1)).max(0.0);
    let inter_h = (ay2.min(by2) - ay1.max(by1)).max(0.0);
    let inter = inter_w * inter_h;
    let union = a.w * a.h + b.w * b.h - inter;
    if union <= 0.0 {
        0.0
    } else {
        inter / union
    }
}

/// Greedy non-maximum suppression across all classes. Returns survivors in
/// descending score order.
pub fn nms(mut candidates: Vec<Candidate>, iou_threshold: f32) -> Vec<Candidate> {
    candidates.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let mut kept: Vec<Candidate> = Vec::new();
    for candidate in candidates {
        if kept
            .iter()
            .all(|existing| iou(existing, &candidate) <= iou_threshold)
        {
            kept.push(candidate);
        }
    }
    kept
}

/// Highest torso/person confidence for `class_id` in a raw model output.
/// Scans every anchor's score for that class (not just each anchor's best
/// class, because YOLOv8 outputs are multi-label). Returns 0.0 when no anchor
/// reaches `conf_threshold`. Pass [`CONFIDENCE_FLOOR`] as `conf_threshold` to
/// get the real probability instead of a threshold cut.
pub fn torso_confidence(data: &[f32], dims: &[i64], conf_threshold: f32, class_id: usize) -> f32 {
    let Some((channels_first, channels, anchors)) = yolo_layout(dims, data.len()) else {
        return 0.0;
    };
    let classes = channels - 4;
    if class_id >= classes {
        return 0.0;
    }
    let channel = 4 + class_id;
    let mut best = 0.0_f32;
    for anchor in 0..anchors {
        let score = if channels_first {
            data[channel * anchors + anchor]
        } else {
            data[anchor * channels + channel]
        };
        if score.is_finite() && score > best {
            best = score;
        }
    }
    if best >= conf_threshold {
        best
    } else {
        0.0
    }
}

/// Shrink an RGB frame to a small grayscale buffer (BT.601 luma) for
/// micro-motion. Uses nearest sampling so the result is deterministic and
/// cheap; a malformed frame returns a black buffer of the right size.
pub fn luma_downsample(
    rgb: &[u8],
    src_w: usize,
    src_h: usize,
    dst_w: usize,
    dst_h: usize,
) -> Vec<u8> {
    let mut out = vec![0u8; dst_w * dst_h];
    if dst_w == 0 || dst_h == 0 || src_w == 0 || src_h == 0 || rgb.len() < src_w * src_h * 3 {
        return out;
    }
    for y in 0..dst_h {
        let sy = (y * src_h / dst_h).min(src_h - 1);
        for x in 0..dst_w {
            let sx = (x * src_w / dst_w).min(src_w - 1);
            let at = (sy * src_w + sx) * 3;
            let luma =
                0.299 * rgb[at] as f32 + 0.587 * rgb[at + 1] as f32 + 0.114 * rgb[at + 2] as f32;
            out[y * dst_w + x] = luma.round().clamp(0.0, 255.0) as u8;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn candidate(class_id: usize, score: f32, cx: f32, cy: f32, w: f32, h: f32) -> Candidate {
        Candidate {
            class_id,
            score,
            cx,
            cy,
            w,
            h,
        }
    }

    #[test]
    fn letterbox_keeps_aspect_ratio_and_centers_the_frame() {
        let lb = letterbox_params(1280, 720, 640);
        assert_eq!(lb.resized_w, 640);
        assert_eq!(lb.resized_h, 360);
        assert_eq!(lb.pad_x, 0);
        assert_eq!(lb.pad_y, 140);
        assert!((lb.scale - 0.5).abs() < 1e-6);
        let portrait = letterbox_params(480, 640, 640);
        assert_eq!((portrait.resized_w, portrait.resized_h), (480, 640));
        assert_eq!((portrait.pad_x, portrait.pad_y), (80, 0));
        let degenerate = letterbox_params(0, 0, 640);
        assert_eq!((degenerate.pad_x, degenerate.pad_y), (0, 0));
    }

    #[test]
    fn rgb_to_nchw_writes_planes_and_gray_padding() {
        // 2x1 source: red pixel, green pixel, letterboxed into 4x4.
        let rgb = [255u8, 0, 0, 0, 255, 0];
        let tensor = rgb_to_nchw(&rgb, 2, 1, 4);
        assert_eq!(tensor.len(), 3 * 4 * 4);
        // 2x1 -> resized 4x2, pad_y = 1. Row 0 is padding, rows 1..3 hold pixels.
        let fill = 114.0 / 255.0;
        for value in tensor.iter().take(4) {
            assert!((value - fill).abs() < 1e-6);
        }
        let row = 4;
        // Nearest-neighbor resize: x=0,1 sample the red pixel; x=2,3 the green.
        assert!((tensor[row] - 1.0).abs() < 1e-6);
        assert!((tensor[row + 1] - 1.0).abs() < 1e-6);
        assert!(tensor[row + 2].abs() < 1e-6);
        assert!(tensor[row + 3].abs() < 1e-6);
        let green_plane = 16;
        assert!(tensor[green_plane + row].abs() < 1e-6);
        assert!(tensor[green_plane + row + 1].abs() < 1e-6);
        assert!((tensor[green_plane + row + 2] - 1.0).abs() < 1e-6);
        assert!((tensor[green_plane + row + 3] - 1.0).abs() < 1e-6);
        // Wrong-sized buffer yields only padding.
        let empty = rgb_to_nchw(&[1, 2, 3], 64, 64, 8);
        assert!(empty.iter().all(|value| (value - fill).abs() < 1e-6));
    }

    #[test]
    fn decode_handles_channels_first_and_anchors_first_layouts() {
        // 2 classes, 3 anchors. Anchor 1 is a strong class-0 detection.
        let channels_first = vec![
            // cx: anchors 0, 1, 2
            100.0, 250.0, 120.0, // cy
            200.0, 420.0, 60.0, // w
            300.0, 100.0, 60.0, // h
            50.0, 400.0, 60.0, // class 0
            0.01, 0.90, 0.02, // class 1
            0.10, 0.05, 0.80,
        ];
        let dims_cf = [1i64, 6, 3];
        let decoded = decode_yolo_output(&channels_first, &dims_cf, 0.30);
        assert_eq!(decoded.len(), 2);
        assert_eq!(decoded[0], candidate(0, 0.90, 250.0, 420.0, 100.0, 400.0));
        assert_eq!(decoded[1], candidate(1, 0.80, 120.0, 60.0, 60.0, 60.0));

        // Same data laid out as [1, N=3, C=6].
        let anchors_first = vec![
            100.0, 200.0, 300.0, 50.0, 0.01, 0.10, // anchor 0
            250.0, 420.0, 100.0, 400.0, 0.90, 0.05, // anchor 1
            120.0, 60.0, 60.0, 60.0, 0.02, 0.80, // anchor 2
        ];
        let decoded_af = decode_yolo_output(&anchors_first, &[1i64, 3, 6], 0.30);
        assert_eq!(decoded_af, decoded);
    }

    #[test]
    fn decode_rejects_bad_shapes_and_zero_sized_boxes() {
        assert!(decode_yolo_output(&[], &[1, 5, 0], 0.1).is_empty());
        assert!(decode_yolo_output(&[0.0; 12], &[1, 2, 2], 0.1).is_empty());
        assert!(decode_yolo_output(&[0.0; 12], &[12], 0.1).is_empty());
        // Wrong data length for the shape.
        assert!(decode_yolo_output(&[0.0; 5], &[1, 6, 3], 0.1).is_empty());
        // Zero width box is dropped even with a high score.
        let data = vec![10.0, 10.0, 0.0, 20.0, 0.99];
        assert!(decode_yolo_output(&data, &[1, 5, 1], 0.1).is_empty());
    }

    #[test]
    fn nms_keeps_highest_score_and_drops_overlaps() {
        let strong = candidate(0, 0.9, 100.0, 100.0, 80.0, 80.0);
        let overlapping = candidate(0, 0.7, 105.0, 100.0, 80.0, 80.0);
        let separate = candidate(0, 0.6, 400.0, 400.0, 80.0, 80.0);
        let kept = nms(vec![overlapping, separate, strong], NMS_IOU_THRESHOLD);
        assert_eq!(kept.len(), 2);
        assert_eq!(kept[0], strong);
        assert_eq!(kept[1], separate);
        assert!(iou(&strong, &separate) < 1e-6);
        assert!(iou(&strong, &overlapping) > 0.85);
        let zero = candidate(0, 0.5, 0.0, 0.0, 0.0, 0.0);
        assert_eq!(iou(&zero, &zero), 0.0);
    }

    #[test]
    fn torso_confidence_reads_the_torso_class_only() {
        // One anchor with class 0 = 0.42 and class 1 = 0.95.
        let data = [50.0, 60.0, 40.0, 80.0, 0.42, 0.95];
        let dims = [1i64, 6, 1];
        assert!(
            (torso_confidence(&data, &dims, CONFIDENCE_FLOOR, TORSO_CLASS_ID) - 0.42).abs() < 1e-6
        );
        assert!((torso_confidence(&data, &dims, CONFIDENCE_FLOOR, 1) - 0.95).abs() < 1e-6);
        assert_eq!(torso_confidence(&data, &dims, CONFIDENCE_FLOOR, 2), 0.0);
        assert_eq!(torso_confidence(&[], &dims, CONFIDENCE_FLOOR, 0), 0.0);
        // Floor above the score hides the detection.
        assert_eq!(torso_confidence(&data, &dims, 0.5, TORSO_CLASS_ID), 0.0);
    }

    #[test]
    fn luma_downsample_averages_channels_and_handles_bad_input() {
        let rgb = [255u8, 255, 255, 0, 0, 0, 255, 0, 0, 0, 255, 0]; // 2x2: white, black, red, green
        let gray = luma_downsample(&rgb, 2, 2, 2, 2);
        assert_eq!(gray.len(), 4);
        assert_eq!(gray[0], 255);
        assert_eq!(gray[1], 0);
        assert_eq!(gray[2], (0.299 * 255.0_f32).round() as u8);
        assert_eq!(gray[3], (0.587 * 255.0_f32).round() as u8);
        let small = luma_downsample(&rgb, 2, 2, 1, 1);
        assert_eq!(small, vec![255]);
        assert_eq!(luma_downsample(&[0; 6], 8, 8, 2, 2), vec![0, 0, 0, 0]);
        assert!(luma_downsample(&rgb, 2, 2, 0, 0).is_empty());
    }
}
