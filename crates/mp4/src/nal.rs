//! H.264 and HEVC NAL unit handling.
//!
//! Encoders emit Annex B (start codes); MP4 needs length prefixes, with the
//! parameter sets stored once in the file header.

use mp4_atom::{Avcc, AvccExt, HvcCArray, Hvcc};

use crate::Mp4Error;

/// Codec-specific decoder configuration, built from the encoder's header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VideoConfig {
    H264(Avcc),
    Hevc(Hvcc),
}

const H264_SPS: u8 = 7;
const H264_PPS: u8 = 8;
const HEVC_VPS: u8 = 32;
const HEVC_SPS: u8 = 33;
const HEVC_PPS: u8 = 34;

fn h264_type(nal: &[u8]) -> u8 {
    nal[0] & 0x1f
}

fn hevc_type(nal: &[u8]) -> u8 {
    (nal[0] >> 1) & 0x3f
}

/// Iterates over the non-empty NAL units in an Annex B stream.
pub fn split_annex_b(data: &[u8]) -> impl Iterator<Item = &[u8]> {
    let mut rest = after_start_code(data);
    std::iter::from_fn(move || {
        loop {
            let current = rest?;
            let (nal, next) = match find_start_code(current) {
                Some(at) => (&current[..at], Some(&current[at + 3..])),
                None => (current, None),
            };
            rest = next;
            // Zero bytes before a start code are padding, not NAL data.
            let len = nal.iter().rposition(|&b| b != 0).map_or(0, |i| i + 1);
            if len > 0 {
                return Some(&nal[..len]);
            }
        }
    })
}

fn after_start_code(data: &[u8]) -> Option<&[u8]> {
    find_start_code(data).map(|at| &data[at + 3..])
}

/// Finds `00 00 01`. Skips ahead by up to three bytes at a time, because this
/// runs over every encoded byte.
fn find_start_code(data: &[u8]) -> Option<usize> {
    let mut i = 2;
    while i < data.len() {
        match data[i] {
            0 => i += 1,
            1 if data[i - 1] == 0 && data[i - 2] == 0 => return Some(i - 2),
            _ => i += 3,
        }
    }
    None
}

impl VideoConfig {
    /// Builds the configuration from an Annex B header or keyframe that
    /// contains the parameter sets.
    pub fn h264(header: &[u8]) -> Result<Self, Mp4Error> {
        let of_type = |t| {
            split_annex_b(header)
                .filter(move |n| h264_type(n) == t)
                .map(Vec::from)
        };
        let sps: Vec<Vec<u8>> = of_type(H264_SPS).collect();
        let pps: Vec<Vec<u8>> = of_type(H264_PPS).collect();
        let first = sps
            .first()
            .filter(|s| s.len() >= 4)
            .ok_or(Mp4Error::BadHeader)?;
        if pps.is_empty() {
            return Err(Mp4Error::BadHeader);
        }
        let profile = first[1];
        Ok(Self::H264(Avcc {
            configuration_version: 1,
            avc_profile_indication: profile,
            profile_compatibility: first[2],
            avc_level_indication: first[3],
            length_size: 4,
            // High profile requires this extension. Capture is always 8-bit 4:2:0.
            ext: (profile == 100).then(|| AvccExt {
                chroma_format: 1,
                bit_depth_luma: 8,
                bit_depth_chroma: 8,
                sequence_parameter_sets_ext: vec![],
            }),
            sequence_parameter_sets: sps,
            picture_parameter_sets: pps,
        }))
    }

    /// As [`VideoConfig::h264`], for HEVC.
    pub fn hevc(header: &[u8]) -> Result<Self, Mp4Error> {
        let array = |t| HvcCArray {
            completeness: true,
            nal_unit_type: t,
            nalus: split_annex_b(header)
                .filter(|n| hevc_type(n) == t)
                .map(Vec::from)
                .collect(),
        };
        let arrays = vec![array(HEVC_VPS), array(HEVC_SPS), array(HEVC_PPS)];
        if arrays.iter().any(|a| a.nalus.is_empty()) {
            return Err(Mp4Error::BadHeader);
        }
        let sps = HevcSps::parse(&arrays[1].nalus[0]).ok_or(Mp4Error::BadHeader)?;
        Ok(Self::Hevc(Hvcc {
            configuration_version: 1,
            general_profile_space: sps.ptl[0] >> 6,
            general_tier_flag: sps.ptl[0] & 0x20 != 0,
            general_profile_idc: sps.ptl[0] & 0x1f,
            general_profile_compatibility_flags: sps.ptl[1..5].try_into().expect("four bytes"),
            general_constraint_indicator_flags: sps.ptl[5..11].try_into().expect("six bytes"),
            general_level_idc: sps.ptl[11],
            min_spatial_segmentation_idc: 0,
            parallelism_type: 0,
            chroma_format_idc: sps.chroma_format,
            bit_depth_luma_minus8: sps.luma_minus8,
            bit_depth_chroma_minus8: sps.chroma_minus8,
            avg_frame_rate: 0,
            constant_frame_rate: 0,
            num_temporal_layers: sps.temporal_layers,
            temporal_id_nested: sps.temporal_nested,
            length_size_minus_one: 3,
            arrays,
        }))
    }

    /// Converts an encoded frame to MP4 form. Parameter sets are dropped,
    /// because they are already in the file header.
    pub fn to_length_prefixed(&self, annex_b: &[u8]) -> Result<Box<[u8]>, Mp4Error> {
        let mut out = Vec::with_capacity(annex_b.len() + 16);
        for nal in split_annex_b(annex_b) {
            let skip = match self {
                Self::H264(_) => matches!(h264_type(nal), H264_SPS | H264_PPS),
                Self::Hevc(_) => matches!(hevc_type(nal), HEVC_VPS | HEVC_SPS | HEVC_PPS),
            };
            if !skip {
                let len = u32::try_from(nal.len()).map_err(|_| Mp4Error::TooLarge)?;
                out.extend_from_slice(&len.to_be_bytes());
                out.extend_from_slice(nal);
            }
        }
        Ok(out.into())
    }
}

