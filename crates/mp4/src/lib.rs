//! Writes one video track and any number of separate audio tracks to MP4.
//!
//! [`write_clip`]: everything is already in RAM when a clip is saved, so the index (`moov`) is
//! computed first and the file is written in a single forward pass with no
//! seeking or rewriting.
//!
//! [`Recording`]: for footage of unknown length. The file can be played at any
//! moment, even if the program or the PC stops without warning.
#![forbid(unsafe_code)]

mod app_name;
mod bookmarks;
mod cut;
mod facts;
pub mod nal;
mod reader;
mod recording;
mod star;
mod tags;
mod writer;

pub use app_name::append_app_name;
pub use bookmarks::{MAX_BOOKMARKS, append_bookmarks};
pub use cut::Cuttable;
pub use facts::{Facts, read_facts};
pub use nal::VideoConfig;
pub use reader::{Index, IndexedSample, TrackFacts, read_index, track_facts};
pub use recording::Recording;
pub use star::set_starred;
pub use tags::{LONGEST_TAG, clean_tag, set_tags};
pub use writer::{AudioTrack, Clip, Sample, VideoTrack, write_clip};

#[derive(Debug, thiserror::Error)]
pub enum Mp4Error {
    #[error("could not write the clip: {0}")]
    Io(#[from] std::io::Error),
    #[error("could not encode the MP4 index: {0}")]
    Atom(#[from] mp4_atom::Error),
    #[error("the clip contains no video")]
    NoVideo,
    #[error("the first video frame is not a keyframe at the start of the clip")]
    BadStart,
    #[error("samples are not in time order")]
    OutOfOrder,
    #[error("a sample, or the gap between two samples, is too large for MP4")]
    TooLarge,
    #[error("the encoder's stream header is missing or invalid")]
    BadHeader,
}
