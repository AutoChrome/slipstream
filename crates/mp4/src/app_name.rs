//! Which application a clip shows, kept in the file itself, so it survives
//! moving and renaming. Players skip boxes they do not know.

use std::io::Write;

/// Marks the box as ours. Chosen at random.
const ID: [u8; 16] = [
    0x5b, 0x1e, 0x93, 0x27, 0xc4, 0x0d, 0x4a, 0x66, 0x9f, 0x31, 0x72, 0xe8, 0x0a, 0xbd, 0x54, 0xc9,
];
const HEADER: usize = 24;
const LONGEST: usize = 200;

/// Call when `out` is at the end of a complete file.
pub fn append_app_name(out: &mut impl Write, name: &str) -> std::io::Result<()> {
    let mut end = name.len().min(LONGEST);
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    let name = &name.as_bytes()[..end];
    if name.is_empty() {
        return Ok(());
    }
    let mut whole = Vec::with_capacity(HEADER + name.len());
    whole.extend(((HEADER + name.len()) as u32).to_be_bytes());
    whole.extend(b"uuid");
    whole.extend(ID);
    whole.extend(name);
    out.write_all(&whole)
}

/// The name in a whole box, if that is ours.
pub(crate) fn name_in(whole: &[u8]) -> Option<String> {
    let name = whole.get(8..)?.strip_prefix(&ID)?;
    let name = String::from_utf8_lossy(&name[..name.len().min(LONGEST)]);
    let name: String = name.chars().filter(|c| !c.is_control()).collect();
    Some(name.trim().to_owned()).filter(|n| !n.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_names_are_cut_between_letters() {
        let mut long = vec![];
        append_app_name(&mut long, &("a".to_owned() + &"ü".repeat(500))).unwrap();
        assert_eq!(long.len(), HEADER + LONGEST - 1);
        assert_eq!(name_in(&long).unwrap().chars().count(), 100);
        assert_eq!(name_in(b"\0\0\0\x20uuidsomething of another"), None);
    }
}
