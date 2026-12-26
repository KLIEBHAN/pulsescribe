//! Native Apple Silicon CoreML / Neural Engine (ANE) Parakeet backend via FluidAudio.
//!
//! Bridges Rust to a minimal statically linked Swift wrapper (`PulseScribeFluidBridge`) around
//! `FluidInference/FluidAudio` using `@_cdecl` C FFI. Model weights are downloaded and cached by
//! PulseScribe's own [`crate::ModelDownloader`] and [`crate::ModelCache`]; Swift only loads
//! verified `.mlmodelc` components from disk (`AsrModels.loadLocal`) with zero network access.

mod ffi {
    use std::ffi::{c_char, c_void};

    pub(super) type FluidCancelCallback = unsafe extern "C" fn(*mut c_void) -> bool;

    // SAFETY: Declares the C ABI exported by the statically linked `PulseScribeFluidBridge` Swift
    // wrapper (`swift/FluidBridge.swift`); every signature matches its `@_cdecl` definition
    // verbatim.
    #[allow(unsafe_code)]
    extern "C" {
        pub(super) fn ps_fluid_init_parakeet(
            model_dir: *const c_char,
            version_code: i32,
            err_out: *mut *mut c_char,
        ) -> *mut c_void;

        pub(super) fn ps_fluid_transcribe(
            handle: *mut c_void,
            samples: *const f32,
            sample_count: i32,
            cancel_cb: Option<FluidCancelCallback>,
            cancel_ctx: *mut c_void,
            text_out: *mut *mut c_char,
            err_out: *mut *mut c_char,
        ) -> i32;

        pub(super) fn ps_fluid_destroy(handle: *mut c_void);

        pub(super) fn ps_fluid_free_string(ptr: *mut c_char);
    }
}

use std::borrow::Cow;
use std::ffi::{c_char, c_void, CStr, CString};
use std::ptr::{self, NonNull};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use pulsescribe_core::lock_unpoisoned;

use crate::cache::InstalledModel;
use crate::catalog::{LocalEngineKind, ModelSpec};
use crate::{
    trim_leading_trailing_silence, LocalAsrEngine, LocalAsrError, LocalAsrRequest,
    LOCAL_ASR_SAMPLE_RATE,
};

/// Version code matching `ps_fluid_init_parakeet` in `FluidBridge.swift`.
const VERSION_CODE_V3: i32 = 0;
const VERSION_CODE_ULTRA: i32 = 1;

/// Return code matching `psFluidCancelled` in `FluidBridge.swift`.
const PS_FLUID_CANCELLED: i32 = -3;

/// Minimum audio buffer length required by FluidAudio 0.18.4
/// (`ASRConstants.minimumAudioDurationSeconds = 0.3`, 4 800 samples at 16 kHz).
/// Non-empty buffers shorter than this threshold fail with `ASRError.invalidAudioData`.
const COREML_MIN_SAMPLES: usize = (LOCAL_ASR_SAMPLE_RATE as usize * 3) / 10;

/// Zero-pad non-empty clips shorter than [`COREML_MIN_SAMPLES`] so FluidAudio accepts quick
/// utterances without throwing `ASRError.invalidAudioData`.
fn pad_coreml_samples(trimmed: &[f32]) -> Cow<'_, [f32]> {
    if trimmed.is_empty() || trimmed.len() >= COREML_MIN_SAMPLES {
        Cow::Borrowed(trimmed)
    } else {
        let mut padded = Vec::with_capacity(COREML_MIN_SAMPLES);
        padded.extend_from_slice(trimmed);
        padded.resize(COREML_MIN_SAMPLES, 0.0);
        Cow::Owned(padded)
    }
}

// SAFETY: Invoked synchronously by Swift (`FluidBridge.swift`) during `ps_fluid_transcribe` with
// `user_data` pointing to the caller's live `AtomicBool` cancel flag (or null).
#[allow(unsafe_code)]
unsafe extern "C" fn fluid_cancel_cb(user_data: *mut c_void) -> bool {
    if user_data.is_null() {
        return false;
    }
    // SAFETY: `user_data` points to `request.cancel_flag` (`AtomicBool`), which remains alive at
    // a fixed address for the entire synchronous duration of `ps_fluid_transcribe`, and Swift only
    // invokes this callback synchronously on the calling thread before returning.
    unsafe { (*(user_data as *const AtomicBool)).load(Ordering::Acquire) }
}

/// Owned opaque pointer to `FluidParakeetBox` on the Swift side.
struct FluidHandle(NonNull<c_void>);

