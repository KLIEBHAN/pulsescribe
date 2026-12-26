//! Isolated dynamic FFI bindings to `sherpa-onnx` C-API (`2.0.x`) via `libloading`.
//!
//! Confines all `sherpa-onnx` C-API and macOS `sysctlbyname` `unsafe` FFI calls to this module.
//! All C structs mirror `k2-fsa/sherpa-onnx` `2.0.x` `sherpa-onnx/c-api/c-api.h` verbatim, and
//! [`SherpaApi::load`] verifies `SherpaOnnxGetVersionStr()` before invoking any recognizer entry
//! point so an incompatible shared library never receives a misaligned struct layout.

use std::collections::HashMap;
use std::ffi::{c_char, c_float, c_void, CStr, CString};
use std::path::{Path, PathBuf};
#[cfg(target_os = "macos")]
use std::ptr;
use std::sync::{Arc, Mutex, OnceLock};

use libloading::{Library, Symbol};
use pulsescribe_core::lock_unpoisoned;

use crate::LocalAsrError;

/// Required `SherpaOnnxGetVersionStr()` prefix verified before calling C-API recognizer constructors.
pub const SHERPA_SUPPORTED_ABI_PREFIX: &str = "2.0.";

#[repr(C)]
pub(crate) struct SherpaOnnxOfflineRecognizer {
    _private: [u8; 0],
}

#[repr(C)]
pub(crate) struct SherpaOnnxOfflineStream {
    _private: [u8; 0],
}

#[repr(C)]
pub(crate) struct SherpaOnnxOnlineRecognizer {
    _private: [u8; 0],
}

