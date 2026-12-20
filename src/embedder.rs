use crate::config::AppConfig;
use futures::StreamExt;
use memmap2::Mmap;
use rayon::prelude::*;
use safetensors::SafeTensors;
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use tokenizers::Tokenizer;

pub const MODEL_REPO: &str = "erikkaum/lattice-retrieval";
pub const MODEL_TAG: &str = "erikkaum/lattice-retrieval:1024:title65";
pub const FULL_DIM: usize = 1024;
pub const DEFAULT_TITLE_WEIGHT: f32 = 0.65;
pub const DEFAULT_BODY_WEIGHT: f32 = 0.35;
pub const MAX_BODY_CHARS: usize = 4000;

const WEIGHTS_MAGIC: &[u8; 8] = b"RATALAT1";
const WEIGHTS_VERSION: u32 = 1;
const WEIGHTS_HEADER_LEN: usize = 32;
const COMPACT_WEIGHTS_FILE: &str = "weights_int8_1024.bin";
const TOKENIZER_FILE: &str = "tokenizer.json";

const HF_MODEL_URL: &str =
    "https://huggingface.co/erikkaum/lattice-retrieval/resolve/main/model.safetensors";
const HF_TOKENIZER_URL: &str =
    "https://huggingface.co/erikkaum/lattice-retrieval/resolve/main/tokenizer.json";

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct ModelStatus {
    pub model_dir: PathBuf,
    pub weights_path: PathBuf,
    pub tokenizer_path: PathBuf,
    pub ready: bool,
    pub weights_bytes: u64,
}

#[allow(dead_code)]
enum WeightStorage {
    Mmap(Mmap),
    Owned(Vec<u8>),
}

impl WeightStorage {
    fn as_slice(&self) -> &[u8] {
        match self {
            WeightStorage::Mmap(m) => m,
            WeightStorage::Owned(v) => v,
        }
    }
}

/// Pure-Rust static Matryoshka embedder for `erikkaum/lattice-retrieval`.
///
/// Weights are stored as symmetric per-dimension `int8` (31.3 MB for 30,522 × 1024),
/// which retains 99.96% of fp32 BEIR accuracy while allowing integer-only token
/// accumulation followed by a single per-dimension scale multiply.
pub struct LatticeEmbedder {
    tokenizer: Tokenizer,
    storage: WeightStorage,
    scales: Vec<f32>,
    weights_offset: usize,
    vocab: usize,
    dim: usize,
    title_weight: f32,
    body_weight: f32,
}

#[allow(dead_code)]
impl LatticeEmbedder {
    pub fn default_model_dir() -> PathBuf {
        AppConfig::get_data_dir()
            .join("models")
            .join("lattice-retrieval")
    }

    pub fn status(model_dir: &Path) -> ModelStatus {
        let weights_path = model_dir.join(COMPACT_WEIGHTS_FILE);
        let tokenizer_path = model_dir.join(TOKENIZER_FILE);
        let weights_bytes = fs::metadata(&weights_path).map(|m| m.len()).unwrap_or(0);
        let ready = weights_path.is_file() && tokenizer_path.is_file() && weights_bytes > 32;
        ModelStatus {
            model_dir: model_dir.to_path_buf(),
            weights_path,
            tokenizer_path,
            ready,
            weights_bytes,
        }
    }

