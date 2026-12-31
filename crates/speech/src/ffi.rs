//! The one place that calls C++. See `shim.cpp` for what each function promises.

use std::ffi::{CStr, CString, c_char, c_void};
use std::ptr::NonNull;
use std::sync::atomic::AtomicI32;

unsafe extern "C" {
    fn slipstream_speech_open(data: *const u8, size: usize, is_small: bool) -> *mut c_void;
    fn slipstream_speech_close(speech: *mut c_void);
    fn slipstream_speech_run(
        speech: *mut c_void,
        samples: *const f32,
        count: i32,
        language: *const c_char,
        threads: i32,
        percent: *const AtomicI32,
        stop: *const AtomicI32,
    ) -> i32;
    fn slipstream_speech_piece(
        speech: *mut c_void,
        n: i32,
        from: *mut i64,
        to: *mut i64,
        silence: *mut f32,
    ) -> *const c_char;
}

/// A loaded model. It is not `Sync`, as a run changes it.
pub struct Speech(NonNull<c_void>);

/// One word, starting with a space if the language has them.
pub struct Piece {
    pub words: String,
    /// When its first and last sound is said, in hundredths of a second. Less
    /// than 0 if that is not known.
    pub from: i64,
    pub to: i64,
    /// How likely it is that nobody spoke.
    pub silence: f32,
}

impl Speech {
    /// Give only a model that has been checked, because the C++ code trusts it.
    pub fn open(model: &[u8], is_small: bool) -> Option<Self> {
        // Everything else in here would stop the program on such a processor.
        let is_able = is_x86_feature_detected!("avx2")
            && is_x86_feature_detected!("fma")
            && is_x86_feature_detected!("f16c")
            && is_x86_feature_detected!("bmi2");
        if !is_able {
            return None;
        }
        // SAFETY: the slice is only read, during the call, and its own size is
        // given. The processor can do what the code was compiled for.
        NonNull::new(unsafe { slipstream_speech_open(model.as_ptr(), model.len(), is_small) })
            .map(Self)
    }

    /// `None` if it failed or was stopped.
    pub fn run(
        &mut self,
        samples: &[f32],
        language: &CString,
        threads: i32,
        percent: &AtomicI32,
        stop: &AtomicI32,
    ) -> Option<Vec<Piece>> {
        let count = i32::try_from(samples.len()).ok()?;
        // SAFETY: `self` is open and borrowed mutably, so nothing else uses it.
        // All pointers are valid for the call, which keeps none of them, and the
        // count is that of the samples. An `AtomicI32` has the layout of C++'s,
        // and both sides only use it atomically.
        let found = unsafe {
            slipstream_speech_run(
                self.0.as_ptr(),
                samples.as_ptr(),
                count,
                language.as_ptr(),
                threads,
                percent,
                stop,
            )
        };
        let pieces = (0..found).map(|n| {
            let (mut from, mut to, mut silence) = (0, 0, 0.0);
            // SAFETY: `n` is below the number of pieces of the last run, and
            // the three places are writable. The words end with a zero and stay
            // until the next run, before which they are copied.
            let words = unsafe {
                let words =
                    slipstream_speech_piece(self.0.as_ptr(), n, &mut from, &mut to, &mut silence);
                CStr::from_ptr(words).to_string_lossy().into_owned()
            };
            Piece {
                words,
                from,
                to,
                silence,
            }
        });
        (found >= 0).then(|| pieces.collect())
    }
}

impl Drop for Speech {
    fn drop(&mut self) {
        // SAFETY: it was opened by `open`, and is closed only once.
        unsafe { slipstream_speech_close(self.0.as_ptr()) };
    }
}
