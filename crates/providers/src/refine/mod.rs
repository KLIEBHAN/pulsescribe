//! Context detection and LLM transcript refinement (`Groq`, `OpenAI`, `OpenRouter`, `Gemini`, own
//! OpenAI-compatible servers), reusing `pulsescribe_core::prompts` for default prompts, voice
//! commands, and `~/.pulsescribe/prompts.toml` overrides.

mod context;
mod llm;

pub use context::{detect_context_with, parse_app_contexts_json, ContextSource, DetectedContext};
pub use llm::{
    maybe_refine, LlmRefineProvider, OpenRouterRouting, RefineProviderKind, RefineRequest,
    DEFAULT_REFINE_PROVIDER, DEFAULT_REFINE_TIMEOUT, REFINE_API_KEY_ENV_VAR,
    REFINE_BASE_URL_ENV_VAR, REFINE_REASONING_EFFORT_ENV_VAR,
};