    /// Ensure compacted int8 weights and tokenizer exist in `model_dir`, downloading
    /// from Hugging Face and compacting on first run (then removing the 125 MB fp32 file).
    pub async fn ensure_ready<F>(model_dir: &Path, mut on_progress: F) -> Result<Self, String>
    where
        F: FnMut(String),
    {
        fs::create_dir_all(model_dir)
            .map_err(|e| format!("Failed to create model dir {}: {e}", model_dir.display()))?;

        let weights_path = model_dir.join(COMPACT_WEIGHTS_FILE);
        let tokenizer_path = model_dir.join(TOKENIZER_FILE);

        if !tokenizer_path.is_file() {
            on_progress("Downloading lattice-retrieval tokenizer...".to_string());
            let tmp = model_dir.join("tokenizer.json.tmp");
            download_file(HF_TOKENIZER_URL, &tmp, |_| {}).await?;
            fs::rename(&tmp, &tokenizer_path)
                .map_err(|e| format!("Failed to finalize tokenizer.json: {e}"))?;
        }

        if !weights_path.is_file() {
            let raw_tmp = model_dir.join("model.safetensors.tmp");
            on_progress("Downloading lattice-retrieval weights (125 MB, one-time)...".to_string());
            download_file(HF_MODEL_URL, &raw_tmp, |pct| {
                on_progress(format!(
                    "Downloading lattice-retrieval ({pct}%)..."
                ));
            })
            .await?;

            on_progress("Compacting lattice-retrieval to int8 (31 MB)...".to_string());
            let compact_tmp = model_dir.join("weights_int8_1024.bin.tmp");
            let compact_res = compact_safetensors_to_int8(&raw_tmp, &compact_tmp, FULL_DIM);
            // Always clean up the 125 MB temporary fp32 file.
            let _ = fs::remove_file(&raw_tmp);
            compact_res?;
            fs::rename(&compact_tmp, &weights_path)
                .map_err(|e| format!("Failed to finalize compacted weights: {e}"))?;
        }

        Self::load(model_dir)
    }

    pub fn load(model_dir: &Path) -> Result<Self, String> {
        let weights_path = model_dir.join(COMPACT_WEIGHTS_FILE);
        let tokenizer_path = model_dir.join(TOKENIZER_FILE);

        let tokenizer = Tokenizer::from_file(&tokenizer_path)
            .map_err(|e| format!("Failed to load tokenizer {}: {e}", tokenizer_path.display()))?;

        let file = File::open(&weights_path)
            .map_err(|e| format!("Failed to open weights {}: {e}", weights_path.display()))?;
        let mmap = unsafe {
            Mmap::map(&file)
                .map_err(|e| format!("Failed to mmap weights {}: {e}", weights_path.display()))?
        };

        Self::from_storage(tokenizer, WeightStorage::Mmap(mmap))
    }

    /// Construct an in-memory embedder directly from fp32 weights and a tokenizer (for tests).
    pub fn from_fp32_weights(
        tokenizer: Tokenizer,
        fp32_weights: &[f32],
        vocab: usize,
        dim: usize,
    ) -> Result<Self, String> {
        if fp32_weights.len() != vocab * dim {
            return Err(format!(
                "Weight length mismatch: got {}, expected {}",
                fp32_weights.len(),
                vocab * dim
            ));
        }
        let mut buf = Vec::with_capacity(WEIGHTS_HEADER_LEN + dim * 4 + vocab * dim);
        write_compacted_int8_from_fp32(fp32_weights, vocab, dim, dim, &mut buf)?;
        Self::from_storage(tokenizer, WeightStorage::Owned(buf))
    }

    fn from_storage(tokenizer: Tokenizer, storage: WeightStorage) -> Result<Self, String> {
        let bytes = storage.as_slice();
        if bytes.len() < WEIGHTS_HEADER_LEN {
            return Err("Compacted weights file truncated".to_string());
        }
        if &bytes[0..8] != WEIGHTS_MAGIC {
            return Err("Invalid compacted weights magic".to_string());
        }
        let version = u32::from_le_bytes(bytes[8..12].try_into().unwrap());
        if version != WEIGHTS_VERSION {
            return Err(format!("Unsupported compacted weights version {version}"));
        }
        let vocab = u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
        let dim = u32::from_le_bytes(bytes[16..20].try_into().unwrap()) as usize;

        let scales_len = dim * 4;
        let weights_offset = WEIGHTS_HEADER_LEN + scales_len;
        let expected_len = weights_offset + vocab * dim;
        if bytes.len() != expected_len {
            return Err(format!(
                "Compacted weights size mismatch: got {}, expected {}",
                bytes.len(),
                expected_len
            ));
        }

        let mut scales = Vec::with_capacity(dim);
        for d in 0..dim {
            let off = WEIGHTS_HEADER_LEN + d * 4;
            scales.push(f32::from_le_bytes(bytes[off..off + 4].try_into().unwrap()));
        }

        Ok(Self {
            tokenizer,
            storage,
            scales,
            weights_offset,
            vocab,
            dim,
            title_weight: DEFAULT_TITLE_WEIGHT,
            body_weight: DEFAULT_BODY_WEIGHT,
        })
    }

