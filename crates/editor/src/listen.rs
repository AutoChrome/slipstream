//! Goes through the sound of a project as fast as possible, to find speech.

use std::ops::ControlFlow;

use slipstream_core::Ticks;
use slipstream_project::Project;
use slipstream_win::MediaRuntime;

use crate::{EditorError, Mixer};

const RATE: u32 = 48_000;
const PIECE: usize = 4_800;

/// The names of the sounds that can be heard, such as "Microphone".
pub fn sound_names(project: &Project) -> Vec<String> {
    let mut names = vec![];
    for layer in project.layers.iter().filter(|l| !l.muted) {
        for (n, sound) in layer
            .clips
            .iter()
            .flat_map(|c| c.used_sounds().map(move |s| (c, s)))
        {
            let name = n.media.sounds.get(sound.0);
            if let Some(name) = name.filter(|name| !sound.1.muted && !names.contains(*name)) {
                names.push(name.clone());
            }
        }
    }
    names
}

/// Gives the sound of the whole timeline in pieces, and how much of it is done.
/// Unless `only` is empty, all other sounds are left out. What can be heard is as loud as
/// it was recorded.
pub fn listen(
    project: &Project,
    only: &[String],
    mut each: impl FnMut(&[[f32; 2]], f32) -> ControlFlow<()>,
) -> Result<(), EditorError> {
    let _runtime = MediaRuntime::new()?;
    let mut project = project.clone();
    for layer in &mut project.layers {
        layer.volume = if layer.volume > 0.0 { 1.0 } else { 0.0 };
        for clip in &mut layer.clips {
            let names = clip.media.sounds.clone();
            for (sound, name) in clip.sounds.iter_mut().zip(names) {
                sound.muted |= sound.volume <= 0.0 || (!only.is_empty() && !only.contains(&name));
                sound.volume = 1.0;
            }
        }
    }
    let end = project.length().to_units(RATE);
    let mut mixer = Mixer::new(true);
    let mut piece = vec![[0.0; 2]; PIECE];
    let mut at = 0;
    while at < end {
        mixer.mix(&project, at, &mut piece);
        at += PIECE as i64;
        let done = Ticks::from_units(at, RATE).0 as f32 / project.length().0.max(1) as f32;
        if each(&piece, done.min(1.0)).is_break() {
            return Err(EditorError::Cancelled);
        }
    }
    match mixer.problem() {
        Some(problem) => Err(EditorError::Unreadable(problem.into())),
        None => Ok(()),
    }
}
