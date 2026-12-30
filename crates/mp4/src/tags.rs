//! The user's own labels for a clip, kept in the file itself, so they survive
//! moving and renaming.

use std::io::{Error, ErrorKind, Read, Result, Seek, SeekFrom, Write};

use crate::facts::parts;

/// Marks the box as ours. Chosen at random.
const ID: [u8; 16] = [
    0x3d, 0xa7, 0x51, 0x8e, 0x12, 0xfc, 0x46, 0x0b, 0x94, 0x6e, 0xd8, 0x27, 0xb5, 0x03, 0x7a, 0xe1,
];
const HEADER: usize = 24;
/// Always taken up whole, so that a change fits in the same place.
const ROOM: usize = 512;
/// In letters.
pub const LONGEST_TAG: usize = 40;

/// How a tag is stored: without line breaks and the like, and not too long.
pub fn clean_tag(tag: &str) -> String {
    let words: Vec<_> = tag
        .split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|w| !w.is_empty())
        .collect();
    let short: String = words.join(" ").chars().take(LONGEST_TAG).collect();
    short.trim_end().to_owned()
}

/// Fails without changing anything if the file is not a complete MP4, or if the
/// tags need too much room.
pub fn set_tags(file: &mut (impl Read + Write + Seek), tags: &[String]) -> Result<()> {
    let invalid = |problem: &str| Err(Error::new(ErrorKind::InvalidData, problem));
    let mut names: Vec<String> = vec![];
    for name in tags.iter().map(|t| clean_tag(t)) {
        if !name.is_empty() && !names.contains(&name) {
            names.push(name);
        }
    }
    let mut text = names.join("\n").into_bytes();
    if text.len() > ROOM {
        return invalid("a clip cannot have that many tags");
    }
    text.resize(ROOM, 0);
    let mut found = None;
    let is_whole = parts(file, |at, start| {
        if tags_in(start).is_some() {
            found = Some(at);
        }
    })?;
    if !is_whole {
        return invalid("the file is not complete, or is not an MP4");
    }
    if let Some(at) = found {
        file.seek(SeekFrom::Start(at + HEADER as u64))?;
        file.write_all(&text)?;
    } else if !names.is_empty() {
        let mut whole = Vec::with_capacity(HEADER + ROOM);
        whole.extend(((HEADER + ROOM) as u32).to_be_bytes());
        whole.extend(b"uuid");
        whole.extend(ID);
        whole.extend(text);
        file.seek(SeekFrom::End(0))?;
        file.write_all(&whole)?;
    }
    file.flush()
}

/// What a whole box says, if that is ours.
pub(crate) fn tags_in(whole: &[u8]) -> Option<Vec<String>> {
    let text = whole.get(4..)?.strip_prefix(b"uuid")?.strip_prefix(&ID)?;
    if text.len() != ROOM {
        return None;
    }
    let text = String::from_utf8_lossy(text);
    let names = text.trim_end_matches('\0').split('\n').map(clean_tag);
    Some(names.filter(|n| !n.is_empty()).collect())
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;
    use crate::{read_facts, set_starred};

    #[test]
    fn tags_are_stored_and_replaced_in_place() {
        let mut plain = 16u32.to_be_bytes().to_vec();
        plain.extend(b"ftypisom\0\0\0\0");
        let mut file = Cursor::new(plain.clone());
        let tags = |file: &mut Cursor<Vec<u8>>| read_facts(file).unwrap().tags;
        let set = |file: &mut Cursor<Vec<u8>>, tags: &[&str]| {
            let tags: Vec<_> = tags.iter().map(|&t| t.to_owned()).collect();
            set_tags(file, &tags)
        };
        set(&mut file, &[]).unwrap();
        assert_eq!(file.get_ref(), &plain);
        set(&mut file, &["Zürich 🐉", " two\n lines ", "", "two lines"]).unwrap();
        assert_eq!(tags(&mut file), ["Zürich 🐉", "two lines"]);
        let size = file.get_ref().len();
        set_starred(&mut file, true).unwrap();
        set(&mut file, &["Boss"]).unwrap();
        assert_eq!(tags(&mut file), ["Boss"]);
        assert!(read_facts(&mut file).unwrap().is_starred);
        assert_eq!(file.get_ref().len(), size + 25);
        assert_eq!(file.get_ref()[..16], plain);

        // Too many changes nothing.
        let many: Vec<_> = (0..30).map(|n| format!("{n} {}", "x".repeat(30))).collect();
        assert!(set_tags(&mut file, &many).is_err());
        assert_eq!(tags(&mut file), ["Boss"]);
        set(&mut file, &[]).unwrap();
        assert!(tags(&mut file).is_empty());
        let mut broken = Cursor::new(plain[..10].to_vec());
        assert!(set(&mut broken, &["Boss"]).is_err());
        assert_eq!(broken.get_ref().len(), 10);
        assert_eq!(clean_tag(&"é".repeat(90)).chars().count(), LONGEST_TAG);
    }
}
