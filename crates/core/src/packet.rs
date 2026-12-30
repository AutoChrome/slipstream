//! Encoded media, as it travels from the encoders to the buffer.

use crate::Ticks;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TrackId {
    Video,
    SystemAudio,
    Microphone,
    /// People in a call, if they are kept apart from the other sounds.
    VoiceChat,
}

/// One encoded frame.
///
/// Video data is length-prefixed NAL units without parameter sets. Audio data
/// is a raw AAC frame without an ADTS header.
#[derive(Clone, PartialEq, Eq)]
pub struct Packet {
    pub track: TrackId,
    /// When the decoded result should be presented. For audio this already
    /// accounts for encoder delay.
    pub pts: Ticks,
    pub duration: Ticks,
    /// True for an IDR frame. Always true for audio.
    pub keyframe: bool,
    pub data: Box<[u8]>,
}

// Written by hand so that captured content can never reach a log by accident.
impl std::fmt::Debug for Packet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Packet")
            .field("track", &self.track)
            .field("pts", &self.pts)
            .field("duration", &self.duration)
            .field("keyframe", &self.keyframe)
            .field("len", &self.data.len())
            .finish()
    }
}
