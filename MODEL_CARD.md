# AivonOS Model Card

## Model Information

| Property | Value |
|---|---|
| **Model Name** | Qwen2.5-1.5B-Instruct / Qwen2.5-7B-Instruct |
| **Model Format** | GGUF (GGM) |
| **License** | MIT / Apache-2.0 (llama-cpp-2) |
| **Parameters** | 1.5B / 7B |
| **Quantization** | Q4_K_M (1.5B: ~1.1 GB; 7B: ~3.7 GB per shard, 3 shards) |
| **Embedding Dimension** | 4096 ctx tokens |
| **Tokenization** | BPE (GPT-2 style) |
| **Architecture** | Transformer decoder-only |
| **Training** | NVIDIA researchers (base); Qwen team (instruct) |
| **Training Data** | Mix of public web texts, books, code |
| ** fine-tuning** | RLHF (Reinforcement Learning from Human Feedback) |

## Capabilities

- **Reasoning**: Complex multi-step reasoning, analysis, problem-solving
- **Coding**: Programming assistance, code review, debugging
- **Analysis**: Data analysis, summarization, classification
- **Creative**: Writing, brainstorming, idea generation
- **Languages**: Multi-language support (primary: English)
- **Context Window**: 4096 tokens (1.5B), 4096 tokens (7B)

## Limitations

- **Hallucination**: May generate plausible-sounding but incorrect information
- **Cutoff Knowledge**: Training data has a cutoff; no knowledge of events after that date
- **Math**: May make arithmetic errors on large numbers
- **Reasoning Errors**: Can fail on subtle logical puzzles
- **Bias**: May reflect biases present in training data
- **No Real-World Experience**: Cannot interact with or perceive the physical world

## Safety Guidelines

- Do not use for making high-stakes decisions without human oversight
- Do not generate content that encourages harm, violence, or illegal activity
- Do not disclose personal information or private data
- Always verify critical information from authoritative sources
- Use appropriate guardrails for the deployment context

## Deployment Recommendations

- **1.5B model**: Real-time interaction (~1.3s response), edge devices, always-on applications
- **7B model**: Complex reasoning, batch processing, when latency of ~7s is acceptable
- Both models: Run locally via llama-cpp-2, no cloud dependency, no API keys required
- Recommended: Use `n_batch` chunking for optimal CPU performance
- Quantization: Q4_K_M provides good balance of speed vs. quality

## Version History

| Version | Date | Changes |
|---|---|---|
| v0.1.0 | 2026-12-19 | Initial release with 1.5B model confirmed working; 7B downloaded (3 shards) |