    pub fn with_field_weights(mut self, title_weight: f32, body_weight: f32) -> Self {
        self.title_weight = title_weight.max(0.0);
        self.body_weight = body_weight.max(0.0);
        self
    }

    pub fn dim(&self) -> usize {
        self.dim
    }

    pub fn vocab(&self) -> usize {
        self.vocab
    }

    pub fn title_weight(&self) -> f32 {
        self.title_weight
    }

    pub fn body_weight(&self) -> f32 {
        self.body_weight
    }

    #[inline]
    fn weight_bytes(&self) -> &[u8] {
        &self.storage.as_slice()[self.weights_offset..]
    }

    /// Encode text into WordPiece token IDs with `add_special_tokens = false`,
    /// matching sentence-transformers `StaticEmbedding` and `ErikKaum/lattice`.
    pub fn tokenize(&self, text: &str) -> Vec<u32> {
        if text.is_empty() {
            return Vec::new();
        }
        match self.tokenizer.encode(text, false) {
            Ok(enc) => enc.get_ids().to_vec(),
            Err(_) => Vec::new(),
        }
    }

    /// Mean-pool `tokens` into `out[..mrl_dim]` and L2-normalize.
    pub fn embed_tokens(&self, tokens: &[u32], mrl_dim: usize, out: &mut [f32]) {
        let d_out = mrl_dim.min(self.dim).min(out.len());
        let mut acc = vec![0i32; d_out];
        self.pool_tokens_into(tokens, d_out, &mut acc, &mut out[..d_out]);
    }

    fn pool_tokens_into(&self, tokens: &[u32], d_out: usize, acc: &mut [i32], out: &mut [f32]) -> bool {
        acc[..d_out].fill(0);
        let weights = self.weight_bytes();
        let stride = self.dim;
        let vocab = self.vocab;

        let mut count = 0usize;
        for &tok in tokens {
            let tid = tok as usize;
            if tid >= vocab {
                continue;
            }
            let row = &weights[tid * stride..tid * stride + d_out];
            for d in 0..d_out {
                acc[d] += (row[d] as i8) as i32;
            }
            count += 1;
        }

        if count == 0 {
            out[..d_out].fill(0.0);
            return false;
        }

        let inv_n = 1.0 / (count as f32);
        let scales = &self.scales[..d_out];
        let mut norm_sq = 0.0f32;
        for d in 0..d_out {
            let v = (acc[d] as f32) * scales[d] * inv_n;
            out[d] = v;
            norm_sq += v * v;
        }

        if norm_sq > 0.0 {
            let inv_norm = 1.0 / norm_sq.sqrt();
            for v in &mut out[..d_out] {
                *v *= inv_norm;
            }
            true
        } else {
            out[..d_out].fill(0.0);
            false
        }
    }

    /// Embed a single text string at MRL dimension `mrl_dim` (<= 1024).
    pub fn embed_text(&self, text: &str, mrl_dim: usize) -> Vec<f32> {
        let d_out = mrl_dim.min(self.dim);
        let tokens = self.tokenize(text);
        let mut out = vec![0.0f32; d_out];
        self.embed_tokens(&tokens, d_out, &mut out);
        out
    }

    /// Embed an RSS article with higher weight on title than body:
    /// `L2Norm(title_weight * L2Norm(mean(title)) + body_weight * L2Norm(mean(body)))`.
    ///
    /// Averaging title and body separately before blending guarantees that a 5,000-word
    /// body never drowns out a 10-word title.
    pub fn embed_article(&self, title: &str, body: &str, mrl_dim: usize) -> Vec<f32> {
        let d_out = mrl_dim.min(self.dim);
        let mut out = vec![0.0f32; d_out];
        let mut scratch = EmbedScratch::new(d_out);
        self.embed_article_into(title, body, d_out, &mut scratch, &mut out);
        out
    }