// SAFETY: `FluidParakeetBox` is `@unchecked Sendable` and every call into `ps_fluid_transcribe`
// is serialized by `CoreMlParakeetEngine`'s `Mutex`, while `ps_fluid_destroy` runs only on Drop.
#[allow(unsafe_code)]
unsafe impl Send for FluidHandle {}

impl Drop for FluidHandle {
    fn drop(&mut self) {
        // SAFETY: `self.0` is an owned non-null `FluidParakeetBox` pointer returned by
        // `ps_fluid_init_parakeet` and is never accessed again after `Drop`.
        #[allow(unsafe_code)]
        unsafe {
            ffi::ps_fluid_destroy(self.0.as_ptr());
        }
    }
}

fn take_bridge_string(ptr: *mut c_char) -> Option<String> {
    if ptr.is_null() {
        return None;
    }
    // SAFETY: `ptr` is a non-null heap-allocated NUL-terminated C string returned by
    // `PulseScribeFluidBridge` (`strdup`), readable until freed with `ps_fluid_free_string`.
    #[allow(unsafe_code)]
    let text = unsafe { CStr::from_ptr(ptr) }
        .to_string_lossy()
        .into_owned();
    // SAFETY: `ptr` was allocated by `PulseScribeFluidBridge`, has not been freed yet, and is
    // not dereferenced after this call.
    #[allow(unsafe_code)]
    unsafe {
        ffi::ps_fluid_free_string(ptr);
    }
    Some(text)
}

/// CoreML / Apple Neural Engine Parakeet TDT offline engine (`parakeet-ultra` and `parakeet-v3`).
pub struct CoreMlParakeetEngine {
    model_id: String,
    handle: Mutex<FluidHandle>,
}

impl CoreMlParakeetEngine {
    /// Load compiled CoreML `.mlmodelc` weights for `spec` from `installed.dir` onto the ANE.
    pub fn load(spec: &ModelSpec, installed: &InstalledModel) -> Result<Self, LocalAsrError> {
        if spec.engine != LocalEngineKind::CoreMlParakeet {
            return Err(LocalAsrError::InvalidModel(format!(
                "model '{}' is not a CoreML Parakeet model (engine: {})",
                spec.id,
                spec.engine.as_str()
            )));
        }

        let version_code = match spec.id {
            "parakeet-ultra" => VERSION_CODE_ULTRA,
            "parakeet-v3" => VERSION_CODE_V3,
            other => {
                return Err(LocalAsrError::InvalidModel(format!(
                    "unsupported CoreML Parakeet model id '{other}'"
                )));
            }
        };

        let dir_str = installed.dir.to_str().ok_or_else(|| {
            LocalAsrError::InvalidModel(format!(
                "model directory path '{}' is not valid UTF-8",
                installed.dir.display()
            ))
        })?;
        let dir_c = CString::new(dir_str).map_err(|_| {
            LocalAsrError::InvalidModel("model directory path contains an interior NUL byte".into())
        })?;

        let mut err_ptr: *mut c_char = ptr::null_mut();
        // SAFETY: `dir_c` is a valid NUL-terminated UTF-8 path alive for this call, and `err_ptr`
        // is a valid out-pointer optionally populated by `ps_fluid_init_parakeet`.
        #[allow(unsafe_code)]
        let raw_handle =
            unsafe { ffi::ps_fluid_init_parakeet(dir_c.as_ptr(), version_code, &mut err_ptr) };
        let err_msg = take_bridge_string(err_ptr);

        let handle = NonNull::new(raw_handle).ok_or_else(|| {
            LocalAsrError::Inference(
                err_msg
                    .unwrap_or_else(|| format!("failed to initialize CoreML model '{}'", spec.id)),
            )
        })?;

        tracing::info!(
            model = spec.id,
            dir = %installed.dir.display(),
            "loaded FluidAudio CoreML/ANE Parakeet engine"
        );

        Ok(Self {
            model_id: spec.id.to_owned(),
            handle: Mutex::new(FluidHandle(handle)),
        })
    }
}

impl LocalAsrEngine for CoreMlParakeetEngine {
    fn model_id(&self) -> &str {
        &self.model_id
    }