#[repr(C)]
pub(crate) struct SherpaOnnxOnlineStream {
    _private: [u8; 0],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct SherpaOnnxFeatureConfig {
    pub sample_rate: i32,
    pub feature_dim: i32,
}

impl Default for SherpaOnnxFeatureConfig {
    fn default() -> Self {
        Self {
            sample_rate: 16_000,
            feature_dim: 80,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct SherpaOnnxOfflineTransducerModelConfig {
    pub encoder: *const c_char,
    pub decoder: *const c_char,
    pub joiner: *const c_char,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct SherpaOnnxOfflineSingleModelConfig {
    pub model: *const c_char,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct SherpaOnnxOfflineWhisperModelConfig {
    pub encoder: *const c_char,
    pub decoder: *const c_char,
    pub language: *const c_char,
    pub task: *const c_char,
    pub tail_paddings: i32,
    pub enable_token_timestamps: i32,
    pub enable_segment_timestamps: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct SherpaOnnxOfflineSenseVoiceModelConfig {
    pub model: *const c_char,
    pub language: *const c_char,
    pub use_itn: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct SherpaOnnxOfflineMoonshineModelConfig {
    pub preprocessor: *const c_char,
    pub encoder: *const c_char,
    pub uncached_decoder: *const c_char,
    pub cached_decoder: *const c_char,
    pub merged_decoder: *const c_char,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct SherpaOnnxOfflineFireRedAsrModelConfig {
    pub encoder: *const c_char,
    pub decoder: *const c_char,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct SherpaOnnxOfflineCanaryModelConfig {
    pub encoder: *const c_char,
    pub decoder: *const c_char,
    pub src_lang: *const c_char,
    pub tgt_lang: *const c_char,
    pub use_pnc: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct SherpaOnnxOfflineFunASRNanoModelConfig {
    pub encoder_adaptor: *const c_char,
    pub llm: *const c_char,
    pub embedding: *const c_char,
    pub tokenizer: *const c_char,
    pub system_prompt: *const c_char,
    pub user_prompt: *const c_char,
    pub max_new_tokens: i32,
    pub temperature: c_float,
    pub top_p: c_float,
    pub seed: i32,
    pub language: *const c_char,
    pub itn: i32,
    pub hotwords: *const c_char,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct SherpaOnnxOfflineQwen3ASRModelConfig {
    pub conv_frontend: *const c_char,
    pub encoder: *const c_char,
    pub decoder: *const c_char,
    pub tokenizer: *const c_char,
    pub max_total_len: i32,
    pub max_new_tokens: i32,
    pub temperature: c_float,
    pub top_p: c_float,
    pub seed: i32,
    pub hotwords: *const c_char,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct SherpaOnnxOfflineCohereTranscribeModelConfig {
    pub encoder: *const c_char,
    pub decoder: *const c_char,
    pub language: *const c_char,
    pub use_punct: i32,
    pub use_itn: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct SherpaOnnxOfflineModelConfig {
    pub transducer: SherpaOnnxOfflineTransducerModelConfig,
    pub paraformer: SherpaOnnxOfflineSingleModelConfig,
    pub nemo_ctc: SherpaOnnxOfflineSingleModelConfig,
    pub whisper: SherpaOnnxOfflineWhisperModelConfig,
    pub tdnn: SherpaOnnxOfflineSingleModelConfig,
    pub tokens: *const c_char,
    pub num_threads: i32,
    pub debug: i32,
    pub provider: *const c_char,
    pub model_type: *const c_char,
    pub modeling_unit: *const c_char,
    pub bpe_vocab: *const c_char,
    pub telespeech_ctc: *const c_char,
    pub sense_voice: SherpaOnnxOfflineSenseVoiceModelConfig,
    pub moonshine: SherpaOnnxOfflineMoonshineModelConfig,
    pub fire_red_asr: SherpaOnnxOfflineFireRedAsrModelConfig,
    pub dolphin: SherpaOnnxOfflineSingleModelConfig,
    pub zipformer_ctc: SherpaOnnxOfflineSingleModelConfig,
    pub canary: SherpaOnnxOfflineCanaryModelConfig,
    pub wenet_ctc: SherpaOnnxOfflineSingleModelConfig,
    pub omnilingual: SherpaOnnxOfflineSingleModelConfig,
    pub medasr: SherpaOnnxOfflineSingleModelConfig,
    pub funasr_nano: SherpaOnnxOfflineFunASRNanoModelConfig,
    pub fire_red_asr_ctc: SherpaOnnxOfflineSingleModelConfig,
    pub qwen3_asr: SherpaOnnxOfflineQwen3ASRModelConfig,
    pub cohere_transcribe: SherpaOnnxOfflineCohereTranscribeModelConfig,
}

impl Default for SherpaOnnxOfflineModelConfig {
    fn default() -> Self {
        // SAFETY: `SherpaOnnxOfflineModelConfig` is a `#[repr(C)]` POD struct containing only
        // raw pointers, `i32`, `c_float`, and nested `#[repr(C)]` POD structs where all-zero
        // bytes are valid (`null` pointers and `0`/`0.0` scalars).
        #[allow(unsafe_code)]
        let mut cfg: Self = unsafe { std::mem::zeroed() };
        cfg.num_threads = 4;
        cfg
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct SherpaOnnxOfflineLMConfig {
    pub model: *const c_char,
    pub scale: c_float,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct SherpaOnnxHomophoneReplacerConfig {
    pub dict_dir: *const c_char,
    pub lexicon: *const c_char,
    pub rule_fsts: *const c_char,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct SherpaOnnxCtcFstDecoderConfig {
    pub graph: *const c_char,
    pub max_active: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct SherpaOnnxOfflineRecognizerConfig {
    pub feat_config: SherpaOnnxFeatureConfig,
    pub model_config: SherpaOnnxOfflineModelConfig,
    pub lm_config: SherpaOnnxOfflineLMConfig,
    pub decoding_method: *const c_char,
    pub max_active_paths: i32,
    pub hotwords_file: *const c_char,
    pub hotwords_score: c_float,
    pub rule_fsts: *const c_char,
    pub rule_fars: *const c_char,
    pub blank_penalty: c_float,
    pub hr: SherpaOnnxHomophoneReplacerConfig,
    pub ctc_fst_decoder_config: SherpaOnnxCtcFstDecoderConfig,
}

impl Default for SherpaOnnxOfflineRecognizerConfig {
    fn default() -> Self {
        // SAFETY: `SherpaOnnxOfflineRecognizerConfig` is a `#[repr(C)]` POD struct containing only
        // raw pointers, `i32`, `c_float`, and nested `#[repr(C)]` POD structs where all-zero
        // bytes are valid (`null` pointers and `0`/`0.0` scalars).
        #[allow(unsafe_code)]
        let mut cfg: Self = unsafe { std::mem::zeroed() };
        cfg.feat_config = SherpaOnnxFeatureConfig::default();
        cfg.model_config = SherpaOnnxOfflineModelConfig::default();
        cfg.max_active_paths = 4;
        cfg.hotwords_score = 1.5;
        cfg
    }
}

#[repr(C)]
pub(crate) struct SherpaOnnxOfflineRecognizerResult {
    pub text: *const c_char,
    pub timestamps: *mut c_float,
    pub count: i32,
    pub tokens: *const c_char,
    pub tokens_arr: *const *const c_char,
    pub json: *const c_char,
    pub lang: *const c_char,
    pub emotion: *const c_char,
    pub event: *const c_char,
    pub durations: *mut c_float,
    pub ys_log_probs: *mut c_float,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct SherpaOnnxOnlineTransducerModelConfig {
    pub encoder: *const c_char,
    pub decoder: *const c_char,
    pub joiner: *const c_char,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct SherpaOnnxOnlineParaformerModelConfig {
    pub encoder: *const c_char,
    pub decoder: *const c_char,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct SherpaOnnxOnlineModelConfig {
    pub transducer: SherpaOnnxOnlineTransducerModelConfig,
    pub paraformer: SherpaOnnxOnlineParaformerModelConfig,
    pub zipformer2_ctc: SherpaOnnxOfflineSingleModelConfig,
    pub tokens: *const c_char,
    pub num_threads: i32,
    pub provider: *const c_char,
    pub debug: i32,
    pub model_type: *const c_char,
    pub modeling_unit: *const c_char,
    pub bpe_vocab: *const c_char,
    pub tokens_buf: *const c_char,
    pub tokens_buf_size: i32,
    pub nemo_ctc: SherpaOnnxOfflineSingleModelConfig,
    pub t_one_ctc: SherpaOnnxOfflineSingleModelConfig,
}

impl Default for SherpaOnnxOnlineModelConfig {
    fn default() -> Self {
        // SAFETY: `SherpaOnnxOnlineModelConfig` is a `#[repr(C)]` POD struct containing only
        // raw pointers, `i32`, and nested `#[repr(C)]` POD structs where all-zero bytes are
        // valid (`null` pointers and `0` scalars).
        #[allow(unsafe_code)]
        let mut cfg: Self = unsafe { std::mem::zeroed() };
        cfg.num_threads = 2;
        cfg
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct SherpaOnnxOnlineRecognizerConfig {
    pub feat_config: SherpaOnnxFeatureConfig,
    pub model_config: SherpaOnnxOnlineModelConfig,
    pub decoding_method: *const c_char,
    pub max_active_paths: i32,
    pub enable_endpoint: i32,
    pub rule1_min_trailing_silence: c_float,
    pub rule2_min_trailing_silence: c_float,
    pub rule3_min_utterance_length: c_float,
    pub hotwords_file: *const c_char,
    pub hotwords_score: c_float,
    pub ctc_fst_decoder_config: SherpaOnnxCtcFstDecoderConfig,
    pub rule_fsts: *const c_char,
    pub rule_fars: *const c_char,
    pub blank_penalty: c_float,
    pub hotwords_buf: *const c_char,
    pub hotwords_buf_size: i32,
    pub hr: SherpaOnnxHomophoneReplacerConfig,
}

impl Default for SherpaOnnxOnlineRecognizerConfig {
    fn default() -> Self {
        // SAFETY: `SherpaOnnxOnlineRecognizerConfig` is a `#[repr(C)]` POD struct containing only
        // raw pointers, `i32`, `c_float`, and nested `#[repr(C)]` POD structs where all-zero
        // bytes are valid (`null` pointers and `0`/`0.0` scalars).
        #[allow(unsafe_code)]
        let mut cfg: Self = unsafe { std::mem::zeroed() };
        cfg.feat_config = SherpaOnnxFeatureConfig::default();
        cfg.model_config = SherpaOnnxOnlineModelConfig::default();
        cfg.max_active_paths = 4;
        cfg.rule1_min_trailing_silence = 2.4;
        cfg.rule2_min_trailing_silence = 1.2;
        cfg.rule3_min_utterance_length = 20.0;
        cfg.hotwords_score = 1.5;
        cfg
    }
}

#[repr(C)]
pub(crate) struct SherpaOnnxOnlineRecognizerResult {
    pub text: *const c_char,
    pub tokens: *const c_char,
    pub tokens_arr: *const *const c_char,
    pub timestamps: *mut c_float,
    pub count: i32,
    pub json: *const c_char,
}

type FnGetVersionStr = unsafe extern "C" fn() -> *const c_char;
type FnCreateOfflineRecognizer = unsafe extern "C" fn(
    *const SherpaOnnxOfflineRecognizerConfig,
) -> *const SherpaOnnxOfflineRecognizer;
type FnDestroyOfflineRecognizer = unsafe extern "C" fn(*const SherpaOnnxOfflineRecognizer);
type FnCreateOfflineStream =
    unsafe extern "C" fn(*const SherpaOnnxOfflineRecognizer) -> *const SherpaOnnxOfflineStream;
type FnDestroyOfflineStream = unsafe extern "C" fn(*const SherpaOnnxOfflineStream);
type FnOfflineStreamSetOption =
    unsafe extern "C" fn(*const SherpaOnnxOfflineStream, *const c_char, *const c_char);
type FnAcceptWaveformOffline =
    unsafe extern "C" fn(*const SherpaOnnxOfflineStream, i32, *const c_float, i32);
type FnDecodeOfflineStream =
    unsafe extern "C" fn(*const SherpaOnnxOfflineRecognizer, *const SherpaOnnxOfflineStream);
type FnGetOfflineStreamResult = unsafe extern "C" fn(
    *const SherpaOnnxOfflineStream,
) -> *const SherpaOnnxOfflineRecognizerResult;
type FnDestroyOfflineRecognizerResult =
    unsafe extern "C" fn(*const SherpaOnnxOfflineRecognizerResult);

type FnCreateOnlineRecognizer = unsafe extern "C" fn(
    *const SherpaOnnxOnlineRecognizerConfig,
) -> *const SherpaOnnxOnlineRecognizer;
type FnDestroyOnlineRecognizer = unsafe extern "C" fn(*const SherpaOnnxOnlineRecognizer);
type FnCreateOnlineStream =
    unsafe extern "C" fn(*const SherpaOnnxOnlineRecognizer) -> *const SherpaOnnxOnlineStream;
type FnDestroyOnlineStream = unsafe extern "C" fn(*const SherpaOnnxOnlineStream);
type FnOnlineStreamSetOption =
    unsafe extern "C" fn(*const SherpaOnnxOnlineStream, *const c_char, *const c_char);
type FnOnlineStreamAcceptWaveform =
    unsafe extern "C" fn(*const SherpaOnnxOnlineStream, i32, *const c_float, i32);
type FnIsOnlineStreamReady =
    unsafe extern "C" fn(*const SherpaOnnxOnlineRecognizer, *const SherpaOnnxOnlineStream) -> i32;
type FnDecodeOnlineStream =
    unsafe extern "C" fn(*const SherpaOnnxOnlineRecognizer, *const SherpaOnnxOnlineStream);
type FnGetOnlineStreamResult = unsafe extern "C" fn(
    *const SherpaOnnxOnlineRecognizer,
    *const SherpaOnnxOnlineStream,
) -> *const SherpaOnnxOnlineRecognizerResult;
type FnDestroyOnlineRecognizerResult =
    unsafe extern "C" fn(*const SherpaOnnxOnlineRecognizerResult);

/// Dynamically loaded `sherpa-onnx` C-API function table bound to the lifetime of `_lib`.
pub(crate) struct SherpaApi {
    _lib: Library,
    version: String,
    create_offline_recognizer: FnCreateOfflineRecognizer,
    destroy_offline_recognizer: FnDestroyOfflineRecognizer,
    create_offline_stream: FnCreateOfflineStream,
    destroy_offline_stream: FnDestroyOfflineStream,
    offline_stream_set_option: Option<FnOfflineStreamSetOption>,
    accept_waveform_offline: FnAcceptWaveformOffline,
    decode_offline_stream: FnDecodeOfflineStream,
    get_offline_stream_result: FnGetOfflineStreamResult,
    destroy_offline_recognizer_result: FnDestroyOfflineRecognizerResult,
    create_online_recognizer: FnCreateOnlineRecognizer,
    destroy_online_recognizer: FnDestroyOnlineRecognizer,
    create_online_stream: FnCreateOnlineStream,
    destroy_online_stream: FnDestroyOnlineStream,
    online_stream_set_option: Option<FnOnlineStreamSetOption>,
    online_stream_accept_waveform: FnOnlineStreamAcceptWaveform,
    is_online_stream_ready: FnIsOnlineStreamReady,
    decode_online_stream: FnDecodeOnlineStream,
    get_online_stream_result: FnGetOnlineStreamResult,
    destroy_online_recognizer_result: FnDestroyOnlineRecognizerResult,
}

// SAFETY: Caller must ensure `T` matches the exact C ABI of `name` in `lib` and that the returned
// function pointer is never invoked after `lib` is dropped.
#[allow(unsafe_code)]
unsafe fn load_sym<T: Copy>(lib: &Library, name: &[u8]) -> Result<T, LocalAsrError> {
    // SAFETY: Delegated to the caller's contract on `load_sym`.
    let sym: Symbol<'_, T> = unsafe { lib.get(name) }.map_err(|err| {
        LocalAsrError::MissingRuntime(format!(
            "missing sherpa-onnx C-API symbol '{}': {err}",
            String::from_utf8_lossy(name).trim_end_matches('\0')
        ))
    })?;
    Ok(*sym)
}

pub(crate) fn is_supported_abi_version(version: &str) -> bool {
    version.trim().starts_with(SHERPA_SUPPORTED_ABI_PREFIX)
}

// SAFETY: Loading a dynamic library executes OS library initializers (`DllMain`); caller must
// ensure `lib_path` points to a trusted `sherpa-onnx` shared library.
#[cfg(windows)]
#[allow(unsafe_code)]
unsafe fn open_library(lib_path: &Path) -> Result<Library, libloading::Error> {
    use libloading::os::windows::{
        Library as WinLibrary, LOAD_LIBRARY_SEARCH_DEFAULT_DIRS, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR,
    };
    // Search sibling DLLs (e.g. `onnxruntime.dll` next to `sherpa-onnx-c-api.dll` in
    // `~/.pulsescribe/libs` or `PULSESCRIBE_SHERPA_LIB_DIR`) without enabling unsafe CWD lookup.
    if lib_path.components().count() > 1 {
        let resolved = if lib_path.is_absolute() {
            std::borrow::Cow::Borrowed(lib_path)
        } else {
            match std::path::absolute(lib_path) {
                Ok(abs) => std::borrow::Cow::Owned(abs),
                Err(_) => std::borrow::Cow::Borrowed(lib_path),
            }
        };
        if resolved.is_absolute() {
            // SAFETY: Delegated to the caller's contract on `open_library`.
            return unsafe {
                WinLibrary::load_with_flags(
                    resolved.as_ref(),
                    LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS,
                )
            }
            .map(Library::from);
        }
    }
    // SAFETY: Delegated to the caller's contract on `open_library`.
    unsafe { Library::new(lib_path) }
}

// SAFETY: Loading a dynamic library executes OS library initializers; caller must ensure
// `lib_path` points to a trusted `sherpa-onnx` shared library.
#[cfg(not(windows))]
#[allow(unsafe_code)]
unsafe fn open_library(lib_path: &Path) -> Result<Library, libloading::Error> {
    // SAFETY: Delegated to the caller's contract on `open_library`.
    unsafe { Library::new(lib_path) }
}

/// Process-lifetime cache of verified `sherpa-onnx` C-API libraries keyed by canonical path so
/// model switches and unloads never invoke `FreeLibrary`/`dlclose` on `sherpa-onnx-c-api` or
/// `onnxruntime`.
static SHERPA_API_CACHE: OnceLock<Mutex<HashMap<PathBuf, Arc<SherpaApi>>>> = OnceLock::new();

fn sherpa_api_cache() -> &'static Mutex<HashMap<PathBuf, Arc<SherpaApi>>> {
    SHERPA_API_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn sherpa_cache_key(lib_path: &Path) -> PathBuf {
    std::fs::canonicalize(lib_path).unwrap_or_else(|_| lib_path.to_path_buf())
}

impl SherpaApi {
    /// Load `libsherpa-onnx-c-api` from `lib_path` and verify its C-API ABI version (`2.0.x`).
    ///
    /// Successfully verified libraries are retained for the process lifetime so dynamic unload
    /// (`FreeLibrary`/`dlclose`) cannot deadlock or corrupt reload state. Failed loads are never
    /// cached.
    pub(crate) fn load(lib_path: &Path) -> Result<Arc<Self>, LocalAsrError> {
        let key = sherpa_cache_key(lib_path);
        let mut cache = lock_unpoisoned(sherpa_api_cache());
        if let Some(existing) = cache.get(&key) {
            return Ok(Arc::clone(existing));
        }

        let loaded = Self::load_uncached(lib_path)?;
        cache.insert(key, Arc::clone(&loaded));
        Ok(loaded)
    }

    fn load_uncached(lib_path: &Path) -> Result<Arc<Self>, LocalAsrError> {
        // SAFETY: `lib_path` comes from PulseScribe's configured/bundled library search paths;
        // `SherpaOnnxGetVersionStr()` is checked below before calling any struct-taking symbol.
        #[allow(unsafe_code)]
        let lib = unsafe { open_library(lib_path) }.map_err(|err| {
            LocalAsrError::MissingRuntime(format!(
                "failed to load sherpa-onnx library '{}': {err}",
                lib_path.display()
            ))
        })?;

        // SAFETY: `SherpaOnnxGetVersionStr` has signature `extern "C" fn() -> *const c_char` and
        // returns a static NUL-terminated string (or null) while `lib` remains loaded.
        #[allow(unsafe_code)]
        let version = unsafe {
            let get_ver: FnGetVersionStr = load_sym(&lib, b"SherpaOnnxGetVersionStr\0")?;
            let raw = get_ver();
            if raw.is_null() {
                String::new()
            } else {
                CStr::from_ptr(raw).to_string_lossy().into_owned()
            }
        };

        if !is_supported_abi_version(&version) {
            return Err(LocalAsrError::MissingRuntime(format!(
                "unsupported sherpa-onnx C-API version '{version}' (expected '{SHERPA_SUPPORTED_ABI_PREFIX}x')"
            )));
        }

        // SAFETY: `version` matched `2.0.x`, whose `c-api.h` defines each symbol below with the
        // exact `Fn*` signature; `lib` is moved into `Self._lib` so every function pointer stays
        // valid for the entire lifetime of `Self`.
        #[allow(unsafe_code)]
        let api = unsafe {
            Self {
                create_offline_recognizer: load_sym(&lib, b"SherpaOnnxCreateOfflineRecognizer\0")?,
                destroy_offline_recognizer: load_sym(
                    &lib,
                    b"SherpaOnnxDestroyOfflineRecognizer\0",
                )?,
                create_offline_stream: load_sym(&lib, b"SherpaOnnxCreateOfflineStream\0")?,
                destroy_offline_stream: load_sym(&lib, b"SherpaOnnxDestroyOfflineStream\0")?,
                offline_stream_set_option: load_sym(&lib, b"SherpaOnnxOfflineStreamSetOption\0")
                    .ok(),
                accept_waveform_offline: load_sym(&lib, b"SherpaOnnxAcceptWaveformOffline\0")?,
                decode_offline_stream: load_sym(&lib, b"SherpaOnnxDecodeOfflineStream\0")?,
                get_offline_stream_result: load_sym(&lib, b"SherpaOnnxGetOfflineStreamResult\0")?,
                destroy_offline_recognizer_result: load_sym(
                    &lib,
                    b"SherpaOnnxDestroyOfflineRecognizerResult\0",
                )?,
                create_online_recognizer: load_sym(&lib, b"SherpaOnnxCreateOnlineRecognizer\0")?,
                destroy_online_recognizer: load_sym(&lib, b"SherpaOnnxDestroyOnlineRecognizer\0")?,
                create_online_stream: load_sym(&lib, b"SherpaOnnxCreateOnlineStream\0")?,
                destroy_online_stream: load_sym(&lib, b"SherpaOnnxDestroyOnlineStream\0")?,
                online_stream_set_option: load_sym(&lib, b"SherpaOnnxOnlineStreamSetOption\0").ok(),
                online_stream_accept_waveform: load_sym(
                    &lib,
                    b"SherpaOnnxOnlineStreamAcceptWaveform\0",
                )?,
                is_online_stream_ready: load_sym(&lib, b"SherpaOnnxIsOnlineStreamReady\0")?,
                decode_online_stream: load_sym(&lib, b"SherpaOnnxDecodeOnlineStream\0")?,
                get_online_stream_result: load_sym(&lib, b"SherpaOnnxGetOnlineStreamResult\0")?,
                destroy_online_recognizer_result: load_sym(
                    &lib,
                    b"SherpaOnnxDestroyOnlineRecognizerResult\0",
                )?,
                version,
                _lib: lib,
            }
        };

        Ok(Arc::new(api))
    }

    pub(crate) fn version(&self) -> &str {
        &self.version
    }

    pub(crate) fn has_offline_stream_set_option(&self) -> bool {
        self.offline_stream_set_option.is_some()
    }

    pub(crate) fn create_offline_recognizer(
        self: &Arc<Self>,
        cfg: &SherpaOnnxOfflineRecognizerConfig,
    ) -> Result<OfflineRecognizerHandle, LocalAsrError> {
        // SAFETY: `cfg` mirrors `sherpa-onnx` 2.0.x `SherpaOnnxOfflineRecognizerConfig` and every
        // non-null string pointer inside `cfg` remains alive for the duration of this call.
        #[allow(unsafe_code)]
        let ptr = unsafe { (self.create_offline_recognizer)(cfg) };
        if ptr.is_null() {
            return Err(LocalAsrError::Inference(
                "SherpaOnnxCreateOfflineRecognizer returned null".to_owned(),
            ));
        }
        Ok(OfflineRecognizerHandle {
            raw: ptr as *mut c_void,
            api: Arc::clone(self),
        })
    }

    pub(crate) fn create_online_recognizer(
        self: &Arc<Self>,
        cfg: &SherpaOnnxOnlineRecognizerConfig,
    ) -> Result<OnlineRecognizerHandle, LocalAsrError> {
        // SAFETY: `cfg` mirrors `sherpa-onnx` 2.0.x `SherpaOnnxOnlineRecognizerConfig` and every
        // non-null string pointer inside `cfg` remains alive for the duration of this call.
        #[allow(unsafe_code)]
        let ptr = unsafe { (self.create_online_recognizer)(cfg) };
        if ptr.is_null() {
            return Err(LocalAsrError::Inference(
                "SherpaOnnxCreateOnlineRecognizer returned null".to_owned(),
            ));
        }
        Ok(OnlineRecognizerHandle {
            raw: ptr as *mut c_void,
            api: Arc::clone(self),
        })
    }
}

/// Safe RAII wrapper over `SherpaOnnxOfflineRecognizer` keeping `SherpaApi` alive.
pub(crate) struct OfflineRecognizerHandle {
    raw: *mut c_void,
    api: Arc<SherpaApi>,
}

// SAFETY: `OfflineRecognizerHandle` exclusively owns its `SherpaOnnxOfflineRecognizer` pointer and
// `Arc<SherpaApi>`, so ownership can be moved across threads; `SherpaOfflineEngine` serializes all
// decode calls behind a `Mutex` (this handle is intentionally `!Sync`).
#[allow(unsafe_code)]
unsafe impl Send for OfflineRecognizerHandle {}

impl OfflineRecognizerHandle {
    pub(crate) fn transcribe(
        &self,
        sample_rate: i32,
        samples: &[f32],
        options: &[(&str, &str)],
    ) -> Result<String, LocalAsrError> {
        let n = i32::try_from(samples.len()).map_err(|_| {
            LocalAsrError::Inference("audio buffer exceeds i32 sample limit".to_owned())
        })?;
        let recognizer = self.raw as *const SherpaOnnxOfflineRecognizer;
        // SAFETY: `recognizer` is a live non-null `SherpaOnnxOfflineRecognizer` owned by `self`.
        #[allow(unsafe_code)]
        let stream = unsafe { (self.api.create_offline_stream)(recognizer) };
        if stream.is_null() {
            return Err(LocalAsrError::Inference(
                "SherpaOnnxCreateOfflineStream returned null".to_owned(),
            ));
        }
        let _stream_guard = OfflineStreamGuard {
            raw: stream,
            api: &self.api,
        };

        if !options.is_empty() {
            let set_opt = self.api.offline_stream_set_option.ok_or_else(|| {
                LocalAsrError::MissingRuntime(
                    "sherpa-onnx library missing SherpaOnnxOfflineStreamSetOption".to_owned(),
                )
            })?;
            for &(key, value) in options {
                if let (Ok(k), Ok(v)) = (CString::new(key), CString::new(value)) {
                    // SAFETY: `stream` is live and owned by `_stream_guard`; `k` and `v` are valid
                    // NUL-terminated C strings alive for the duration of this call.
                    #[allow(unsafe_code)]
                    unsafe {
                        set_opt(stream, k.as_ptr(), v.as_ptr());
                    }
                }
            }
        }

        // SAFETY: `stream` and `recognizer` are live valid handles, and `samples` points to `n`
        // readable `f32` values.
        #[allow(unsafe_code)]
        unsafe {
            (self.api.accept_waveform_offline)(stream, sample_rate, samples.as_ptr(), n);
            (self.api.decode_offline_stream)(recognizer, stream);
        }

        // SAFETY: `stream` is live and decoded; the returned result pointer (if non-null) is owned
        // by `_result_guard` and freed via `destroy_offline_recognizer_result`.
        #[allow(unsafe_code)]
        let result_ptr = unsafe { (self.api.get_offline_stream_result)(stream) };
        if result_ptr.is_null() {
            return Ok(String::new());
        }
        let _result_guard = OfflineResultGuard {
            raw: result_ptr,
            api: &self.api,
        };

        // SAFETY: `result_ptr` is non-null and kept alive by `_result_guard`; when `text` is
        // non-null, sherpa-onnx guarantees a valid NUL-terminated C string.
        #[allow(unsafe_code)]
        let text = unsafe {
            let text_ptr = (*result_ptr).text;
            if text_ptr.is_null() {
                String::new()
            } else {
                CStr::from_ptr(text_ptr).to_string_lossy().into_owned()
            }
        };
        Ok(text.trim().to_owned())
    }
}

impl Drop for OfflineRecognizerHandle {
    fn drop(&mut self) {
        // SAFETY: `self.raw` is a non-null recognizer pointer owned exclusively by `self` and
        // never used again after `Drop`; `self.api` stays alive until after this call returns.
        #[allow(unsafe_code)]
        unsafe {
            (self.api.destroy_offline_recognizer)(self.raw as *const SherpaOnnxOfflineRecognizer);
        }
    }
}

struct OfflineStreamGuard<'a> {
    raw: *const SherpaOnnxOfflineStream,
    api: &'a SherpaApi,
}

impl Drop for OfflineStreamGuard<'_> {
    fn drop(&mut self) {
        // SAFETY: `self.raw` is a non-null stream pointer owned exclusively by `self` and never
        // used again after `Drop`.
        #[allow(unsafe_code)]
        unsafe {
            (self.api.destroy_offline_stream)(self.raw);
        }
    }
}

struct OfflineResultGuard<'a> {
    raw: *const SherpaOnnxOfflineRecognizerResult,
    api: &'a SherpaApi,
}

impl Drop for OfflineResultGuard<'_> {
    fn drop(&mut self) {
        // SAFETY: `self.raw` is a non-null result pointer owned exclusively by `self` and never
        // used again after `Drop`.
        #[allow(unsafe_code)]
        unsafe {
            (self.api.destroy_offline_recognizer_result)(self.raw);
        }
    }
}

/// Safe RAII wrapper over `SherpaOnnxOnlineRecognizer` keeping `SherpaApi` alive.
pub(crate) struct OnlineRecognizerHandle {
    raw: *mut c_void,
    api: Arc<SherpaApi>,
}

// SAFETY: `OnlineRecognizerHandle` exclusively owns its `SherpaOnnxOnlineRecognizer` pointer and
// `Arc<SherpaApi>`, so ownership can be moved across threads; concurrent access is serialized by
// wrapping the handle in a `Mutex` (this handle is intentionally `!Sync`).
#[allow(unsafe_code)]
unsafe impl Send for OnlineRecognizerHandle {}

impl OnlineRecognizerHandle {
    pub(crate) fn create_stream(
        recognizer: &Arc<Mutex<Self>>,
        language: Option<&str>,
    ) -> Result<OnlineStreamHandle, LocalAsrError> {
        let guard = lock_unpoisoned(recognizer);
        let raw_recognizer = guard.raw as *const SherpaOnnxOnlineRecognizer;
        // SAFETY: `raw_recognizer` is a live non-null `SherpaOnnxOnlineRecognizer` serialized by
        // `guard`.
        #[allow(unsafe_code)]
        let stream = unsafe { (guard.api.create_online_stream)(raw_recognizer) };
        if stream.is_null() {
            return Err(LocalAsrError::Inference(
                "SherpaOnnxCreateOnlineStream returned null".to_owned(),
            ));
        }

        if let (Some(lang), Some(set_opt)) = (language, guard.api.online_stream_set_option) {
            if let (Ok(k), Ok(v)) = (CString::new("language"), CString::new(lang)) {
                // SAFETY: `stream` is a freshly created non-null online stream, and `k`/`v` are
                // valid NUL-terminated C strings alive for the duration of this call.
                #[allow(unsafe_code)]
                unsafe {
                    set_opt(stream, k.as_ptr(), v.as_ptr());
                }
            }
        }
        drop(guard);

        Ok(OnlineStreamHandle {
            raw: stream as *mut c_void,
            recognizer: Arc::clone(recognizer),
        })
    }
}

impl Drop for OnlineRecognizerHandle {
    fn drop(&mut self) {
        // SAFETY: `self.raw` is a non-null recognizer pointer owned exclusively by `self` and
        // never used again after `Drop`; `self.api` stays alive until after this call returns.
        #[allow(unsafe_code)]
        unsafe {
            (self.api.destroy_online_recognizer)(self.raw as *const SherpaOnnxOnlineRecognizer);
        }
    }
}

/// Safe RAII wrapper over `SherpaOnnxOnlineStream` keeping `OnlineRecognizerHandle` alive.
pub(crate) struct OnlineStreamHandle {
    raw: *mut c_void,
    recognizer: Arc<Mutex<OnlineRecognizerHandle>>,
}

// SAFETY: `OnlineStreamHandle` exclusively owns its `SherpaOnnxOnlineStream` pointer and
// serializes all calls touching the shared `OnlineRecognizerHandle` through `self.recognizer`'s
// `Mutex`.
#[allow(unsafe_code)]
unsafe impl Send for OnlineStreamHandle {}

impl OnlineStreamHandle {
    pub(crate) fn feed(&mut self, sample_rate: i32, samples: &[f32]) -> Result<(), LocalAsrError> {
        if samples.is_empty() {
            return Ok(());
        }
        let n = i32::try_from(samples.len()).map_err(|_| {
            LocalAsrError::Inference("audio chunk exceeds i32 sample limit".to_owned())
        })?;
        let guard = lock_unpoisoned(&self.recognizer);
        let recognizer = guard.raw as *const SherpaOnnxOnlineRecognizer;
        let stream = self.raw as *const SherpaOnnxOnlineStream;
        // SAFETY: `stream` and `recognizer` are live valid handles serialized by `guard`, and
        // `samples` points to `n` readable `f32` values.
        #[allow(unsafe_code)]
        unsafe {
            (guard.api.online_stream_accept_waveform)(stream, sample_rate, samples.as_ptr(), n);
            while (guard.api.is_online_stream_ready)(recognizer, stream) != 0 {
                (guard.api.decode_online_stream)(recognizer, stream);
            }
        }
        Ok(())
    }

    pub(crate) fn text(&self) -> Result<String, LocalAsrError> {
        let guard = lock_unpoisoned(&self.recognizer);
        let recognizer = guard.raw as *const SherpaOnnxOnlineRecognizer;
        let stream = self.raw as *const SherpaOnnxOnlineStream;
        // SAFETY: `recognizer` and `stream` are live valid handles serialized by `guard`; the
        // returned pointer (if non-null) is owned by `_result_guard`.
        #[allow(unsafe_code)]
        let result_ptr = unsafe { (guard.api.get_online_stream_result)(recognizer, stream) };
        if result_ptr.is_null() {
            return Ok(String::new());
        }
        let _result_guard = OnlineResultGuard {
            raw: result_ptr,
            api: &guard.api,
        };
        // SAFETY: `result_ptr` is non-null and kept alive by `_result_guard`; when `text` is
        // non-null, sherpa-onnx guarantees a valid NUL-terminated C string.
        #[allow(unsafe_code)]
        let text = unsafe {
            let text_ptr = (*result_ptr).text;
            if text_ptr.is_null() {
                String::new()
            } else {
                CStr::from_ptr(text_ptr).to_string_lossy().into_owned()
            }
        };
        Ok(text.trim().to_owned())
    }
}

impl Drop for OnlineStreamHandle {
    fn drop(&mut self) {
        let guard = lock_unpoisoned(&self.recognizer);
        // SAFETY: `self.raw` is a non-null stream pointer owned exclusively by `self` and never
        // used again after `Drop`; `guard` keeps both `SherpaApi` and the parent recognizer alive.
        #[allow(unsafe_code)]
        unsafe {
            (guard.api.destroy_online_stream)(self.raw as *const SherpaOnnxOnlineStream);
        }
    }
}

struct OnlineResultGuard<'a> {
    raw: *const SherpaOnnxOnlineRecognizerResult,
    api: &'a SherpaApi,
}

impl Drop for OnlineResultGuard<'_> {
    fn drop(&mut self) {
        // SAFETY: `self.raw` is a non-null result pointer owned exclusively by `self` and never
        // used again after `Drop`.
        #[allow(unsafe_code)]
        unsafe {
            (self.api.destroy_online_recognizer_result)(self.raw);
        }
    }
}

pub(crate) fn path_to_cstring(path: &Path) -> Result<CString, LocalAsrError> {
    let text = path.to_str().ok_or_else(|| {
        LocalAsrError::InvalidModel(format!(
            "non-UTF-8 model path cannot be passed to sherpa-onnx: {}",
            path.display()
        ))
    })?;
    CString::new(text).map_err(|_| {
        LocalAsrError::InvalidModel("model path contains interior NUL byte".to_owned())
    })
}

// SAFETY: `sysctlbyname` is a standard macOS libc (`libSystem`) symbol matching `<sys/sysctl.h>`.
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
extern "C" {
    fn sysctlbyname(
        name: *const c_char,
        oldp: *mut c_void,
        oldlenp: *mut usize,
        newp: *const c_void,
        newlen: usize,
    ) -> i32;
}

#[cfg(target_os = "macos")]
fn macos_sysctl_u32(name: &CStr) -> Option<u32> {
    let mut value: u32 = 0;
    let mut size = std::mem::size_of::<u32>();
    // SAFETY: `name` is a valid NUL-terminated C string, `value` is a valid writable `u32` buffer
    // of `size` bytes, and `newp` is null (read-only query).
    #[allow(unsafe_code)]
    let rc = unsafe {
        sysctlbyname(
            name.as_ptr(),
            (&mut value as *mut u32).cast::<c_void>(),
            &mut size,
            ptr::null(),
            0,
        )
    };
    (rc == 0 && size == std::mem::size_of::<u32>()).then_some(value)
}

#[cfg(target_os = "macos")]
fn macos_sysctl_string(name: &CStr) -> Option<String> {
    let mut size: usize = 0;
    // SAFETY: `name` is a valid NUL-terminated C string, `oldp` is null to probe the required
    // buffer length into `size`, and `newp` is null (read-only query).
    #[allow(unsafe_code)]
    let probe = unsafe { sysctlbyname(name.as_ptr(), ptr::null_mut(), &mut size, ptr::null(), 0) };
    if probe != 0 || size == 0 || size > 256 {
        return None;
    }
    let mut buf = vec![0u8; size];
    // SAFETY: `name` is a valid NUL-terminated C string, `buf` has `size` writable bytes, and
    // `newp` is null (read-only query).
    #[allow(unsafe_code)]
    let rc = unsafe {
        sysctlbyname(
            name.as_ptr(),
            buf.as_mut_ptr().cast::<c_void>(),
            &mut size,
            ptr::null(),
            0,
        )
    };
    if rc != 0 || size == 0 {
        return None;
    }
    buf.truncate(size);
    let nul_pos = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    String::from_utf8(buf[..nul_pos].to_vec()).ok()
}

/// Sum physical cores across all performance levels whose name is not `"Efficiency"`.
///
/// Handles all Apple Silicon topologies cleanly:
/// - 3 levels (`Super` + `Performance` + `Efficiency`, e.g. M6): sums `Super + Performance`
/// - 2 levels (`Super` + `Performance`, e.g. M5 Pro / M5 Max): sums both levels
/// - 2 levels (`Performance` + `Efficiency`, e.g. M1–M4): sums `Performance`
/// - 1 level / unnamed (Intel or homogeneous): sums all reported levels
#[cfg(any(target_os = "macos", test))]
pub(crate) fn count_non_efficiency_cores(levels: &[(Option<&str>, u32)]) -> Option<usize> {
    if levels.is_empty() {
        return None;
    }
    let mut total = 0usize;
    for &(name, cores) in levels {
        let is_efficiency = name
            .map(str::trim)
            .is_some_and(|n| n.eq_ignore_ascii_case("efficiency"));
        if !is_efficiency {
            total = total.saturating_add(cores as usize);
        }
    }
    (total > 0).then_some(total)
}

/// Count fast (non-Efficiency) physical CPU cores on macOS Apple Silicon by inspecting each
/// `hw.perflevelN.name` and excluding only levels named `"Efficiency"`.
#[cfg(target_os = "macos")]
pub(crate) fn macos_fast_physical_cores() -> Option<usize> {
    let level_count = macos_sysctl_u32(c"hw.nperflevels")?;
    if level_count == 0 {
        return None;
    }
    let mut owned = Vec::with_capacity(level_count as usize);
    for level in 0..level_count {
        let cpu_key = CString::new(format!("hw.perflevel{level}.physicalcpu")).ok()?;
        let cores = macos_sysctl_u32(&cpu_key)?;
        let name = CString::new(format!("hw.perflevel{level}.name"))
            .ok()
            .and_then(|k| macos_sysctl_string(&k));
        owned.push((name, cores));
    }
    let borrowed: Vec<(Option<&str>, u32)> = owned
        .iter()
        .map(|(name, cores)| (name.as_deref(), *cores))
        .collect();
    count_non_efficiency_cores(&borrowed)
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use pulsescribe_core::lock_unpoisoned;

    use super::{
        count_non_efficiency_cores, sherpa_api_cache, sherpa_cache_key, SherpaApi,
        SherpaOnnxOfflineRecognizerConfig, SherpaOnnxOnlineRecognizerConfig,
    };
    use crate::LocalAsrError;

    #[test]
    fn sherpa_cache_key_normalizes_equivalent_paths_and_falls_back_when_missing() {
        let dir = tempfile::tempdir().unwrap();
        let sub = dir.path().join("libs");
        std::fs::create_dir_all(&sub).unwrap();
        let real = sub.join("libsherpa-onnx-c-api.dylib");
        std::fs::write(&real, b"placeholder").unwrap();

        let dotdot = sub
            .join("..")
            .join("libs")
            .join("libsherpa-onnx-c-api.dylib");
        assert_eq!(sherpa_cache_key(&real), sherpa_cache_key(&dotdot));

        #[cfg(unix)]
        {
            let link = dir.path().join("alias-sherpa.dylib");
            std::os::unix::fs::symlink(&real, &link).unwrap();
            assert_eq!(sherpa_cache_key(&real), sherpa_cache_key(&link));
        }

        let bare = Path::new("nonexistent-sherpa-onnx-c-api.dylib");
        assert_eq!(sherpa_cache_key(bare), PathBuf::from(bare));
    }

    #[test]
    fn failed_library_loads_are_not_cached() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("does-not-exist-sherpa.dylib");
        let missing_key = sherpa_cache_key(&missing);
        assert!(matches!(
            SherpaApi::load(&missing),
            Err(LocalAsrError::MissingRuntime(_))
        ));
        assert!(
            !lock_unpoisoned(sherpa_api_cache()).contains_key(&missing_key),
            "missing library load failure must not be cached"
        );

        let invalid = dir.path().join("not-a-shared-lib.dylib");
        std::fs::write(&invalid, b"not a valid binary").unwrap();
        let invalid_key = sherpa_cache_key(&invalid);
        assert!(matches!(
            SherpaApi::load(&invalid),
            Err(LocalAsrError::MissingRuntime(_))
        ));
        assert!(
            !lock_unpoisoned(sherpa_api_cache()).contains_key(&invalid_key),
            "invalid library load failure must not be cached"
        );
        // Retrying after a failed load still attempts to load rather than hitting a cache entry.
        assert!(matches!(
            SherpaApi::load(&invalid),
            Err(LocalAsrError::MissingRuntime(_))
        ));
    }

    #[test]
    fn excludes_efficiency_cluster_by_name_across_apple_silicon_topologies() {
        // Apple M6: 2 Super + 4 Performance + 6 Efficiency -> 6 fast cores.
        assert_eq!(
            count_non_efficiency_cores(&[
                (Some("Super"), 2),
                (Some("Performance"), 4),
                (Some("Efficiency"), 6),
            ]),
            Some(6)
        );
        // Apple M5 Pro / M5 Max: 6 Super + 12 Performance (no Efficiency cluster) -> 18 fast cores.
        assert_eq!(
            count_non_efficiency_cores(&[(Some("Super"), 6), (Some("Performance"), 12)]),
            Some(18)
        );
        // Apple M1-M4 base: 4 Performance + 4 Efficiency -> 4 fast cores.
        assert_eq!(
            count_non_efficiency_cores(&[(Some("Performance"), 4), (Some("Efficiency"), 4)]),
            Some(4)
        );
        // Single unnamed / Intel topology -> counts all physical cores.
        assert_eq!(count_non_efficiency_cores(&[(None, 8)]), Some(8));
        assert_eq!(count_non_efficiency_cores(&[]), None);
    }

    #[test]
    fn offline_recognizer_config_default_matches_sherpa_c_abi_defaults() {
        let cfg = SherpaOnnxOfflineRecognizerConfig::default();

        // Exact non-zero C-API defaults.
        assert_eq!(cfg.feat_config.sample_rate, 16_000);
        assert_eq!(cfg.feat_config.feature_dim, 80);
        assert_eq!(cfg.model_config.num_threads, 4);
        assert_eq!(cfg.max_active_paths, 4);
        assert_eq!(cfg.hotwords_score, 1.5);

        // Top-level zero/null fields.
        assert!(cfg.lm_config.model.is_null());
        assert_eq!(cfg.lm_config.scale, 0.0);
        assert!(cfg.decoding_method.is_null());
        assert!(cfg.hotwords_file.is_null());
        assert!(cfg.rule_fsts.is_null());
        assert!(cfg.rule_fars.is_null());
        assert_eq!(cfg.blank_penalty, 0.0);
        assert!(cfg.hr.dict_dir.is_null());
        assert!(cfg.hr.lexicon.is_null());
        assert!(cfg.hr.rule_fsts.is_null());
        assert!(cfg.ctc_fst_decoder_config.graph.is_null());
        assert_eq!(cfg.ctc_fst_decoder_config.max_active, 0);

        // Nested model config zero/null fields.
        let m = cfg.model_config;
        assert!(m.transducer.encoder.is_null());
        assert!(m.transducer.decoder.is_null());
        assert!(m.transducer.joiner.is_null());
        assert!(m.paraformer.model.is_null());
        assert!(m.nemo_ctc.model.is_null());
        assert!(m.whisper.encoder.is_null());
        assert!(m.whisper.decoder.is_null());
        assert!(m.whisper.language.is_null());
        assert!(m.whisper.task.is_null());
        assert_eq!(m.whisper.tail_paddings, 0);
        assert_eq!(m.whisper.enable_token_timestamps, 0);
        assert_eq!(m.whisper.enable_segment_timestamps, 0);
        assert!(m.tdnn.model.is_null());
        assert!(m.tokens.is_null());
        assert_eq!(m.debug, 0);
        assert!(m.provider.is_null());
        assert!(m.model_type.is_null());
        assert!(m.modeling_unit.is_null());
        assert!(m.bpe_vocab.is_null());
        assert!(m.telespeech_ctc.is_null());
        assert!(m.sense_voice.model.is_null());
        assert!(m.sense_voice.language.is_null());
        assert_eq!(m.sense_voice.use_itn, 0);
        assert!(m.moonshine.preprocessor.is_null());
        assert!(m.moonshine.encoder.is_null());
        assert!(m.moonshine.uncached_decoder.is_null());
        assert!(m.moonshine.cached_decoder.is_null());
        assert!(m.moonshine.merged_decoder.is_null());
        assert!(m.fire_red_asr.encoder.is_null());
        assert!(m.fire_red_asr.decoder.is_null());
        assert!(m.dolphin.model.is_null());
        assert!(m.zipformer_ctc.model.is_null());
        assert!(m.canary.encoder.is_null());
        assert!(m.canary.decoder.is_null());
        assert!(m.canary.src_lang.is_null());
        assert!(m.canary.tgt_lang.is_null());
        assert_eq!(m.canary.use_pnc, 0);
        assert!(m.wenet_ctc.model.is_null());
        assert!(m.omnilingual.model.is_null());
        assert!(m.medasr.model.is_null());
        assert!(m.funasr_nano.encoder_adaptor.is_null());
        assert!(m.funasr_nano.llm.is_null());
        assert!(m.funasr_nano.embedding.is_null());
        assert!(m.funasr_nano.tokenizer.is_null());
        assert!(m.funasr_nano.system_prompt.is_null());
        assert!(m.funasr_nano.user_prompt.is_null());
        assert_eq!(m.funasr_nano.max_new_tokens, 0);
        assert_eq!(m.funasr_nano.temperature, 0.0);
        assert_eq!(m.funasr_nano.top_p, 0.0);
        assert_eq!(m.funasr_nano.seed, 0);
        assert!(m.funasr_nano.language.is_null());
        assert_eq!(m.funasr_nano.itn, 0);
        assert!(m.funasr_nano.hotwords.is_null());
        assert!(m.fire_red_asr_ctc.model.is_null());
        assert!(m.qwen3_asr.conv_frontend.is_null());
        assert!(m.qwen3_asr.encoder.is_null());
        assert!(m.qwen3_asr.decoder.is_null());
        assert!(m.qwen3_asr.tokenizer.is_null());
        assert_eq!(m.qwen3_asr.max_total_len, 0);
        assert_eq!(m.qwen3_asr.max_new_tokens, 0);
        assert_eq!(m.qwen3_asr.temperature, 0.0);
        assert_eq!(m.qwen3_asr.top_p, 0.0);
        assert_eq!(m.qwen3_asr.seed, 0);
        assert!(m.qwen3_asr.hotwords.is_null());
        assert!(m.cohere_transcribe.encoder.is_null());
        assert!(m.cohere_transcribe.decoder.is_null());
        assert!(m.cohere_transcribe.language.is_null());
        assert_eq!(m.cohere_transcribe.use_punct, 0);
        assert_eq!(m.cohere_transcribe.use_itn, 0);
    }

    #[test]
    fn online_recognizer_config_default_matches_sherpa_c_abi_defaults() {
        let cfg = SherpaOnnxOnlineRecognizerConfig::default();

        // Exact non-zero C-API defaults.
        assert_eq!(cfg.feat_config.sample_rate, 16_000);
        assert_eq!(cfg.feat_config.feature_dim, 80);
        assert_eq!(cfg.model_config.num_threads, 2);
        assert_eq!(cfg.max_active_paths, 4);
        assert_eq!(cfg.rule1_min_trailing_silence, 2.4);
        assert_eq!(cfg.rule2_min_trailing_silence, 1.2);
        assert_eq!(cfg.rule3_min_utterance_length, 20.0);
        assert_eq!(cfg.hotwords_score, 1.5);

        // Top-level zero/null fields.
        assert!(cfg.decoding_method.is_null());
        assert_eq!(cfg.enable_endpoint, 0);
        assert!(cfg.hotwords_file.is_null());
        assert!(cfg.ctc_fst_decoder_config.graph.is_null());
        assert_eq!(cfg.ctc_fst_decoder_config.max_active, 0);
        assert!(cfg.rule_fsts.is_null());
        assert!(cfg.rule_fars.is_null());
        assert_eq!(cfg.blank_penalty, 0.0);
        assert!(cfg.hotwords_buf.is_null());
        assert_eq!(cfg.hotwords_buf_size, 0);
        assert!(cfg.hr.dict_dir.is_null());
        assert!(cfg.hr.lexicon.is_null());
        assert!(cfg.hr.rule_fsts.is_null());

        // Nested model config zero/null fields.
        let m = cfg.model_config;
        assert!(m.transducer.encoder.is_null());
        assert!(m.transducer.decoder.is_null());
        assert!(m.transducer.joiner.is_null());
        assert!(m.paraformer.encoder.is_null());
        assert!(m.paraformer.decoder.is_null());
        assert!(m.zipformer2_ctc.model.is_null());
        assert!(m.tokens.is_null());
        assert!(m.provider.is_null());
        assert_eq!(m.debug, 0);
        assert!(m.model_type.is_null());
        assert!(m.modeling_unit.is_null());
        assert!(m.bpe_vocab.is_null());
        assert!(m.tokens_buf.is_null());
        assert_eq!(m.tokens_buf_size, 0);
        assert!(m.nemo_ctc.model.is_null());
        assert!(m.t_one_ctc.model.is_null());
    }
}