    pub fn embed_article_into(
        &self,
        title: &str,
        body: &str,
        mrl_dim: usize,
        scratch: &mut EmbedScratch,
        out: &mut [f32],
    ) {
        let d_out = mrl_dim.min(self.dim).min(out.len());
        scratch.ensure_dim(d_out);

        let title_tokens = self.tokenize(title);
        let body_capped = cap_chars(body, MAX_BODY_CHARS);
        let body_tokens = self.tokenize(body_capped);

        let has_title = self.pool_tokens_into(
            &title_tokens,
            d_out,
            &mut scratch.acc,
            &mut scratch.title_buf[..d_out],
        );
        let has_body = self.pool_tokens_into(
            &body_tokens,
            d_out,
            &mut scratch.acc,
            &mut scratch.body_buf[..d_out],
        );

        match (has_title, has_body) {
            (true, true) => {
                let tw = self.title_weight;
                let bw = self.body_weight;
                let mut norm_sq = 0.0f32;
                for d in 0..d_out {
                    let v = tw * scratch.title_buf[d] + bw * scratch.body_buf[d];
                    out[d] = v;
                    norm_sq += v * v;
                }
                if norm_sq > 0.0 {
                    let inv_norm = 1.0 / norm_sq.sqrt();
                    for v in &mut out[..d_out] {
                        *v *= inv_norm;
                    }
                }
            }
            (true, false) => {
                out[..d_out].copy_from_slice(&scratch.title_buf[..d_out]);
            }
            (false, true) => {
                out[..d_out].copy_from_slice(&scratch.body_buf[..d_out]);
            }
            (false, false) => {
                out[..d_out].fill(0.0);
            }
        }
    }

    /// Parallel batch embedding of `(title, body)` pairs using Rayon across all CPU cores.
    pub fn embed_articles_batch(&self, items: &[(String, String)], mrl_dim: usize) -> Vec<Vec<f32>> {
        let d_out = mrl_dim.min(self.dim);
        items
            .par_iter()
            .map_init(
                || EmbedScratch::new(d_out),
                |scratch, (title, body)| {
                    let mut out = vec![0.0f32; d_out];
                    self.embed_article_into(title, body, d_out, scratch, &mut out);
                    out
                },
            )
            .collect()
    }
}

pub struct EmbedScratch {
    acc: Vec<i32>,
    title_buf: Vec<f32>,
    body_buf: Vec<f32>,
}

impl EmbedScratch {
    pub fn new(dim: usize) -> Self {
        Self {
            acc: vec![0; dim],
            title_buf: vec![0.0; dim],
            body_buf: vec![0.0; dim],
        }
    }

    fn ensure_dim(&mut self, dim: usize) {
        if self.acc.len() < dim {
            self.acc.resize(dim, 0);
            self.title_buf.resize(dim, 0.0);
            self.body_buf.resize(dim, 0.0);
        }
    }
}

fn cap_chars(s: &str, max_chars: usize) -> &str {
    if s.len() <= max_chars {
        return s;
    }
    match s.char_indices().nth(max_chars) {
        Some((idx, _)) => &s[..idx],
        None => s,
    }
}