    fn backend_name(&self) -> &'static str {
        "fluidaudio-coreml"
    }

    fn transcribe(&self, request: &LocalAsrRequest) -> Result<String, LocalAsrError> {
        if request.cancel_flag.load(Ordering::Acquire) {
            return Err(LocalAsrError::Cancelled);
        }
        if request.samples_16k.is_empty() {
            return Ok(String::new());
        }

        let trimmed = trim_leading_trailing_silence(&request.samples_16k, LOCAL_ASR_SAMPLE_RATE);
        if trimmed.is_empty() {
            return Ok(String::new());
        }

        let samples = pad_coreml_samples(trimmed);
        let sample_count = i32::try_from(samples.len()).map_err(|_| {
            LocalAsrError::Inference("audio buffer exceeds maximum CoreML sample count".to_owned())
        })?;

        let guard = lock_unpoisoned(&self.handle);
        if request.cancel_flag.load(Ordering::Acquire) {
            return Err(LocalAsrError::Cancelled);
        }

        let mut text_ptr: *mut c_char = ptr::null_mut();
        let mut err_ptr: *mut c_char = ptr::null_mut();
        let cancel_ctx = std::ptr::from_ref(request.cancel_flag.as_ref()) as *mut c_void;
        // SAFETY: `guard.0` is a valid live handle serialized by `self.handle`, `samples` points
        // to `sample_count` readable `f32` samples, `cancel_ctx` points to `request.cancel_flag`
        // which outlives this synchronous call, and `text_ptr`/`err_ptr` are valid out-pointers.
        #[allow(unsafe_code)]
        let rc = unsafe {
            ffi::ps_fluid_transcribe(
                guard.0.as_ptr(),
                samples.as_ptr(),
                sample_count,
                Some(fluid_cancel_cb),
                cancel_ctx,
                &mut text_ptr,
                &mut err_ptr,
            )
        };
        let text = take_bridge_string(text_ptr);
        let err_msg = take_bridge_string(err_ptr);

        if rc == PS_FLUID_CANCELLED || request.cancel_flag.load(Ordering::Acquire) {
            return Err(LocalAsrError::Cancelled);
        }
        if rc != 0 {
            return Err(LocalAsrError::Inference(err_msg.unwrap_or_else(|| {
                format!("FluidAudio transcribe failed (code {rc})")
            })));
        }

        Ok(text.unwrap_or_default().trim().to_owned())
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::cache::ModelInstallSource;
    use crate::catalog::resolve_model_spec;

    #[test]
    fn load_rejects_missing_directory_cleanly_without_panicking() {
        let spec = resolve_model_spec(Some("parakeet-ultra")).unwrap();
        let installed = InstalledModel {
            model_id: spec.id.to_owned(),
            dir: PathBuf::from("/nonexistent/pulsescribe-coreml-test-dir"),
            source: ModelInstallSource::PulseScribeCache,
            total_bytes: 0,
        };
        let err = match CoreMlParakeetEngine::load(spec, &installed) {
            Ok(_) => panic!("expected load to fail for missing CoreML model dir"),
            Err(err) => err,
        };
        assert!(
            matches!(err, LocalAsrError::Inference(_)),
            "expected Inference error, got {err:?}"
        );
    }

    #[test]
    fn pad_coreml_samples_handles_empty_short_exact_and_longer_clips() {
        assert_eq!(COREML_MIN_SAMPLES, 4_800);

        // Empty slice stays borrowed and empty.
        let empty = pad_coreml_samples(&[]);
        assert!(matches!(empty, Cow::Borrowed(_)));
        assert!(empty.is_empty());

        // Short non-empty slice preserves prefix and zero-pads to 4 800 samples.
        let short = [0.25_f32, -0.5, 0.75, 0.125];
        let padded = pad_coreml_samples(&short);
        assert!(matches!(padded, Cow::Owned(_)));
        assert_eq!(padded.len(), COREML_MIN_SAMPLES);
        assert_eq!(&padded[..short.len()], &short);
        assert!(padded[short.len()..].iter().all(|&s| s == 0.0));

        // Exact threshold slice is borrowed without allocation.
        let exact = vec![0.1_f32; COREML_MIN_SAMPLES];
        let exact_out = pad_coreml_samples(&exact);
        assert!(matches!(exact_out, Cow::Borrowed(_)));
        assert_eq!(exact_out.as_ptr(), exact.as_ptr());
        assert_eq!(exact_out.len(), COREML_MIN_SAMPLES);

        // Longer slice is borrowed without allocation.
        let longer = vec![0.2_f32; COREML_MIN_SAMPLES + 320];
        let longer_out = pad_coreml_samples(&longer);
        assert!(matches!(longer_out, Cow::Borrowed(_)));
        assert_eq!(longer_out.as_ptr(), longer.as_ptr());
        assert_eq!(longer_out.len(), longer.len());
    }
}
