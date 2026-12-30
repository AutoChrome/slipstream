//! What can be told about a clip at a glance.

use std::io::{Read, Seek, SeekFrom};

use slipstream_core::Ticks;

use crate::app_name::name_in;
use crate::bookmarks::{LONGEST_BOX, bookmarks_in};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Facts {
    pub length: Option<Ticks>,
    /// The application it shows, if Slipstream made it and knew.
    pub app: Option<String>,
    /// Moments the user marked, counted from the start.
    pub bookmarks: Vec<Ticks>,
}

/// Quick even for large files, as only the start of each of their parts is read.
pub fn read_facts(file: &mut (impl Read + Seek)) -> std::io::Result<Facts> {
    let end = file.seek(SeekFrom::End(0))?;
    let mut facts = Facts::default();
    let mut at = 0u64;
    // Files have a handful of parts, except for recordings that were cut off.
    for _ in 0..64 {
        if at + 8 > end {
            break;
        }
        file.seek(SeekFrom::Start(at))?;
        // Enough for every part that matters.
        let mut start = Vec::with_capacity(LONGEST_BOX);
        file.by_ref()
            .take(LONGEST_BOX as u64)
            .read_to_end(&mut start)?;
        let size = match number(&start, 0, 4) {
            Some(1) => number(&start, 8, 8).unwrap_or(0),
            Some(size) => size,
            None => 0,
        };
        if size < 8 || size > end - at {
            break;
        }
        start.truncate(usize::try_from(size).unwrap_or(usize::MAX));
        match &start[4..8] {
            b"moov" => facts.length = length_in(&start[8..]),
            b"uuid" => {
                facts.app = name_in(&start).or(facts.app);
                facts.bookmarks = bookmarks_in(&start).unwrap_or(facts.bookmarks);
            }
            _ => {}
        }
        at += size;
    }
    Ok(facts)
}

fn number(bytes: &[u8], at: usize, count: usize) -> Option<u64> {
    let part = bytes.get(at..at + count)?;
    Some(part.iter().fold(0, |n, byte| n << 8 | u64::from(*byte)))
}

/// From the header that comes first in every index.
fn length_in(index: &[u8]) -> Option<Ticks> {
    if index.get(4..8)? != b"mvhd" {
        return None;
    }
    let (rate, length) = if *index.get(8)? == 1 {
        (number(index, 28, 4)?, number(index, 32, 8)?)
    } else {
        (number(index, 20, 4)?, number(index, 24, 4)?)
    };
    let seconds = length as f64 / rate as f64;
    // Recordings that were cut off say zero.
    (seconds > 0.0 && seconds < 1e6)
        .then_some(Ticks((seconds * Ticks::PER_SECOND as f64).round() as i64))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{append_app_name, append_bookmarks};
    use std::io::Cursor;

    fn sized(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let size = (body.len() as u32 + 8).to_be_bytes();
        [&size, &kind[..], body].concat()
    }

    #[test]
    fn length_and_application_are_found() {
        let mut header = vec![0; 100];
        header[12..16].copy_from_slice(&1000u32.to_be_bytes());
        header[16..20].copy_from_slice(&2500u32.to_be_bytes());
        let index = sized(b"moov", &sized(b"mvhd", &header));
        let mut file = sized(b"ftyp", b"isom");
        file.extend(1u32.to_be_bytes());
        file.extend(b"mdat");
        file.extend(1016u64.to_be_bytes());
        file.extend([7; 1000]);
        file.extend(&index);
        let read = |bytes: &[u8]| read_facts(&mut Cursor::new(bytes)).unwrap();
        let length = Some(Ticks::from_millis(2500));
        let plain = Facts {
            length,
            ..Default::default()
        };
        assert_eq!(read(&file), plain);
        append_app_name(&mut file, "").unwrap();
        append_app_name(&mut file, "Näme\n of a game").unwrap();
        let app = Some("Näme of a game".to_owned());
        let bookmarks = vec![Ticks::ZERO, Ticks::from_millis(1234)];
        append_bookmarks(&mut file, &bookmarks).unwrap();
        let all = Facts {
            length,
            app,
            bookmarks,
        };
        assert_eq!(read(&file), all);
        for cut in 0..file.len() {
            assert_eq!(read(&file[..cut]).bookmarks, []);
        }
        assert_eq!(read(b"not a video at all, but some text"), Facts::default());
    }
}
