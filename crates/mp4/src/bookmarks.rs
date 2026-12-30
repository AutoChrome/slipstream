//! The moments a user marked, kept in the file itself like the application's
//! name.

use std::io::Write;

use slipstream_core::Ticks;

/// Marks the box as ours. Chosen at random.
const ID: [u8; 16] = [
    0x1d, 0x84, 0xe6, 0x3a, 0x70, 0xb9, 0x4c, 0x15, 0xa2, 0x5e, 0xf3, 0x08, 0x91, 0x6c, 0x27, 0xdb,
];
const HEADER: usize = 24;
/// More than anyone needs, and few enough to be read with the box's start.
pub const MAX_BOOKMARKS: usize = 200;
pub(crate) const LONGEST_BOX: usize = HEADER + MAX_BOOKMARKS * 4;

/// Call when `out` is at the end of a complete file. Times count from the
/// start of the clip. Only the first [`MAX_BOOKMARKS`] are kept.
pub fn append_bookmarks(out: &mut impl Write, bookmarks: &[Ticks]) -> std::io::Result<()> {
    let bookmarks = &bookmarks[..bookmarks.len().min(MAX_BOOKMARKS)];
    if bookmarks.is_empty() {
        return Ok(());
    }
    let size = HEADER + bookmarks.len() * 4;
    let mut whole = Vec::with_capacity(size);
    whole.extend((size as u32).to_be_bytes());
    whole.extend(b"uuid");
    whole.extend(ID);
    for time in bookmarks {
        let millis = u32::try_from(time.0.max(0) / Ticks::from_millis(1).0);
        whole.extend(millis.unwrap_or(u32::MAX).to_be_bytes());
    }
    out.write_all(&whole)
}

/// The times in a whole box, if that is ours.
pub(crate) fn bookmarks_in(whole: &[u8]) -> Option<Vec<Ticks>> {
    let times = whole.get(8..)?.strip_prefix(&ID)?.as_chunks::<4>().0;
    let times = times.iter().take(MAX_BOOKMARKS);
    Some(
        times
            .map(|t| Ticks::from_millis(u32::from_be_bytes(*t).into()))
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_so_many_are_kept() {
        let times: Vec<_> = (0..500).map(Ticks::from_secs).collect();
        let mut file = vec![];
        append_bookmarks(&mut file, &times).unwrap();
        assert_eq!(file.len(), LONGEST_BOX);
        assert_eq!(bookmarks_in(&file).unwrap(), times[..MAX_BOOKMARKS]);
        assert_eq!(bookmarks_in(b"\0\0\0\x20uuidsomething of another"), None);
    }
}
