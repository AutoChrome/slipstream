//! The files with what the program has learnt about speech.

use std::io::Write;
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::SpeechError;

/// OpenAI's Whisper models, made smaller by the makers of whisper.cpp. They are
/// under the MIT licence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Model {
    Quick,
    Accurate,
}

/// Exactly these files are used, whatever is added there later.
const SOURCE: &str = "https://huggingface.co/ggerganov/whisper.cpp/resolve/5359861c739e955e79d9a303bcbc70fb988958b1/";

impl Model {
    pub const ALL: [Self; 2] = [Self::Quick, Self::Accurate];

    fn file(self) -> &'static str {
        match self {
            Self::Quick => "ggml-base-q5_1.bin",
            Self::Accurate => "ggml-small-q5_1.bin",
        }
    }

    /// In bytes.
    pub fn size(self) -> u64 {
        match self {
            Self::Quick => 59_707_625,
            Self::Accurate => 190_085_487,
        }
    }

    fn digest(self) -> &'static str {
        match self {
            Self::Quick => "422f1ae452ade6f30a004d7e5c6a43195e4433bc370bf23fac9cc591f01a8898",
            Self::Accurate => "ae85e4a935d7a567bd102fe55afc16bb595bdb618e11b2fc7591bc08120411bb",
        }
    }

    fn path(self, folder: &Path) -> PathBuf {
        folder.join(self.file())
    }

    pub fn is_here(self, folder: &Path) -> bool {
        let details = self.path(folder).metadata();
        details.is_ok_and(|d| d.is_file() && d.len() == self.size())
    }

    /// `progress` gets the bytes so far, and may stop the download.
    pub fn download(
        self,
        folder: &Path,
        progress: impl FnMut(u64) -> ControlFlow<()>,
    ) -> Result<(), SpeechError> {
        let url = format!("{SOURCE}{}", self.file());
        let model = slipstream_net::fetch_while(&url, self.size(), progress)?;
        self.store(folder, &model)
    }

    fn store(self, folder: &Path, model: &[u8]) -> Result<(), SpeechError> {
        self.check(model)?;
        std::fs::create_dir_all(folder)?;
        // Under its real name only once it is complete.
        let mut file = tempfile::NamedTempFile::new_in(folder)?;
        file.write_all(model)?;
        file.as_file().sync_all()?;
        file.persist(self.path(folder)).map_err(|e| e.error)?;
        Ok(())
    }

    /// Reads it from the disk, and makes sure that it is what it should be.
    pub fn load(self, folder: &Path) -> Result<Vec<u8>, SpeechError> {
        let path = self.path(folder);
        if path.metadata()?.len() != self.size() {
            return Err(SpeechError::Damaged);
        }
        let model = std::fs::read(&path)?;
        if let Err(e) = self.check(&model) {
            // So that it is offered again.
            let _ = std::fs::remove_file(&path);
            return Err(e);
        }
        Ok(model)
    }

    pub fn delete(self, folder: &Path) -> std::io::Result<()> {
        std::fs::remove_file(self.path(folder))
    }

    fn check(self, model: &[u8]) -> Result<(), SpeechError> {
        let digest = Sha256::digest(model);
        let digest: String = digest.iter().map(|b| format!("{b:02x}")).collect();
        if digest != self.digest() {
            return Err(SpeechError::Damaged);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn other_files_are_not_used() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("speech");
        let model = Model::Quick;
        assert!(!model.is_here(&folder));
        assert!(matches!(
            model.store(&folder, b"something"),
            Err(SpeechError::Damaged)
        ));
        assert!(!folder.exists());

        // Of the right size, but with other contents.
        std::fs::create_dir(&folder).unwrap();
        let path = folder.join(model.file());
        let file = std::fs::File::create(&path).unwrap();
        file.set_len(model.size()).unwrap();
        drop(file);
        assert!(model.is_here(&folder));
        assert!(matches!(model.load(&folder), Err(SpeechError::Damaged)));
        assert!(!path.exists());
    }
}
