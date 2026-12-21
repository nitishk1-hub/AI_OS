//! In-process llama.cpp engine: load GGUF, apply the model's chat
//! template, sample, decode. No server, no HTTP, no external runtime.

use std::num::NonZeroU32;
use std::path::Path;

use llama_cpp_2::context::params::LlamaContextParams;
use llama_cpp_2::context::LlamaContext;
use llama_cpp_2::llama_backend::LlamaBackend;
use llama_cpp_2::llama_batch::LlamaBatch;
use llama_cpp_2::model::params::LlamaModelParams;
use llama_cpp_2::model::{LlamaChatMessage, LlamaChatTemplate, LlamaModel};
use llama_cpp_2::sampling::LlamaSampler;
use llama_cpp_2::token::LlamaToken;

use crate::ChatItem;

pub struct Brain {
    _backend: LlamaBackend,
    /// Declared BEFORE `model` so the context drops first.
    ctx: LlamaContext<'static>,
    model: LlamaModel,
    tmpl: LlamaChatTemplate,
    n_ctx: u32,
}

// SAFETY: aivond holds the Brain in a single Mutex; the context is only
// ever touched by the lock holder. 'static transmutes are sound because
// LlamaModel owns its pointer (no external borrow) and we keep both in
// the same struct with correct drop order.
unsafe impl Send for Brain {}

pub struct GenParams {
    pub max_tokens: u32,
    pub temperature: f32,
    pub top_k: u32,
}

impl Default for GenParams {
    fn default() -> Self {
        GenParams { max_tokens: 512, temperature: 0.4, top_k: 40 }
    }
}

#[derive(Debug)]
pub enum BrainError {
    Load(String),
    Render(String),
}

/// llama.cpp log filter: warn/error to stderr, everything else dropped.
unsafe extern "C" fn quiet_log(
    level: llama_cpp_sys_2::ggml_log_level,
    text: *const libc::c_char,
    _ud: *mut libc::c_void,
) {
    if level >= llama_cpp_sys_2::GGML_LOG_LEVEL_WARN {
        if let Ok(s) = std::ffi::CStr::from_ptr(text).to_str() {
            eprint!("{s}");
        }
    }
}

impl std::fmt::Display for BrainError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            BrainError::Load(s) => write!(f, "model load failed: {s}"),
            BrainError::Render(s) => write!(f, "generation failed: {s}"),
        }
    }
}
impl std::error::Error for BrainError {}

impl Brain {
    pub fn load(path: &Path, n_ctx: u32) -> Result<Brain, BrainError> {
        if !path.exists() {
            return Err(BrainError::Load(format!("{path:?} not found")));
        }
        // silence llama.cpp's chatty INFO logs (keep warn/error)
        unsafe {
            llama_cpp_sys_2::llama_log_set(Some(quiet_log), std::ptr::null_mut());
        }
        let backend = LlamaBackend::init().map_err(|e| BrainError::Load(e.to_string()))?;
        let model = LlamaModel::load_from_file(&backend, path, &LlamaModelParams::default())
            .map_err(|e| BrainError::Load(e.to_string()))?;
        let tmpl = model
            .chat_template(None)
            .map_err(|e| BrainError::Load(format!("no chat template: {e}")))?;
        let ctx = model
            .new_context(&backend, LlamaContextParams::default().with_n_ctx(NonZeroU32::new(n_ctx)))
            .map_err(|e| BrainError::Load(format!("context: {e}")))?;
        let ctx: LlamaContext<'static> = unsafe { std::mem::transmute(ctx) };
        let real_n_ctx = ctx.n_ctx();
        Ok(Brain { _backend: backend, ctx, model, tmpl, n_ctx: real_n_ctx })
    }

    pub fn model_name(&self) -> String {
        self.model.meta_val_str("general.name").unwrap_or_else(|_| "gguf".into())
    }

    pub fn n_ctx(&self) -> u32 {
        self.n_ctx
    }

