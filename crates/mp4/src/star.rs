//! Whether a clip is a favourite, kept in the file itself, so it survives
//! moving and renaming. Changing it touches at most a few bytes at the end.

use std::io::{Error, ErrorKind, Read, Result, Seek, SeekFrom, Write};

use crate::facts::parts;

/// Marks the box as ours. Chosen at random.
const ID: [u8; 16] = [
    0xe2, 0x49, 0x0b, 0xd6, 0x8a, 0x35, 0x41, 0xf7, 0xb0, 0x9c, 0x63, 0x1a, 0xce, 0x57, 0x28, 0x74,
];
const HEADER: usize = 24;

/// Fails without changing anything if the file is not a complete MP4.
pub fn set_starred(file: &mut (impl Read + Write + Seek), is_starred: bool) -> Result<()> {
    let mut found = None;
    let is_whole = parts(file, |at, start| {
        if star_in(start).is_some() {
            found = Some(at);
        }
    })?;
    if !is_whole {
        let problem = "the file is not complete, or is not an MP4";
        return Err(Error::new(ErrorKind::InvalidData, problem));
    }
    if let Some(at) = found {
        file.seek(SeekFrom::Start(at + HEADER as u64))?;
        file.write_all(&[is_starred.into()])?;
    } else if is_starred {
        let mut whole = Vec::with_capacity(HEADER + 1);
        whole.extend((HEADER as u32 + 1).to_be_bytes());
        whole.extend(b"uuid");
        whole.extend(ID);
        whole.push(1);
        file.seek(SeekFrom::End(0))?;
        file.write_all(&whole)?;
    }
    file.flush()
}

/// What a whole box says, if that is ours.
pub(crate) fn star_in(whole: &[u8]) -> Option<bool> {
    let flag = whole.get(4..)?.strip_prefix(b"uuid")?.strip_prefix(&ID)?;
    Some(*flag.first()? != 0)
}