async fn download_file<F>(url: &str, dest: &Path, mut on_percent: F) -> Result<(), String>
where
    F: FnMut(u8),
{
    let client = reqwest::Client::builder()
        .user_agent("RataRSS/1.0 (lattice-retrieval)")
        .build()
        .map_err(|e| format!("Failed to build HTTP client: {e}"))?;

    let resp = client
        .get(url)
        .send()
        .await
        .map_err(|e| format!("Failed to download {url}: {e}"))?;

    if !resp.status().is_success() {
        return Err(format!("HTTP {} downloading {url}", resp.status()));
    }

    let total = resp.content_length().unwrap_or(0);
    let file = File::create(dest)
        .map_err(|e| format!("Failed to create {}: {e}", dest.display()))?;
    let mut writer = BufWriter::new(file);

    let mut downloaded: u64 = 0;
    let mut last_pct: u8 = 255;
    let mut stream = resp.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| format!("Stream error downloading {url}: {e}"))?;
        writer
            .write_all(&chunk)
            .map_err(|e| format!("Write error for {}: {e}", dest.display()))?;
        downloaded += chunk.len() as u64;
        if total > 0 {
            let pct = ((downloaded.saturating_mul(100)) / total).min(100) as u8;
            if pct != last_pct && (pct % 5 == 0 || pct == 100) {
                last_pct = pct;
                on_percent(pct);
            }
        }
    }
    writer
        .flush()
        .map_err(|e| format!("Flush error for {}: {e}", dest.display()))?;
    Ok(())
}