    // debug instrumentation for the NTokensZero issue (temporary)
    pub fn debug_batch() -> String {
        let mut info = String::new();
        {
            let backend = llama_cpp_2::llama_backend::LlamaBackend::init().unwrap();
            let model = LlamaModel::load_from_file(
                &backend,
                std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../var/models/qwen2.5-1.5b-instruct-q4km.gguf"),
                &LlamaModelParams::default(),
            )
            .unwrap();
            let mut ctx = model
                .new_context(&backend, LlamaContextParams::default().with_n_ctx(NonZeroU32::new(2048)))
                .unwrap();
            let toks = model.vocab().tokenize(b"hello world, this is a debug probe", true, true);
            let mut batch = LlamaBatch::new(toks.len() + 1, 1);
            let last = toks.len() - 1;
            for (i, t) in toks.iter().enumerate() {
                let r = batch.add(*t, i as i32, &[0], i == last);
                info.push_str(&format!("add[{i}] -> {r:?}; "));
            }
            info.push_str(&format!("n_tokens_before_decode={}; ", batch.n_tokens()));
            let d = ctx.decode(&mut batch);
            info.push_str(&format!("decode -> {d:?}"));
        }
        info
    }

    /// Render `messages` with the model's own template and generate.
    pub fn generate(&mut self, messages: &[ChatItem], params: &GenParams) -> Result<String, BrainError> {
        let chat: Result<Vec<LlamaChatMessage>, _> = messages
            .iter()
            .map(|m| LlamaChatMessage::new(m.role.clone(), m.content.clone()))
            .collect();
        let chat = chat.map_err(|e| BrainError::Render(e.to_string()))?;
        let prompt = self
            .model
            .apply_chat_template(&self.tmpl, &chat, true)
            .map_err(|e| BrainError::Render(e.to_string()))?;

        // Each generate() renders the WHOLE conversation from scratch, so the
        // KV cache must start empty: resubmitting positions 0..N onto a dirty
        // cache makes llama_decode fail (-1). (KV reuse across turns is a
        // later optimization; correctness first.)
        self.ctx.clear_kv_cache();

        let eot = self.model.vocab().eot();
        let mut tokens = self.model.vocab().tokenize(prompt.as_bytes(), true, true);
        if tokens.is_empty() {
            return Err(BrainError::Render("tokenizer produced nothing".into()));
        }
        // window guard: leave room for generation
        let budget = (self.n_ctx as usize).saturating_sub(params.max_tokens as usize).max(64);
        if tokens.len() > budget {
            let cut = tokens.len() - budget;
            tokens.drain(..cut);
            tokens[0] = self.model.vocab().bos();
        }

        let mut sampler = LlamaSampler::chain_simple([
            // ordering follows llama.cpp's common_sampler_init: filters
            // first, and the distribution sampler that DRAWs the token
            // must be last. (dist first trips cur_p.selected asserts)
            LlamaSampler::temp(params.temperature),
            LlamaSampler::top_k(params.top_k as i32),
            LlamaSampler::top_p(0.9, 1),
            LlamaSampler::min_p(0.05, 1),
            LlamaSampler::dist(0x5eed),
        ]);

        // prompt must be submitted in chunks of <= n_batch (llama.cpp asserts
        // n_tokens <= n_batch inside decode)
        let last = tokens.len() - 1;
        let n_batch = self.ctx.n_batch().max(8) as usize;
        let mut batch = LlamaBatch::new(n_batch, 1);
        let mut idx = 0usize;
        while idx < tokens.len() {
            let end = (idx + n_batch).min(tokens.len());
            batch.clear();
            for (j, t) in tokens[idx..end].iter().enumerate() {
                let gi = (idx + j) as i32;
                batch
                    .add(*t, gi, &[0], gi == last as i32)
                    .map_err(|e| BrainError::Render(format!("batch: {e:?}")))?;
            }
            self.ctx
                .decode(&mut batch)
                .map_err(|e| BrainError::Render(format!("decode prompt: {e:?}")))?;
            idx = end;
        }

        let mut out_tokens: Vec<LlamaToken> = Vec::new();
        let mut pos = last as i32;
        for _ in 0..params.max_tokens {
            let token = sampler.sample(&mut self.ctx, -1);
            sampler.accept(token);
            if token == eot || pos as u32 + 1 >= self.n_ctx {
                break;
            }
            out_tokens.push(token);
            pos += 1;
            batch.clear();
            if batch.add(token, pos, &[0], true).is_err() {
                break;
            }
            if self.ctx.decode(&mut batch).is_err() {
                break;
            }
        }
        // One-shot detokenize: byte-level BPE pieces (Qwen/GPT-2 style)
        // only render correctly when decoded as a sequence — this also
        // fixes multi-byte UTF-8 split across tokens.
        let bytes = self.model.vocab().detokenize(&out_tokens, true, false);
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }
}
