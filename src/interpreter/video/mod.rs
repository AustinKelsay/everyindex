//! Video Segment slicing via ffprobe/ffmpeg within Clipstral's <=60s window.
//!
//! Split by concern: `probe` (ffprobe metadata), `frames` (Segment slicing and frame
//! sampling), and `image` (bounded JPEG keyframes and Decision images). Every item is
//! re-exported here, so `interpreter::video::*` paths are unchanged.

mod exif;
mod frames;
mod image;
mod probe;

pub use exif::*;
pub use frames::{SampledFrames, sample_segment_frames, slice_video_segments};
pub use image::*;
pub use probe::*;

/// Default bounded Segment window (15 seconds).
pub const DEFAULT_VIDEO_SEGMENT_WINDOW_MS: i64 = 15_000;

/// Maximum bounded Segment window matching Clipstral's ~1-minute training envelope.
pub const MAX_VIDEO_SEGMENT_WINDOW_MS: i64 = 60_000;

/// Minimum sensible Segment window (1 second).
pub const MIN_VIDEO_SEGMENT_WINDOW_MS: i64 = 1_000;

/// Maximum evenly spaced frames sampled per Segment for Clipstral video embedding.
pub const MAX_SEGMENT_SAMPLE_FRAMES: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VideoSegmentSpec {
    pub segment_index: usize,
    pub start_ms: i64,
    pub end_ms: i64,
}

/// Clamps a requested Segment window into the valid Clipstral envelope `[1s, 60s]`.
pub fn clamp_segment_window_ms(window_ms: i64) -> i64 {
    window_ms.clamp(MIN_VIDEO_SEGMENT_WINDOW_MS, MAX_VIDEO_SEGMENT_WINDOW_MS)
}

/// Computes bounded, non-overlapping Segment coordinates for a video of `duration_ms`.
pub fn plan_segments(duration_ms: i64, window_ms: i64) -> Vec<VideoSegmentSpec> {
    let duration_ms = duration_ms.max(0);
    if duration_ms == 0 {
        return Vec::new();
    }
    let window_ms = clamp_segment_window_ms(window_ms);
    let mut segments = Vec::new();
    let mut start_ms = 0i64;
    let mut segment_index = 0usize;

    while start_ms < duration_ms {
        let end_ms = (start_ms + window_ms).min(duration_ms);
        segments.push(VideoSegmentSpec {
            segment_index,
            start_ms,
            end_ms,
        });
        start_ms = end_ms;
        segment_index += 1;
    }

    segments
}