struct HevcSps {
    /// The first 12 bytes of `profile_tier_level`.
    ptl: [u8; 12],
    temporal_layers: u8,
    temporal_nested: bool,
    chroma_format: u8,
    luma_minus8: u8,
    chroma_minus8: u8,
}

impl HevcSps {
    /// Parses just enough of the SPS (H.265 section 7.3.2.2) for `hvcC`.
    fn parse(nal: &[u8]) -> Option<Self> {
        let rbsp = remove_emulation_prevention(nal.get(2..)?);
        let mut r = Bits {
            data: &rbsp,
            pos: 0,
        };
        r.bits(4)?; // sps_video_parameter_set_id
        let max_sub_layers_minus1 = r.bits(3)? as u8;
        let temporal_nested = r.bits(1)? == 1;
        let mut ptl = [0; 12];
        for b in &mut ptl {
            *b = r.bits(8)? as u8;
        }
        if max_sub_layers_minus1 > 0 {
            let mut present = Vec::new();
            for _ in 0..max_sub_layers_minus1 {
                present.push((r.bits(1)? == 1, r.bits(1)? == 1));
            }
            r.skip(2 * (8 - usize::from(max_sub_layers_minus1)));
            for (profile, level) in present {
                r.skip(if profile { 88 } else { 0 } + if level { 8 } else { 0 });
            }
        }
        r.ue()?; // sps_seq_parameter_set_id
        let chroma_format = r.ue()?;
        if chroma_format == 3 {
            r.bits(1)?; // separate_colour_plane_flag
        }
        r.ue()?; // width
        r.ue()?; // height
        if r.bits(1)? == 1 {
            for _ in 0..4 {
                r.ue()?; // conformance window
            }
        }
        let (luma, chroma) = (r.ue()?, r.ue()?);
        if chroma_format > 3 || luma > 7 || chroma > 7 {
            return None;
        }
        Some(Self {
            ptl,
            temporal_layers: max_sub_layers_minus1 + 1,
            temporal_nested,
            chroma_format: chroma_format as u8,
            luma_minus8: luma as u8,
            chroma_minus8: chroma as u8,
        })
    }
}

fn remove_emulation_prevention(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    let mut zeros = 0;
    for &b in data {
        if zeros >= 2 && b == 3 {
            zeros = 0;
            continue;
        }
        zeros = if b == 0 { zeros + 1 } else { 0 };
        out.push(b);
    }
    out
}

struct Bits<'a> {
    data: &'a [u8],
    pos: usize,
}

impl Bits<'_> {
    fn bits(&mut self, n: u32) -> Option<u32> {
        let mut v = 0;
        for _ in 0..n {
            let byte = *self.data.get(self.pos / 8)?;
            v = (v << 1) | u32::from(byte >> (7 - self.pos % 8) & 1);
            self.pos += 1;
        }
        Some(v)
    }

    fn skip(&mut self, n: usize) {
        self.pos += n;
    }

    /// Unsigned Exp-Golomb.
    fn ue(&mut self) -> Option<u32> {
        let mut zeros = 0;
        while self.bits(1)? == 0 {
            zeros += 1;
            if zeros > 31 {
                return None;
            }
        }
        Some((1u32 << zeros) - 1 + self.bits(zeros)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn splits_both_start_code_lengths_and_padding() {
        let s = [
            0, 0, 0, 1, 0x67, 1, 0, 0, 1, 0x68, 2, 0, 0, 0, 0, 1, 0x65, 0, 0, 3, 9, 0,
        ];
        let nals: Vec<_> = split_annex_b(&s).collect();
        assert_eq!(nals, [&[0x67, 1][..], &[0x68, 2], &[0x65, 0, 0, 3, 9]]);
        assert_eq!(split_annex_b(&[1, 2, 3]).count(), 0);
        assert_eq!(split_annex_b(&[]).count(), 0);
    }

    #[test]
    fn frames_lose_parameter_sets() {
        let header = [0, 0, 0, 1, 0x67, 100, 0, 40, 0, 0, 0, 1, 0x68, 1];
        let config = VideoConfig::h264(&header).unwrap();
        let mut frame = header.to_vec();
        frame.extend([0, 0, 1, 0x65, 7, 8]);
        assert_eq!(
            *config.to_length_prefixed(&frame).unwrap(),
            [0, 0, 0, 3, 0x65, 7, 8]
        );
    }

    #[test]
    fn incomplete_headers_are_errors() {
        assert!(VideoConfig::h264(&[0, 0, 1, 0x67, 100, 0, 40]).is_err());
        assert!(VideoConfig::h264(&[0, 0, 1, 0x67, 0, 0, 1, 0x68, 1]).is_err());
        assert!(
            VideoConfig::hevc(&[
                0, 0, 1, 0x40, 1, 1, 0, 0, 1, 0x42, 1, 1, 0, 0, 1, 0x44, 1, 1
            ])
            .is_err()
        );
    }

    proptest! {
        #[test]
        fn arbitrary_input_never_panics(data in prop::collection::vec(prop_oneof![Just(0u8), Just(1), any::<u8>()], 0..300)) {
            let _ = VideoConfig::h264(&data);
            let _ = VideoConfig::hevc(&data);
            let _ = HevcSps::parse(&data);
            // Compare the fast search with the obvious one.
            prop_assert_eq!(find_start_code(&data), data.windows(3).position(|w| w == [0, 0, 1]));
        }
    }
}