/// Convert Hugging Face `model.safetensors` (`[vocab, src_dim]` F32) to our compact
/// per-dimension `int8` binary table (`[dim]` f32 scales + `[vocab, dim]` i8 weights).
pub fn compact_safetensors_to_int8(
    safetensors_path: &Path,
    output_path: &Path,
    target_dim: usize,
) -> Result<(usize, usize), String> {
    let file = File::open(safetensors_path)
        .map_err(|e| format!("Failed to open {}: {e}", safetensors_path.display()))?;
    let mmap = unsafe {
        Mmap::map(&file)
            .map_err(|e| format!("Failed to mmap {}: {e}", safetensors_path.display()))?
    };

    let tensors = SafeTensors::deserialize(&mmap)
        .map_err(|e| format!("Failed to parse safetensors: {e}"))?;

    let tensor = tensors
        .tensor("embedding.weight")
        .or_else(|_| {
            let names = tensors.names();
            if names.len() == 1 {
                tensors.tensor(names[0])
            } else {
                Err(safetensors::SafeTensorError::TensorNotFound(
                    "embedding.weight".to_string(),
                ))
            }
        })
        .map_err(|e| format!("Could not find embedding weight tensor: {e}"))?;

    if tensor.dtype() != safetensors::Dtype::F32 {
        return Err(format!("Expected F32 weights, got {:?}", tensor.dtype()));
    }
    let shape = tensor.shape();
    if shape.len() != 2 {
        return Err(format!("Expected 2D weight tensor, got shape {shape:?}"));
    }
    let vocab = shape[0];
    let src_dim = shape[1];
    let dim = target_dim.min(src_dim);

    let raw = tensor.data();
    if raw.len() != vocab * src_dim * 4 {
        return Err("Unexpected tensor byte length".to_string());
    }

    // Reinterpret little-endian f32 bytes safely without alignment assumptions.
    let mut fp32 = Vec::with_capacity(vocab * src_dim);
    for chunk in raw.chunks_exact(4) {
        fp32.push(f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
    }

    let out_file = File::create(output_path)
        .map_err(|e| format!("Failed to create {}: {e}", output_path.display()))?;
    let mut writer = BufWriter::new(out_file);
    write_compacted_int8_from_fp32(&fp32, vocab, src_dim, dim, &mut writer)?;
    writer
        .flush()
        .map_err(|e| format!("Failed to flush {}: {e}", output_path.display()))?;

    Ok((vocab, dim))
}

fn write_compacted_int8_from_fp32<W: Write>(
    fp32: &[f32],
    vocab: usize,
    src_dim: usize,
    dim: usize,
    writer: &mut W,
) -> Result<(), String> {
    // 1. Per-dimension symmetric max-abs scale (matches ErikKaum/lattice int8_dim).
    let mut amax = vec![0.0f32; dim];
    for row in 0..vocab {
        let base = row * src_dim;
        for d in 0..dim {
            let a = fp32[base + d].abs();
            if a > amax[d] {
                amax[d] = a;
            }
        }
    }

    let scales: Vec<f32> = amax
        .iter()
        .map(|&a| (a / 127.0).max(f32::MIN_POSITIVE))
        .collect();
    let inv_scales: Vec<f32> = scales.iter().map(|&s| 1.0 / s).collect();

    // 2. Write 32-byte header.
    let mut header = [0u8; WEIGHTS_HEADER_LEN];
    header[0..8].copy_from_slice(WEIGHTS_MAGIC);
    header[8..12].copy_from_slice(&WEIGHTS_VERSION.to_le_bytes());
    header[12..16].copy_from_slice(&(vocab as u32).to_le_bytes());
    header[16..20].copy_from_slice(&(dim as u32).to_le_bytes());
    writer
        .write_all(&header)
        .map_err(|e| format!("Failed writing header: {e}"))?;

    // 3. Write per-dimension scales.
    for &s in &scales {
        writer
            .write_all(&s.to_le_bytes())
            .map_err(|e| format!("Failed writing scales: {e}"))?;
    }

    // 4. Quantize and write row-major i8 matrix.
    let mut row_buf = vec![0u8; dim];
    for row in 0..vocab {
        let base = row * src_dim;
        for d in 0..dim {
            let q = (fp32[base + d] * inv_scales[d])
                .round()
                .clamp(-127.0, 127.0) as i8;
            row_buf[d] = q as u8;
        }
        writer
            .write_all(&row_buf)
            .map_err(|e| format!("Failed writing quantized row: {e}"))?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_tokenizer() -> Tokenizer {
        let json = r#"{
            "version": "1.0",
            "model": {
                "type": "WordLevel",
                "vocab": {"[UNK]": 0, "rust": 1, "systems": 2, "cooking": 3, "pasta": 4},
                "unk_token": "[UNK]"
            },
            "pre_tokenizer": {"type": "Whitespace"}
        }"#;
        Tokenizer::from_bytes(json.as_bytes()).unwrap()
    }

    #[test]
    fn title_weighted_higher_than_body() {
        let dim = 8;
        let vocab = 5;
        let mut w = vec![0.0f32; vocab * dim];
        // "rust" / "systems" live in dims 0..4; "cooking" / "pasta" live in dims 4..8.
        w[1 * dim + 0] = 1.0;
        w[2 * dim + 1] = 1.0;
        w[3 * dim + 4] = 1.0;
        w[4 * dim + 5] = 1.0;

        let embedder = LatticeEmbedder::from_fp32_weights(test_tokenizer(), &w, vocab, dim).unwrap();

        let v_rust = embedder.embed_text("rust", dim);
        let v_cooking = embedder.embed_text("cooking", dim);
        // Long body of 100 "cooking pasta" tokens should still be dominated by the "rust" title!
        let long_body = "cooking pasta ".repeat(50);
        let v_doc = embedder.embed_article("rust", &long_body, dim);

        let sim_title: f32 = v_doc.iter().zip(&v_rust).map(|(a, b)| a * b).sum();
        let sim_body: f32 = v_doc.iter().zip(&v_cooking).map(|(a, b)| a * b).sum();
        assert!(
            sim_title > sim_body,
            "expected title similarity ({sim_title}) > body similarity ({sim_body})"
        );
        let norm: f32 = v_doc.iter().map(|x| x * x).sum::<f32>().sqrt();
        assert!((norm - 1.0).abs() < 1e-5);
    }

    #[test]
    fn mrl_prefix_truncation_and_empty_handling() {
        let dim = 16;
        let vocab = 5;
        let mut w = vec![0.0f32; vocab * dim];
        for d in 0..dim {
            w[1 * dim + d] = (d as f32 + 1.0) * 0.1;
        }
        let embedder = LatticeEmbedder::from_fp32_weights(test_tokenizer(), &w, vocab, dim).unwrap();
        let v8 = embedder.embed_article("rust", "", 8);
        assert_eq!(v8.len(), 8);
        let norm: f32 = v8.iter().map(|x| x * x).sum::<f32>().sqrt();
        assert!((norm - 1.0).abs() < 1e-5);

        let empty = embedder.embed_article("", "", 8);
        assert!(empty.iter().all(|&x| x == 0.0));
    }
}
