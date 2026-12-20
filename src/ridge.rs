use crate::config::AppConfig;
use crate::embedding_db::Int8EmbeddingDb;
use crate::simd;
use chrono::Utc;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};

/// Rating `1..=9` normalized to `[0.0, 1.0]` (`1 -> 0.0`, `5 -> 0.5`, `9 -> 1.0`).
#[inline]
pub fn normalize_rating(rating: u8) -> f64 {
    ((rating.clamp(1, 9) - 1) as f64) / 8.0
}

/// Empirical Bayes prior strength (equivalent pseudo-count) for feed/author target shrinkage.
pub const DEFAULT_EB_PRIOR_M: f64 = 5.0;

/// Perform a full exact Cholesky Ridge retrain every N online ratings (refreshing `λ`,
/// length standardization, and LOO Empirical Bayes priors); intermediate ratings use
/// O(d²) Recursive Least Squares (RLS) / Sherman–Morrison updates on `P_t = G_t(λ)^{-1}`.
pub const DEFAULT_FULL_RETRAIN_INTERVAL: usize = 10;

fn default_full_retrain_interval() -> usize {
    DEFAULT_FULL_RETRAIN_INTERVAL
}

const LEN_FEATURE_SCALE: f64 = 0.25;
const NUM_META_FEATURES: usize = 4; // [z_len, z_len_sq, source_eb, author_eb]
const LAMBDA_GRID: [f64; 6] = [0.05, 0.25, 1.0, 5.0, 25.0, 100.0];
const RLS_MAGIC: &[u8; 8] = b"RATARLS1";
const RLS_FORMAT_VERSION: u32 = 1;
const RLS_MAX_DIM: usize = 16384;

#[derive(Debug, Clone)]
pub struct ArticleMeta {
    pub id: String,
    pub feed_id: String,
    pub author: Option<String>,
    pub char_count: usize,
}

#[derive(Debug, Clone)]
pub struct TrainingExample {
    pub meta: ArticleMeta,
    /// Explicit user rating `1..=9`, normalized to `[0.0, 1.0]`.
    pub rating: u8,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RidgeConfig {
    /// MRL dimension to train on (`<= embedding_db.dim()`). Default: `1024`.
    pub mrl_dim: usize,
    /// Explicit regularization strength; `None` selects best lambda via exact LOOCV / GCV.
    pub fixed_lambda: Option<f64>,
    /// Empirical Bayes shrinkage pseudo-count for source & author priors (default `5.0`).
    pub eb_prior_m: f64,
    /// Run a full exact Cholesky Ridge refit every N online rating events (default `10`);
    /// intermediate ratings update `P_t = G_t(λ)^{-1}` in O(d²) via Sherman–Morrison RLS.
    #[serde(default = "default_full_retrain_interval")]
    pub full_retrain_interval: usize,
}

impl Default for RidgeConfig {
    fn default() -> Self {
        Self {
            mrl_dim: 1024,
            fixed_lambda: None,
            eb_prior_m: DEFAULT_EB_PRIOR_M,
            full_retrain_interval: DEFAULT_FULL_RETRAIN_INTERVAL,
        }
    }
}

/// Fitted linear scorer combining MRL document embeddings with compact metadata features:
/// - `emb_weights`: `[emb_dim]` weights over the title-weighted `erikkaum/lattice-retrieval` vector
/// - `w_len`, `w_len_sq`: standardized `log1p(char_count)` and its square (captures monotonic or sweet-spot length)
/// - `w_source_eb`, `w_author_eb`: weights on Empirical Bayes shrunk feed & author residuals (2 scalars total, zero collisions)
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RidgeModel {
    pub emb_dim: usize,
    pub emb_weights: Vec<f32>,
    pub w_len: f32,
    pub w_len_sq: f32,
    pub w_source_eb: f32,
    pub w_author_eb: f32,
    pub bias: f32,

    // Standardization and Empirical Bayes lookup tables learned during training.
    pub len_mean: f64,
    pub len_std: f64,
    pub global_mean_y: f64,
    pub source_priors: HashMap<String, f32>,
    pub author_priors: HashMap<String, f32>,

    // Training diagnostics.
    pub lambda: f64,
    pub trained_count: usize,
    pub cv_mse: Option<f64>,
    pub trained_at: i64,
    /// Number of online RLS / Sherman–Morrison updates applied since the last full exact Ridge fit.
    #[serde(default)]
    pub rls_updates_since_full: usize,
}

#[allow(dead_code)]
impl RidgeModel {
    pub fn default_path() -> PathBuf {
        AppConfig::get_data_dir().join("ridge_model.json")
    }

    /// Sidecar binary path holding the persisted `RlsState` (`P_t = G_t(λ)^{-1}`) for `model_path`.
    pub fn rls_state_path(model_path: &Path) -> PathBuf {
        model_path.with_extension("rls")
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("Failed to create model dir {}: {e}", parent.display()))?;
        }
        let json = serde_json::to_string(self)
            .map_err(|e| format!("Failed to serialize ridge model: {e}"))?;
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, json).map_err(|e| format!("Failed to write {}: {e}", tmp.display()))?;
        fs::rename(&tmp, path).map_err(|e| format!("Failed to finalize {}: {e}", path.display()))?;
        Ok(())
    }

    pub fn load(path: &Path) -> Result<Self, String> {
        let data = fs::read_to_string(path)
            .map_err(|e| format!("Failed to read {}: {e}", path.display()))?;
        serde_json::from_str(&data).map_err(|e| format!("Failed to parse ridge model: {e}"))
    }

    /// Predict normalized relevance score in `[0.0, 1.0]` for one article using its stored `int8` embedding.
    pub fn predict_with_db(&self, db: &Int8EmbeddingDb, meta: &ArticleMeta) -> Option<f32> {
        let emb_dot = db.dot_f32(&meta.id, &self.emb_weights)?;
        Some(self.combine_score(emb_dot, meta))
    }

    /// Predict normalized relevance score in `[0.0, 1.0]` given a raw `f32` embedding slice.
    pub fn predict_with_vec(&self, emb: &[f32], meta: &ArticleMeta) -> f32 {
        let d = self.emb_dim.min(emb.len());
        let dot = simd::dot_f32(&emb[..d], &self.emb_weights[..d]);
        self.combine_score(dot, meta)
    }

    #[inline]
    fn combine_score(&self, emb_dot: f32, meta: &ArticleMeta) -> f32 {
        let (f_len, f_len_sq) = length_features(meta.char_count, self.len_mean, self.len_std);
        let src_eb = self.source_priors.get(&meta.feed_id).copied().unwrap_or(0.0);
        let auth_eb = meta
            .author
            .as_deref()
            .and_then(normalize_author)
            .and_then(|a| self.author_priors.get(&a).copied())
            .unwrap_or(0.0);

        let raw = emb_dot
            + self.w_len * (f_len as f32)
            + self.w_len_sq * (f_len_sq as f32)
            + self.w_source_eb * src_eb
            + self.w_author_eb * auth_eb
            + self.bias;
        raw.clamp(0.0, 1.0)
    }

    /// Score a batch of articles in parallel against the memory-mapped `int8` embedding database.
    pub fn score_batch(&self, db: &Int8EmbeddingDb, metas: &[ArticleMeta]) -> Vec<(String, f32)> {
        metas
            .par_iter()
            .filter_map(|meta| {
                let score = self.predict_with_db(db, meta)?;
                Some((meta.id.clone(), score))
            })
            .collect()
    }
}

/// Snapshot of a single rated article's target and Empirical Bayes features as currently
/// represented in `G_t(λ)`, enabling exact O(d²) re-rating and rank-1 downdates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RatedEntry {
    pub y: f64,
    pub src_eb: f64,
    pub auth_eb: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnlineUpdateKind {
    /// Fast O(d²) Recursive Least Squares / Sherman–Morrison rank-1 update of `P_t = G_t(λ)^{-1}`.
    RlsShermanMorrison,
    /// Full exact closed-form Cholesky Ridge refit (dual LOOCV or primal GCV) + fresh `P_t`.
    FullRidge,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RlsStepOutcome {
    /// Applied in O(d²) via Sherman–Morrison; `model` and `RlsState` updated in place.
    Applied,
    /// Rating did not change the embedded training set (article not embedded or identical rating).
    Unchanged,
    /// Interval reached, state incompatible, or downdate ill-conditioned: caller should run full Ridge.
    NeedsFullRetrain,
}

/// Persistent Recursive Least Squares (RLS) state for O(d²) online Ridge regression.
///
/// Maintains the exact inverse regularized Gram matrix
/// `P_t = G_t(λ)^{-1} = (Φ_t^T Φ_t + diag(λ, ..., λ, 0))^{-1}` in `ℝ^{(d+1)×(d+1)}`
/// (with an unpenalized intercept in the last coordinate) alongside `θ_t = [w_t; b_t]`.
/// Each intermediate rating updates `P_t` and `θ_t` in O(d²) via Sherman–Morrison,
/// while every `cfg.full_retrain_interval` ratings (default 10) performs a full exact
/// Cholesky Ridge refit to refresh `λ`, metadata standardization, EB priors, and `P_t`.
#[derive(Debug, Clone)]
pub struct RlsState {
    pub emb_dim: usize,
    /// Augmented feature dimension `emb_dim + NUM_META_FEATURES + 1` (includes unpenalized bias).
    pub dim: usize,
    pub lambda: f64,
    /// Symmetric positive-definite `P_t = G_t(λ)^{-1}` stored row-major (`dim × dim`).
    pub p_inv: Vec<f64>,
    /// Augmented parameter vector `[w_emb..., w_len, w_len_sq, w_source_eb, w_author_eb, bias]`.
    pub theta: Vec<f64>,
    /// Number of online RLS updates applied since the last full exact Ridge fit.
    pub updates_since_full: usize,
    /// Timestamp matching `RidgeModel::trained_at` to detect out-of-band full retrains.
    pub model_trained_at: i64,
    /// Exact `(y, src_eb, auth_eb)` per rated article currently represented in `G_t(λ)`.
    pub rated_targets: HashMap<String, RatedEntry>,
}

impl RlsState {
    pub fn is_compatible_with(&self, model: &RidgeModel) -> bool {
        let expected_dim = model.emb_dim + NUM_META_FEATURES + 1;
        self.emb_dim == model.emb_dim
            && self.dim == expected_dim
            && self.p_inv.len() == expected_dim * expected_dim
            && self.theta.len() == expected_dim
            && self.lambda > 0.0
            && self.lambda.is_finite()
            && (self.lambda - model.lambda).abs() <= 1e-12 * model.lambda.abs().max(1.0)
            && self.updates_since_full == model.rls_updates_since_full
            && self.model_trained_at == model.trained_at
            && self.rated_targets.len() == model.trained_count
            && !self.rated_targets.is_empty()
    }

    /// Persist `RlsState` as a compact atomic binary file (packed lower triangle of `P_t`).
    pub fn save(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("Failed to create RLS dir {}: {e}", parent.display()))?;
        }
        let tmp = path.with_extension("rls.tmp");
        {
            let file = File::create(&tmp)
                .map_err(|e| format!("Failed to create {}: {e}", tmp.display()))?;
            let mut w = BufWriter::new(file);

            w.write_all(RLS_MAGIC)
                .map_err(|e| format!("Write RLS magic: {e}"))?;
            w.write_all(&RLS_FORMAT_VERSION.to_le_bytes())
                .map_err(|e| format!("Write RLS version: {e}"))?;
            w.write_all(&(self.emb_dim as u32).to_le_bytes())
                .map_err(|e| format!("Write RLS emb_dim: {e}"))?;
            w.write_all(&(self.dim as u32).to_le_bytes())
                .map_err(|e| format!("Write RLS dim: {e}"))?;
            w.write_all(&self.lambda.to_le_bytes())
                .map_err(|e| format!("Write RLS lambda: {e}"))?;
            w.write_all(&(self.updates_since_full as u64).to_le_bytes())
                .map_err(|e| format!("Write RLS updates: {e}"))?;
            w.write_all(&self.model_trained_at.to_le_bytes())
                .map_err(|e| format!("Write RLS trained_at: {e}"))?;
            w.write_all(&(self.rated_targets.len() as u32).to_le_bytes())
                .map_err(|e| format!("Write RLS rated count: {e}"))?;

            for &val in &self.theta {
                w.write_all(&val.to_le_bytes())
                    .map_err(|e| format!("Write RLS theta: {e}"))?;
            }

            for (id, entry) in &self.rated_targets {
                let id_bytes = id.as_bytes();
                w.write_all(&(id_bytes.len() as u32).to_le_bytes())
                    .map_err(|e| format!("Write RLS id len: {e}"))?;
                w.write_all(id_bytes)
                    .map_err(|e| format!("Write RLS id: {e}"))?;
                w.write_all(&entry.y.to_le_bytes())
                    .map_err(|e| format!("Write RLS y: {e}"))?;
                w.write_all(&entry.src_eb.to_le_bytes())
                    .map_err(|e| format!("Write RLS src_eb: {e}"))?;
                w.write_all(&entry.auth_eb.to_le_bytes())
                    .map_err(|e| format!("Write RLS auth_eb: {e}"))?;
            }

            // Store packed lower triangle (r, c <= r) since P_t is symmetric.
            let dim = self.dim;
            for r in 0..dim {
                let base = r * dim;
                for c in 0..=r {
                    w.write_all(&self.p_inv[base + c].to_le_bytes())
                        .map_err(|e| format!("Write RLS P_t: {e}"))?;
                }
            }

            w.flush().map_err(|e| format!("Flush RLS file: {e}"))?;
        }
        fs::rename(&tmp, path)
            .map_err(|e| format!("Failed to finalize {}: {e}", path.display()))?;
        Ok(())
    }

    /// Load a persisted `RlsState` binary file and unpack symmetric `P_t`.
    pub fn load(path: &Path) -> Result<Self, String> {
        let file = File::open(path)
            .map_err(|e| format!("Failed to open {}: {e}", path.display()))?;
        let mut r = BufReader::new(file);

        let mut magic = [0u8; 8];
        r.read_exact(&mut magic)
            .map_err(|e| format!("Read RLS magic: {e}"))?;
        if &magic != RLS_MAGIC {
            return Err("Invalid RLS state file magic".to_string());
        }

        let version = read_u32_le(&mut r)?;
        if version != RLS_FORMAT_VERSION {
            return Err(format!("Unsupported RLS state format version {version}"));
        }
        let emb_dim = read_u32_le(&mut r)? as usize;
        let dim = read_u32_le(&mut r)? as usize;
        if emb_dim == 0 || dim != emb_dim + NUM_META_FEATURES + 1 || dim > RLS_MAX_DIM {
            return Err(format!("Invalid RLS dimensions: emb_dim={emb_dim}, dim={dim}"));
        }
        let lambda = read_f64_le(&mut r)?;
        if !lambda.is_finite() || lambda <= 0.0 {
            return Err(format!("Invalid RLS lambda: {lambda}"));
        }
        let updates_since_full = read_u64_le(&mut r)? as usize;
        let model_trained_at = read_i64_le(&mut r)?;
        let rated_count = read_u32_le(&mut r)? as usize;

        let mut theta = vec![0.0f64; dim];
        for v in &mut theta {
            *v = read_f64_le(&mut r)?;
            if !v.is_finite() {
                return Err("Non-finite value in RLS theta".to_string());
            }
        }

        let mut rated_targets = HashMap::with_capacity(rated_count);
        for _ in 0..rated_count {
            let id_len = read_u32_le(&mut r)? as usize;
            if id_len > 65536 {
                return Err("Invalid RLS article id length".to_string());
            }
            let mut id_buf = vec![0u8; id_len];
            r.read_exact(&mut id_buf)
                .map_err(|e| format!("Read RLS article id: {e}"))?;
            let id = String::from_utf8(id_buf)
                .map_err(|e| format!("Invalid UTF-8 in RLS article id: {e}"))?;
            let y = read_f64_le(&mut r)?;
            let src_eb = read_f64_le(&mut r)?;
            let auth_eb = read_f64_le(&mut r)?;
            if !y.is_finite() || !src_eb.is_finite() || !auth_eb.is_finite() {
                return Err("Non-finite value in RLS rated entry".to_string());
            }
            rated_targets.insert(id, RatedEntry { y, src_eb, auth_eb });
        }

        let mut p_inv = vec![0.0f64; dim * dim];
        for row in 0..dim {
            for col in 0..=row {
                let val = read_f64_le(&mut r)?;
                if !val.is_finite() {
                    return Err("Non-finite value in RLS P_t matrix".to_string());
                }
                p_inv[row * dim + col] = val;
                p_inv[col * dim + row] = val;
            }
            if p_inv[row * dim + row] <= 0.0 {
                return Err("Non-positive diagonal in RLS P_t matrix".to_string());
            }
        }

        Ok(Self {
            emb_dim,
            dim,
            lambda,
            p_inv,
            theta,
            updates_since_full,
            model_trained_at,
            rated_targets,
        })
    }

    /// Apply one online rating event in O(d²) using Sherman–Morrison on `P_t = G_t(λ)^{-1}`.
    ///
    /// - New rating (`None -> Some(r)`): rank-1 Sherman–Morrison add (`P_{t+1} = P_t - u u^T / α`).
    /// - Re-rating (`Some(old) -> Some(r)`): `G_t(λ)` is unchanged; `θ` updates via `P_t φ Δy`.
    /// - Clear rating (`Some(old) -> None`): rank-1 Sherman–Morrison downdate when well-conditioned,
    ///   otherwise signals `NeedsFullRetrain`.
    /// - Every `cfg.full_retrain_interval` rating changes (default 10): signals `NeedsFullRetrain`
    ///   so the caller performs a full exact Cholesky Ridge refit.
    pub fn apply_rating_update(
        &mut self,
        model: &mut RidgeModel,
        db: &Int8EmbeddingDb,
        meta: &ArticleMeta,
        new_rating: Option<u8>,
        cfg: &RidgeConfig,
    ) -> RlsStepOutcome {
        if !self.is_compatible_with(model) {
            return RlsStepOutcome::NeedsFullRetrain;
        }

        let Some(emb) = db.get_f32(&meta.id, Some(self.emb_dim)) else {
            return RlsStepOutcome::Unchanged;
        };

        let new_y = new_rating.and_then(|r| {
            if (1..=9).contains(&r) {
                Some(normalize_rating(r))
            } else {
                None
            }
        });
        let existing = self.rated_targets.get(&meta.id).copied();

        match (existing, new_y) {
            (None, None) => return RlsStepOutcome::Unchanged,
            (Some(old), Some(y_new)) if (y_new - old.y).abs() < 1e-12 => {
                return RlsStepOutcome::Unchanged;
            }
            _ => {}
        }

        // Every N real rating changes (default 10), trigger a full exact Ridge refit.
        let interval = cfg.full_retrain_interval.max(1);
        if self.updates_since_full + 1 >= interval {
            return RlsStepOutcome::NeedsFullRetrain;
        }

        let (f_len, f_len_sq) = length_features(meta.char_count, model.len_mean, model.len_std);

        match (existing, new_y) {
            (None, Some(y)) => {
                let src_eb = model
                    .source_priors
                    .get(&meta.feed_id)
                    .copied()
                    .unwrap_or(0.0) as f64;
                let auth_eb = meta
                    .author
                    .as_deref()
                    .and_then(normalize_author)
                    .and_then(|a| model.author_priors.get(&a).copied())
                    .unwrap_or(0.0) as f64;

                let phi = self.build_phi(&emb, f_len, f_len_sq, src_eb, auth_eb);
                let u = self.matvec_p(&phi);
                let alpha = 1.0 + dot_slice(&phi, &u);
                if !alpha.is_finite() || alpha <= 1e-12 {
                    return RlsStepOutcome::NeedsFullRetrain;
                }
                let pred = dot_slice(&phi, &self.theta);
                let err = y - pred;
                let inv_alpha = 1.0 / alpha;

                simd::axpy_f64(&mut self.theta, &u, inv_alpha * err);
                if !self.theta.iter().all(|v| v.is_finite()) || !self.rank1_update_p(&u, -inv_alpha)
                {
                    return RlsStepOutcome::NeedsFullRetrain;
                }

                self.rated_targets
                    .insert(meta.id.clone(), RatedEntry { y, src_eb, auth_eb });
            }
            (Some(old), Some(y_new)) => {
                let phi = self.build_phi(&emb, f_len, f_len_sq, old.src_eb, old.auth_eb);
                let u = self.matvec_p(&phi);
                let dy = y_new - old.y;
                simd::axpy_f64(&mut self.theta, &u, dy);
                if !self.theta.iter().all(|v| v.is_finite()) {
                    return RlsStepOutcome::NeedsFullRetrain;
                }

                self.rated_targets.insert(
                    meta.id.clone(),
                    RatedEntry {
                        y: y_new,
                        src_eb: old.src_eb,
                        auth_eb: old.auth_eb,
                    },
                );
            }
            (Some(old), None) => {
                if self.rated_targets.len() <= 1 {
                    return RlsStepOutcome::NeedsFullRetrain;
                }
                let phi = self.build_phi(&emb, f_len, f_len_sq, old.src_eb, old.auth_eb);
                let u = self.matvec_p(&phi);
                let alpha = 1.0 - dot_slice(&phi, &u);
                if !alpha.is_finite() || alpha <= 1e-3 {
                    return RlsStepOutcome::NeedsFullRetrain;
                }
                let pred = dot_slice(&phi, &self.theta);
                let err = old.y - pred;
                let inv_alpha = 1.0 / alpha;

                simd::axpy_f64(&mut self.theta, &u, -(inv_alpha * err));
                if !self.theta.iter().all(|v| v.is_finite()) || !self.rank1_update_p(&u, inv_alpha)
                {
                    return RlsStepOutcome::NeedsFullRetrain;
                }

                self.rated_targets.remove(&meta.id);
            }
            (None, None) => unreachable!(),
        }

        self.updates_since_full += 1;
        let now = Utc::now().timestamp();
        self.model_trained_at = now;
        self.sync_model(model, now);
        RlsStepOutcome::Applied
    }

    fn build_phi(
        &self,
        emb: &[f32],
        f_len: f64,
        f_len_sq: f64,
        src_eb: f64,
        auth_eb: f64,
    ) -> Vec<f64> {
        let mut phi = vec![0.0f64; self.dim];
        for i in 0..self.emb_dim {
            phi[i] = emb[i] as f64;
        }
        phi[self.emb_dim] = f_len;
        phi[self.emb_dim + 1] = f_len_sq;
        phi[self.emb_dim + 2] = src_eb;
        phi[self.emb_dim + 3] = auth_eb;
        phi[self.emb_dim + 4] = 1.0;
        phi
    }

    /// Compute `u = P_t φ` in O(d²) using 4-row register-blocked SIMD FMA (parallelized
    /// across row slabs for large dimensions where `P_t` exceeds L1/L2 cache).
    fn matvec_p(&self, phi: &[f64]) -> Vec<f64> {
        let dim = self.dim;
        let mut u = vec![0.0f64; dim];
        if dim >= 256 {
            const SLAB_ROWS: usize = 64;
            u.par_chunks_mut(SLAB_ROWS)
                .enumerate()
                .for_each(|(slab_idx, out_slab)| {
                    let start_row = slab_idx * SLAB_ROWS;
                    let n_rows = out_slab.len();
                    let mat_slab =
                        &self.p_inv[start_row * dim..(start_row + n_rows) * dim];
                    simd::matvec_rows_f64(mat_slab, phi, dim, out_slab);
                });
        } else {
            simd::matvec_rows_f64(&self.p_inv, phi, dim, &mut u);
        }
        u
    }

    /// Symmetric rank-1 update `P_{t+1} = P_t + coeff * u u^T` in O(d²).
    ///
    /// Scales `v = sqrt(|coeff|) * u` and applies `P[i, j] = fma(±v[i], v[j], P[i, j])`
    /// using 4-row register-blocked SIMD FMA across parallel row slabs (`dim >= 256`).
    /// Because IEEE-754 FMA multiplication is commutative (`v[i] * v[j] == v[j] * v[i]`),
    /// this preserves bit-for-bit symmetry in a single sequential streaming pass without
    /// strided scatter writes.
    fn rank1_update_p(&mut self, u: &[f64], coeff: f64) -> bool {
        let dim = self.dim;
        let scale = coeff.abs().sqrt();
        if !scale.is_finite() {
            return false;
        }
        let sign = if coeff < 0.0 { -1.0 } else { 1.0 };
        let v: Vec<f64> = u.iter().map(|&x| x * scale).collect();
        let row_scales: Vec<f64> = v.iter().map(|&x| sign * x).collect();

        if dim >= 256 {
            const SLAB_ROWS: usize = 64;
            let slab_elems = SLAB_ROWS * dim;
            self.p_inv
                .par_chunks_mut(slab_elems)
                .enumerate()
                .for_each(|(slab_idx, mat_slab)| {
                    let start_row = slab_idx * SLAB_ROWS;
                    let n_rows = mat_slab.len() / dim;
                    simd::rank1_rows_f64(
                        mat_slab,
                        &v,
                        &row_scales[start_row..start_row + n_rows],
                        dim,
                    );
                });
        } else {
            simd::rank1_rows_f64(&mut self.p_inv, &v, &row_scales, dim);
        }

        for i in 0..dim {
            let diag = self.p_inv[i * dim + i];
            if !diag.is_finite() || diag <= 0.0 {
                return false;
            }
        }
        true
    }

    fn sync_model(&self, model: &mut RidgeModel, trained_at: i64) {
        let d = self.emb_dim;
        model.emb_weights.resize(d, 0.0);
        for i in 0..d {
            model.emb_weights[i] = self.theta[i] as f32;
        }
        model.w_len = self.theta[d] as f32;
        model.w_len_sq = self.theta[d + 1] as f32;
        model.w_source_eb = self.theta[d + 2] as f32;
        model.w_author_eb = self.theta[d + 3] as f32;
        model.bias = self.theta[d + 4] as f32;
        model.trained_count = self.rated_targets.len();
        model.rls_updates_since_full = self.updates_since_full;
        model.trained_at = trained_at;
    }
}

/// Fit a Ridge Regression model exclusively from explicitly labeled articles (`1..=9` normalized to `[0, 1]`).
#[allow(dead_code)]
pub fn train_ridge(
    db: &Int8EmbeddingDb,
    examples: &[TrainingExample],
    cfg: &RidgeConfig,
) -> Result<RidgeModel, String> {
    let (model, _) = train_ridge_core(db, examples, cfg, false)?;
    Ok(model)
}

/// Fit a full exact Ridge Regression model and also construct the exact RLS inverse Gram matrix
/// `P_t = G_t(λ)^{-1}` for subsequent O(d²) Sherman–Morrison online updates.
pub fn train_ridge_with_rls(
    db: &Int8EmbeddingDb,
    examples: &[TrainingExample],
    cfg: &RidgeConfig,
) -> Result<(RidgeModel, RlsState), String> {
    let (model, rls) = train_ridge_core(db, examples, cfg, true)?;
    Ok((
        model,
        rls.ok_or_else(|| "Internal error: expected RLS state from full Ridge fit".to_string())?,
    ))
}

fn train_ridge_core(
    db: &Int8EmbeddingDb,
    examples: &[TrainingExample],
    cfg: &RidgeConfig,
    build_rls: bool,
) -> Result<(RidgeModel, Option<RlsState>), String> {
    let emb_dim = cfg.mrl_dim.min(db.dim());
    if emb_dim == 0 {
        return Err("Embedding dimension must be > 0".to_string());
    }

    struct ResolvedRow {
        id: String,
        emb: Vec<f32>,
        feed_id: String,
        author: Option<String>,
        char_count: usize,
        y: f64,
    }

    let mut rows = Vec::new();
    for ex in examples {
        if !(1..=9).contains(&ex.rating) {
            continue;
        }
        let Some(emb) = db.get_f32(&ex.meta.id, Some(emb_dim)) else {
            continue;
        };
        rows.push(ResolvedRow {
            id: ex.meta.id.clone(),
            emb,
            feed_id: ex.meta.feed_id.clone(),
            author: ex.meta.author.as_deref().and_then(normalize_author),
            char_count: ex.meta.char_count,
            y: normalize_rating(ex.rating),
        });
    }

    let n = rows.len();
    if n == 0 {
        return Err(
            "No embedded labeled articles available for training. Embed articles and rate a few (1-9) first."
                .to_string(),
        );
    }

    // 1. Global mean y and log1p(char_count) standardization stats.
    let global_mean_y: f64 = rows.iter().map(|r| r.y).sum::<f64>() / (n as f64);

    let log_lens: Vec<f64> = rows
        .iter()
        .map(|r| (r.char_count as f64).ln_1p())
        .collect();
    let len_mean = log_lens.iter().sum::<f64>() / (n as f64);
    let len_var = log_lens
        .iter()
        .map(|&l| (l - len_mean).powi(2))
        .sum::<f64>()
        / (n as f64);
    let len_std = len_var.sqrt().max(1e-3);

    // 2. Aggregate sums per feed_id and per author for leak-free Leave-One-Out EB priors.
    let mut src_stats: HashMap<String, (f64, f64)> = HashMap::new(); // (sum_y, count)
    let mut auth_stats: HashMap<String, (f64, f64)> = HashMap::new();
    for r in &rows {
        let e = src_stats.entry(r.feed_id.clone()).or_insert((0.0, 0.0));
        e.0 += r.y;
        e.1 += 1.0;
        if let Some(ref a) = r.author {
            let ea = auth_stats.entry(a.clone()).or_insert((0.0, 0.0));
            ea.0 += r.y;
            ea.1 += 1.0;
        }
    }

    let m = cfg.eb_prior_m.max(0.1);
    let source_priors: HashMap<String, f32> = src_stats
        .iter()
        .map(|(k, &(sy, sw))| {
            let shrunk = (sy + m * global_mean_y) / (sw + m) - global_mean_y;
            (k.clone(), shrunk as f32)
        })
        .collect();
    let author_priors: HashMap<String, f32> = auth_stats
        .iter()
        .map(|(k, &(sy, sw))| {
            let shrunk = (sy + m * global_mean_y) / (sw + m) - global_mean_y;
            (k.clone(), shrunk as f32)
        })
        .collect();

    // 3. Assemble dense feature matrix X (n × d_total) using LOO EB priors to prevent target leakage.
    let d_total = emb_dim + NUM_META_FEATURES;
    let mut x_raw = vec![0.0f64; n * d_total];
    let mut x_mean = vec![0.0f64; d_total];
    let mut rated_targets = if build_rls {
        HashMap::with_capacity(n)
    } else {
        HashMap::new()
    };

    for (i, r) in rows.iter().enumerate() {
        let base = i * d_total;
        for d in 0..emb_dim {
            x_raw[base + d] = r.emb[d] as f64;
        }
        let (f_len, f_len_sq) = length_features(r.char_count, len_mean, len_std);
        let (sy, sw) = src_stats[&r.feed_id];
        let loo_sw = (sw - 1.0).max(0.0);
        let loo_sy = sy - r.y;
        let src_eb = (loo_sy + m * global_mean_y) / (loo_sw + m) - global_mean_y;

        let auth_eb = match r.author.as_ref() {
            Some(a) => {
                let (asy, asw) = auth_stats[a];
                let loo_asw = (asw - 1.0).max(0.0);
                let loo_asy = asy - r.y;
                (loo_asy + m * global_mean_y) / (loo_asw + m) - global_mean_y
            }
            None => 0.0,
        };

        x_raw[base + emb_dim] = f_len;
        x_raw[base + emb_dim + 1] = f_len_sq;
        x_raw[base + emb_dim + 2] = src_eb;
        x_raw[base + emb_dim + 3] = auth_eb;

        if build_rls {
            rated_targets.insert(
                r.id.clone(),
                RatedEntry {
                    y: r.y,
                    src_eb,
                    auth_eb,
                },
            );
        }

        for d in 0..d_total {
            x_mean[d] += x_raw[base + d];
        }
    }
    for m_val in &mut x_mean {
        *m_val /= n as f64;
    }

    // Center X and y so the intercept b is unpenalized.
    let mut x_tilde = vec![0.0f64; n * d_total];
    let mut y_tilde = vec![0.0f64; n];
    for (i, r) in rows.iter().enumerate() {
        y_tilde[i] = r.y - global_mean_y;
        let base = i * d_total;
        for d in 0..d_total {
            x_tilde[base + d] = x_raw[base + d] - x_mean[d];
        }
    }

    let trained_at = Utc::now().timestamp();

    // If all ratings are identical (zero variance), weights are identically 0 and bias = global_mean_y,
    // but we still build the exact P_t = G_t(λ)^{-1} so subsequent RLS updates are exact.
    let y_var: f64 = rows
        .iter()
        .map(|r| (r.y - global_mean_y).powi(2))
        .sum::<f64>()
        / (n as f64);
    if n < 2 || y_var < 1e-12 {
        let lambda = cfg.fixed_lambda.unwrap_or(1.0).max(1e-6);
        let rls = if build_rls {
            let a_inv = if n == 1 {
                scaled_identity(d_total, 1.0 / lambda)
            } else if n < d_total {
                dual_inverse_gram(&x_tilde, n, d_total, lambda)?
            } else {
                primal_inverse_gram(&x_tilde, n, d_total, lambda)?
            };
            let p_inv = assemble_augmented_inverse(&a_inv, &x_mean, n, d_total);
            let mut theta = vec![0.0f64; d_total + 1];
            theta[d_total] = global_mean_y;
            Some(RlsState {
                emb_dim,
                dim: d_total + 1,
                lambda,
                p_inv,
                theta,
                updates_since_full: 0,
                model_trained_at: trained_at,
                rated_targets,
            })
        } else {
            None
        };

        return Ok((
            RidgeModel {
                emb_dim,
                emb_weights: vec![0.0; emb_dim],
                w_len: 0.0,
                w_len_sq: 0.0,
                w_source_eb: 0.0,
                w_author_eb: 0.0,
                bias: global_mean_y as f32,
                len_mean,
                len_std,
                global_mean_y,
                source_priors,
                author_priors,
                lambda,
                trained_count: n,
                cv_mse: Some(0.0),
                trained_at,
                rls_updates_since_full: 0,
            },
            rls,
        ));
    }

    // 4. Solve via Dual (n < d_total) or Primal (n >= d_total) Cholesky + exact LOOCV/GCV lambda search.
    let lambdas: Vec<f64> = match cfg.fixed_lambda {
        Some(l) => vec![l.max(1e-6)],
        None => LAMBDA_GRID.to_vec(),
    };

    let (w, best_lambda, best_cv_mse, a_inv_opt) = if n < d_total {
        let (w, best_lambda, best_cv_mse, best_l) =
            solve_dual_with_loocv(&x_tilde, &y_tilde, n, d_total, &lambdas)?;
        let a_inv = if build_rls {
            Some(woodbury_inverse_from_dual_cholesky(
                &best_l,
                &x_tilde,
                n,
                d_total,
                best_lambda,
            ))
        } else {
            None
        };
        (w, best_lambda, best_cv_mse, a_inv)
    } else {
        let (w, best_lambda, best_cv_mse, best_l) =
            solve_primal_with_gcv(&x_tilde, &y_tilde, n, d_total, &lambdas)?;
        let a_inv = if build_rls {
            Some(cholesky_full_inverse(&best_l, d_total))
        } else {
            None
        };
        (w, best_lambda, best_cv_mse, a_inv)
    };

    // Recover unpenalized intercept: b = y_mean - w^T x_mean.
    let mut wx_mean = 0.0f64;
    for d in 0..d_total {
        wx_mean += w[d] * x_mean[d];
    }
    let bias = global_mean_y - wx_mean;

    let rls = a_inv_opt.map(|a_inv| {
        let p_inv = assemble_augmented_inverse(&a_inv, &x_mean, n, d_total);
        let mut theta = Vec::with_capacity(d_total + 1);
        theta.extend_from_slice(&w);
        theta.push(bias);
        RlsState {
            emb_dim,
            dim: d_total + 1,
            lambda: best_lambda,
            p_inv,
            theta,
            updates_since_full: 0,
            model_trained_at: trained_at,
            rated_targets,
        }
    });

    let emb_weights: Vec<f32> = w[..emb_dim].iter().map(|&v| v as f32).collect();

    Ok((
        RidgeModel {
            emb_dim,
            emb_weights,
            w_len: w[emb_dim] as f32,
            w_len_sq: w[emb_dim + 1] as f32,
            w_source_eb: w[emb_dim + 2] as f32,
            w_author_eb: w[emb_dim + 3] as f32,
            bias: bias as f32,
            len_mean,
            len_std,
            global_mean_y,
            source_priors,
            author_priors,
            lambda: best_lambda,
            trained_count: n,
            cv_mse: Some(best_cv_mse),
            trained_at,
            rls_updates_since_full: 0,
        },
        rls,
    ))
}

#[inline]
fn dot_slice(a: &[f64], b: &[f64]) -> f64 {
    simd::dot_f64(a, b)
}

fn scaled_identity(d: usize, diag_val: f64) -> Vec<f64> {
    let mut m = vec![0.0f64; d * d];
    for i in 0..d {
        m[i * d + i] = diag_val;
    }
    m
}

/// Assemble the exact augmented inverse Gram matrix `P_t = G_t(λ)^{-1}` in `ℝ^{(d+1)×(d+1)}`
/// for unpenalized intercept via Schur complement:
/// ```text
/// P_t = [ A^{-1}            , -A^{-1} x_mean                  ]
///       [ -x_mean^T A^{-1}  , 1/n + x_mean^T A^{-1} x_mean    ]
/// ```
/// where `A = X_tilde^T X_tilde + λ I_d`.
fn assemble_augmented_inverse(a_inv: &[f64], x_mean: &[f64], n: usize, d: usize) -> Vec<f64> {
    let dim = d + 1;
    let mut p = vec![0.0f64; dim * dim];
    let mut v = vec![0.0f64; d];

    for r in 0..d {
        let a_row = &a_inv[r * d..(r + 1) * d];
        let p_row = &mut p[r * dim..r * dim + d];
        p_row.copy_from_slice(a_row);
        v[r] = dot_slice(a_row, x_mean);
    }

    let mut x_v = 0.0f64;
    for r in 0..d {
        let neg_vr = -v[r];
        p[r * dim + d] = neg_vr;
        p[d * dim + r] = neg_vr;
        x_v += x_mean[r] * v[r];
    }
    p[d * dim + d] = (1.0 / (n as f64)) + x_v;
    p
}

/// Compute `A^{-1} = (X_tilde^T X_tilde + λ I_d)^{-1}` via Woodbury identity in O(n d²)
/// given the Cholesky factor `L` of `K + λ I_n = X_tilde X_tilde^T + λ I_n`:
/// `A^{-1} = (1/λ)(I_d - U^T U)` where `L U = X_tilde`.
fn woodbury_inverse_from_dual_cholesky(
    l: &[f64],
    x_tilde: &[f64],
    n: usize,
    d: usize,
    lambda: f64,
) -> Vec<f64> {
    let mut u = vec![0.0f64; n * d];
    for i in 0..n {
        let x_row = &x_tilde[i * d..(i + 1) * d];
        let l_row = &l[i * n..i * n + i];
        let (u_prev, u_tail) = u.split_at_mut(i * d);
        let u_i = &mut u_tail[..d];
        u_i.copy_from_slice(x_row);
        for k in 0..i {
            let lik = l_row[k];
            if lik != 0.0 {
                let u_k = &u_prev[k * d..(k + 1) * d];
                simd::axpy_f64(u_i, u_k, -lik);
            }
        }
        let inv_diag = 1.0 / l[i * n + i];
        for val in u_i.iter_mut() {
            *val *= inv_diag;
        }
    }

    let mut u_t = vec![0.0f64; d * n];
    for i in 0..n {
        let u_row = &u[i * d..(i + 1) * d];
        for col in 0..d {
            u_t[col * n + i] = u_row[col];
        }
    }

    let inv_lambda = 1.0 / lambda;
    let rows: Vec<Vec<f64>> = (0..d)
        .into_par_iter()
        .map(|r| {
            let ur = &u_t[r * n..(r + 1) * n];
            let mut row = vec![0.0f64; r + 1];
            for c in 0..=r {
                let uc = &u_t[c * n..(c + 1) * n];
                let dot = simd::dot_f64(ur, uc);
                row[c] = if r == c {
                    (1.0 - dot) * inv_lambda
                } else {
                    -dot * inv_lambda
                };
            }
            row
        })
        .collect();

    let mut a_inv = vec![0.0f64; d * d];
    for (r, row) in rows.into_iter().enumerate() {
        for c in 0..=r {
            let val = row[c];
            a_inv[r * d + c] = val;
            a_inv[c * d + r] = val;
        }
    }
    a_inv
}

/// Compute `A^{-1} = (L L^T)^{-1} = L^{-T} L^{-1}` in parallel given lower-triangular `L` (`d × d`).
fn cholesky_full_inverse(l: &[f64], d: usize) -> Vec<f64> {
    let m_cols: Vec<Vec<f64>> = (0..d)
        .into_par_iter()
        .map(|j| {
            let mut col = vec![0.0f64; d];
            col[j] = 1.0 / l[j * d + j];
            for i in (j + 1)..d {
                let row = &l[i * d + j..i * d + i];
                let s = -simd::dot_f64(row, &col[j..i]);
                col[i] = s / l[i * d + i];
            }
            col
        })
        .collect();

    let rows: Vec<Vec<f64>> = (0..d)
        .into_par_iter()
        .map(|r| {
            let mr = &m_cols[r][r..d];
            let mut row = vec![0.0f64; r + 1];
            for c in 0..=r {
                let mc = &m_cols[c][r..d];
                row[c] = simd::dot_f64(mr, mc);
            }
            row
        })
        .collect();

    let mut a_inv = vec![0.0f64; d * d];
    for (r, row) in rows.into_iter().enumerate() {
        for c in 0..=r {
            let val = row[c];
            a_inv[r * d + c] = val;
            a_inv[c * d + r] = val;
        }
    }
    a_inv
}

fn dual_inverse_gram(x_tilde: &[f64], n: usize, d: usize, lambda: f64) -> Result<Vec<f64>, String> {
    let mut k_mat = vec![0.0f64; n * n];
    for i in 0..n {
        let xi = &x_tilde[i * d..(i + 1) * d];
        for j in 0..=i {
            let xj = &x_tilde[j * d..(j + 1) * d];
            let dot = dot_slice(xi, xj);
            k_mat[i * n + j] = dot;
            k_mat[j * n + i] = dot;
        }
        k_mat[i * n + i] += lambda;
    }
    let l = cholesky_lower(&k_mat, n)
        .ok_or_else(|| "Cholesky factorization failed building dual P_t".to_string())?;
    Ok(woodbury_inverse_from_dual_cholesky(&l, x_tilde, n, d, lambda))
}

fn primal_inverse_gram(
    x_tilde: &[f64],
    n: usize,
    d: usize,
    lambda: f64,
) -> Result<Vec<f64>, String> {
    let chunk_size = (n / rayon::current_num_threads().max(1)).max(64);
    let mut gram = (0..n)
        .into_par_iter()
        .chunks(chunk_size)
        .map(|chunk| {
            let mut g_local = vec![0.0f64; d * d];
            for i in chunk {
                let xi = &x_tilde[i * d..(i + 1) * d];
                for row in 0..d {
                    let xr = xi[row];
                    let g_row = &mut g_local[row * d..row * d + row + 1];
                    simd::axpy_f64(g_row, &xi[..=row], xr);
                }
            }
            g_local
        })
        .reduce(
            || vec![0.0f64; d * d],
            |mut g1, g2| {
                for i in 0..g1.len() {
                    g1[i] += g2[i];
                }
                g1
            },
        );
    for row in 0..d {
        for col in 0..row {
            gram[col * d + row] = gram[row * d + col];
        }
        gram[row * d + row] += lambda;
    }
    let l = cholesky_lower(&gram, d)
        .ok_or_else(|| "Cholesky factorization failed building primal P_t".to_string())?;
    Ok(cholesky_full_inverse(&l, d))
}

fn read_u32_le<R: Read>(r: &mut R) -> Result<u32, String> {
    let mut buf = [0u8; 4];
    r.read_exact(&mut buf)
        .map_err(|e| format!("Read RLS u32: {e}"))?;
    Ok(u32::from_le_bytes(buf))
}

fn read_u64_le<R: Read>(r: &mut R) -> Result<u64, String> {
    let mut buf = [0u8; 8];
    r.read_exact(&mut buf)
        .map_err(|e| format!("Read RLS u64: {e}"))?;
    Ok(u64::from_le_bytes(buf))
}

fn read_i64_le<R: Read>(r: &mut R) -> Result<i64, String> {
    let mut buf = [0u8; 8];
    r.read_exact(&mut buf)
        .map_err(|e| format!("Read RLS i64: {e}"))?;
    Ok(i64::from_le_bytes(buf))
}

fn read_f64_le<R: Read>(r: &mut R) -> Result<f64, String> {
    let mut buf = [0u8; 8];
    r.read_exact(&mut buf)
        .map_err(|e| format!("Read RLS f64: {e}"))?;
    Ok(f64::from_le_bytes(buf))
}

#[inline]
fn length_features(char_count: usize, len_mean: f64, len_std: f64) -> (f64, f64) {
    let z = (((char_count as f64).ln_1p() - len_mean) / len_std).clamp(-4.0, 4.0);
    (z * LEN_FEATURE_SCALE, (z * z / 4.0) * LEN_FEATURE_SCALE)
}

fn normalize_author(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_lowercase())
    }
}

/// Dual solver for `n < d`: computes `K = X X^T` once, solves `(K + λI) c = y` via Cholesky,
/// and evaluates exact LOOCV MSE `mean((c_i / ((K + λI)^-1)_ii)^2)`.
/// Returns `(w, best_lambda, best_mse, best_cholesky_l)`.
fn solve_dual_with_loocv(
    x: &[f64],
    y: &[f64],
    n: usize,
    d: usize,
    lambdas: &[f64],
) -> Result<(Vec<f64>, f64, f64, Vec<f64>), String> {
    // Compute symmetric kernel matrix K = X X^T (n × n).
    let mut k_mat = vec![0.0f64; n * n];
    for i in 0..n {
        let xi = &x[i * d..(i + 1) * d];
        for j in 0..=i {
            let xj = &x[j * d..(j + 1) * d];
            let dot = simd::dot_f64(xi, xj);
            k_mat[i * n + j] = dot;
            k_mat[j * n + i] = dot;
        }
    }

    let mut best_lambda = lambdas[0];
    let mut best_mse = f64::INFINITY;
    let mut best_c = vec![0.0f64; n];
    let mut best_l = Vec::new();

    let mut a = vec![0.0f64; n * n];
    for &lambda in lambdas {
        a.copy_from_slice(&k_mat);
        for i in 0..n {
            a[i * n + i] += lambda;
        }
        let Some(l) = cholesky_lower(&a, n) else {
            continue;
        };
        let c = cholesky_solve(&l, y, n);

        let mse = if lambdas.len() > 1 {
            let diag_inv = cholesky_inv_diag(&l, n);
            let mut sum_sq = 0.0f64;
            for i in 0..n {
                let denom = diag_inv[i].max(1e-12);
                let loo_err = c[i] / denom;
                sum_sq += loo_err * loo_err;
            }
            sum_sq / (n as f64)
        } else {
            // Single fixed lambda: compute training MSE for reporting.
            let mut sum_sq = 0.0f64;
            for i in 0..n {
                let err = lambda * c[i];
                sum_sq += err * err;
            }
            sum_sq / (n as f64)
        };

        if mse < best_mse {
            best_mse = mse;
            best_lambda = lambda;
            best_c = c;
            best_l = l;
        }
    }

    if !best_mse.is_finite() {
        return Err("Cholesky factorization failed for all candidate lambdas".to_string());
    }

    // Recover primal weights: w = X^T c.
    let mut w = vec![0.0f64; d];
    for i in 0..n {
        let ci = best_c[i];
        let xi = &x[i * d..(i + 1) * d];
        simd::axpy_f64(&mut w, xi, ci);
    }

    Ok((w, best_lambda, best_mse, best_l))
}

/// Primal solver for `n >= d`: computes `G = X^T X` (d × d) and `r = X^T y` once in parallel,
/// solves `(G + λI) w = r` via Cholesky, and picks `λ` via Generalized Cross-Validation (GCV).
/// Returns `(w, best_lambda, best_gcv, best_cholesky_l)`.
fn solve_primal_with_gcv(
    x: &[f64],
    y: &[f64],
    n: usize,
    d: usize,
    lambdas: &[f64],
) -> Result<(Vec<f64>, f64, f64, Vec<f64>), String> {
    // Parallelize accumulation of G = X^T X and r = X^T y across chunks of rows.
    let chunk_size = (n / rayon::current_num_threads().max(1)).max(64);
    let (gram, rhs) = (0..n)
        .into_par_iter()
        .chunks(chunk_size)
        .map(|chunk| {
            let mut g_local = vec![0.0f64; d * d];
            let mut r_local = vec![0.0f64; d];
            for i in chunk {
                let xi = &x[i * d..(i + 1) * d];
                let yi = y[i];
                simd::axpy_f64(&mut r_local, xi, yi);
                for row in 0..d {
                    let xr = xi[row];
                    let g_row = &mut g_local[row * d..row * d + row + 1];
                    simd::axpy_f64(g_row, &xi[..=row], xr);
                }
            }
            (g_local, r_local)
        })
        .reduce(
            || (vec![0.0f64; d * d], vec![0.0f64; d]),
            |(mut g1, mut r1), (g2, r2)| {
                for i in 0..g1.len() {
                    g1[i] += g2[i];
                }
                for i in 0..r1.len() {
                    r1[i] += r2[i];
                }
                (g1, r1)
            },
        );

    let mut g_sym = gram;
    for row in 0..d {
        for col in 0..row {
            g_sym[col * d + row] = g_sym[row * d + col];
        }
    }

    let y_norm_sq: f64 = y.iter().map(|&v| v * v).sum();
    let mut best_lambda = lambdas[0];
    let mut best_gcv = f64::INFINITY;
    let mut best_w = vec![0.0f64; d];
    let mut best_l = Vec::new();
    let mut a = vec![0.0f64; d * d];

    for &lambda in lambdas {
        a.copy_from_slice(&g_sym);
        for i in 0..d {
            a[i * d + i] += lambda;
        }
        let Some(l) = cholesky_lower(&a, d) else {
            continue;
        };
        let w = cholesky_solve(&l, &rhs, d);

        // Compute residual sum of squares cleanly via ||Xw - y||^2 = w^T G w - 2 w^T r + y^T y.
        let w_r = simd::dot_f64(&w, &rhs);
        let mut w_g_w = 0.0f64;
        for row in 0..d {
            let g_row = &g_sym[row * d..(row + 1) * d];
            w_g_w += w[row] * simd::dot_f64(g_row, &w);
        }
        let rss = (w_g_w - 2.0 * w_r + y_norm_sq).max(0.0);

        let score = if lambdas.len() > 1 {
            // Effective degrees of freedom: df = d - lambda * trace((G + lambda I)^-1).
            let tr_inv = cholesky_inv_trace(&l, d);
            let df = ((d as f64) - lambda * tr_inv + 1.0).clamp(1.0, (n as f64) - 0.5);
            let denom = (1.0 - df / (n as f64)).max(1e-6);
            (rss / (n as f64)) / (denom * denom)
        } else {
            rss / (n as f64)
        };

        if score < best_gcv {
            best_gcv = score;
            best_lambda = lambda;
            best_w = w;
            best_l = l;
        }
    }

    if !best_gcv.is_finite() {
        return Err("Cholesky factorization failed for all candidate lambdas".to_string());
    }

    Ok((best_w, best_lambda, best_gcv, best_l))
}

/// Lower-triangular Cholesky decomposition `A = L L^T` for symmetric positive-definite `n × n`.
fn cholesky_lower(a: &[f64], n: usize) -> Option<Vec<f64>> {
    let mut l = vec![0.0f64; n * n];
    for i in 0..n {
        let i_off = i * n;
        for j in 0..=i {
            let j_off = j * n;
            let dot = if j > 0 {
                simd::dot_f64(&l[i_off..i_off + j], &l[j_off..j_off + j])
            } else {
                0.0
            };
            let sum = a[i_off + j] - dot;
            if i == j {
                if sum <= 1e-15 || !sum.is_finite() {
                    return None;
                }
                l[i_off + j] = sum.sqrt();
            } else {
                l[i_off + j] = sum / l[j_off + j];
            }
        }
    }
    Some(l)
}

/// Solve `L L^T x = b` given lower-triangular `L` using contiguous SIMD forward/backward passes.
fn cholesky_solve(l: &[f64], b: &[f64], n: usize) -> Vec<f64> {
    let mut x = vec![0.0f64; n];
    // Forward substitution: L y = b (contiguous row dot products).
    for i in 0..n {
        let dot = if i > 0 {
            simd::dot_f64(&l[i * n..i * n + i], &x[..i])
        } else {
            0.0
        };
        x[i] = (b[i] - dot) / l[i * n + i];
    }

    // Backward substitution: L^T x = y in outer-product form so reads from L are contiguous rows.
    for j in (0..n).rev() {
        let xj = x[j] / l[j * n + j];
        x[j] = xj;
        if j > 0 {
            simd::axpy_f64(&mut x[..j], &l[j * n..j * n + j], -xj);
        }
    }
    x
}

/// Compute diagonal of `(L L^T)^{-1} = L^{-T} L^{-1}`, where `diag[j] = sum_{i >= j} (L^{-1})_{i, j}^2`.
fn cholesky_inv_diag(l: &[f64], n: usize) -> Vec<f64> {
    let mut diag = vec![0.0f64; n];
    let mut col = vec![0.0f64; n];
    for j in 0..n {
        col[j] = 1.0 / l[j * n + j];
        let mut sum_sq = col[j] * col[j];
        for i in (j + 1)..n {
            let s = -simd::dot_f64(&l[i * n + j..i * n + i], &col[j..i]);
            let val = s / l[i * n + i];
            col[i] = val;
            sum_sq += val * val;
        }
        diag[j] = sum_sq;
    }
    diag
}

fn cholesky_inv_trace(l: &[f64], n: usize) -> f64 {
    (0..n)
        .into_par_iter()
        .map(|j| {
            let mut col = vec![0.0f64; n - j];
            col[0] = 1.0 / l[j * n + j];
            let mut sum_sq = col[0] * col[0];
            for i in (j + 1)..n {
                let s = -simd::dot_f64(&l[i * n + j..i * n + i], &col[..i - j]);
                let val = s / l[i * n + i];
                col[i - j] = val;
                sum_sq += val * val;
            }
            sum_sq
        })
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    fn temp_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ratarss-ridge-{label}-{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn rating_normalization_bounds() {
        assert!((normalize_rating(1) - 0.0).abs() < 1e-12);
        assert!((normalize_rating(5) - 0.5).abs() < 1e-12);
        assert!((normalize_rating(9) - 1.0).abs() < 1e-12);
    }

    #[test]
    fn dual_and_primal_learns_content_length_and_source() {
        let dir = temp_dir("learn");
        let dim = 32;
        let mut db = Int8EmbeddingDb::open(&dir, dim, "test-ridge").unwrap();

        let mut examples = Vec::new();
        let mut items: Vec<(String, Vec<f32>)> = Vec::new();

        // Topic A (dims 0..8) + long articles from "fav-feed" -> rated 9
        // Topic B (dims 8..16) + short articles from "spam-feed" -> rated 1
        // Topic C (dims 16..24) + medium articles -> rated 5
        for i in 0..40 {
            let id = format!("art-{i}");
            let mut v = vec![0.0f32; dim];
            let (feed_id, author, char_count, rating) = if i < 15 {
                v[i % 4] = 1.0;
                ("fav-feed".to_string(), Some("Alice".to_string()), 6000 + i * 100, 9)
            } else if i < 30 {
                v[8 + (i % 4)] = 1.0;
                ("spam-feed".to_string(), Some("Bob".to_string()), 150 + i * 5, 1)
            } else {
                v[16 + (i % 4)] = 1.0;
                ("neutral-feed".to_string(), None, 1500, 5)
            };
            items.push((id.clone(), v));
            examples.push(TrainingExample {
                meta: ArticleMeta {
                    id,
                    feed_id,
                    author,
                    char_count,
                },
                rating,
            });
        }

        // Also add two unseen test articles to the embedding DB.
        let mut v_good = vec![0.0f32; dim];
        v_good[0] = 1.0;
        let mut v_bad = vec![0.0f32; dim];
        v_bad[8] = 1.0;
        items.push(("test-good".to_string(), v_good));
        items.push(("test-bad".to_string(), v_bad));

        let refs: Vec<(&str, &[f32])> = items.iter().map(|(k, v)| (k.as_str(), v.as_slice())).collect();
        db.put_batch(&refs).unwrap();

        // Test primal path (n = 40 >= d_total = 36).
        let cfg = RidgeConfig {
            mrl_dim: dim,
            ..Default::default()
        };
        let model = train_ridge(&db, &examples, &cfg).unwrap();
        assert_eq!(model.trained_count, 40);

        let good_score = model
            .predict_with_db(
                &db,
                &ArticleMeta {
                    id: "test-good".to_string(),
                    feed_id: "fav-feed".to_string(),
                    author: Some("Alice".to_string()),
                    char_count: 6500,
                },
            )
            .unwrap();
        let bad_score = model
            .predict_with_db(
                &db,
                &ArticleMeta {
                    id: "test-bad".to_string(),
                    feed_id: "spam-feed".to_string(),
                    author: Some("Bob".to_string()),
                    char_count: 180,
                },
            )
            .unwrap();

        assert!(
            good_score > 0.8 && bad_score < 0.2,
            "expected strong separation: good={good_score}, bad={bad_score}"
        );

        // Verify source & author priors were captured without dimensionality blow-up.
        assert!(*model.source_priors.get("fav-feed").unwrap() > 0.0);
        assert!(*model.source_priors.get("spam-feed").unwrap() < 0.0);
        assert!(*model.author_priors.get("alice").unwrap() > 0.0);

        // Verify dual path (n < d_total) agrees closely on identical data & fixed lambda.
        let sub_examples = &examples[..20];
        let fixed_cfg = RidgeConfig {
            mrl_dim: dim,
            fixed_lambda: Some(1.0),
            ..Default::default()
        };
        let dual_model = train_ridge(&db, sub_examples, &fixed_cfg).unwrap();
        let dg = dual_model
            .predict_with_db(
                &db,
                &ArticleMeta {
                    id: "test-good".to_string(),
                    feed_id: "fav-feed".to_string(),
                    author: Some("Alice".to_string()),
                    char_count: 6500,
                },
            )
            .unwrap();
        let dbad = dual_model
            .predict_with_db(
                &db,
                &ArticleMeta {
                    id: "test-bad".to_string(),
                    feed_id: "spam-feed".to_string(),
                    author: Some("Bob".to_string()),
                    char_count: 180,
                },
            )
            .unwrap();
        assert!(dg > 0.75 && dbad < 0.25, "dual path failed: dg={dg}, dbad={dbad}");

        // Model JSON save/load roundtrip.
        let model_path = dir.join("ridge.json");
        model.save(&model_path).unwrap();
        let loaded = RidgeModel::load(&model_path).unwrap();
        assert_eq!(loaded.emb_dim, model.emb_dim);
        assert!((loaded.bias - model.bias).abs() < 1e-6);

        let _ = fs::remove_dir_all(&dir);
    }

    fn synthetic_unit_vec(dim: usize, seed: u64) -> Vec<f32> {
        let mut s = seed.wrapping_add(1);
        let mut v = Vec::with_capacity(dim);
        let mut norm_sq = 0.0f32;
        for _ in 0..dim {
            s = s
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let f = (((s >> 33) as i32) as f32) / (i32::MAX as f32);
            v.push(f);
            norm_sq += f * f;
        }
        let inv = 1.0 / norm_sq.sqrt();
        for x in &mut v {
            *x *= inv;
        }
        v
    }

    /// Reconstruct exact `G_t(λ) = Σ φ_i φ_i^T + diag(λ, ..., λ, 0)` and `r_t = Σ φ_i y_i`
    /// directly from `RlsState::rated_targets`, then verify `G_t(λ) * P_t == I` and
    /// `G_t(λ) * θ_t == r_t` plus exact symmetry of `P_t`.
    fn assert_rls_exact_against_direct_gram(
        db: &Int8EmbeddingDb,
        model: &RidgeModel,
        rls: &RlsState,
        metas_by_id: &HashMap<String, ArticleMeta>,
        tol: f64,
    ) {
        let dim = rls.dim;
        let d_total = dim - 1;
        let mut g = vec![0.0f64; dim * dim];
        for i in 0..d_total {
            g[i * dim + i] = rls.lambda;
        }
        let mut rhs = vec![0.0f64; dim];

        for (id, entry) in &rls.rated_targets {
            let meta = &metas_by_id[id];
            let emb = db.get_f32(id, Some(rls.emb_dim)).unwrap();
            let (f_len, f_len_sq) = length_features(meta.char_count, model.len_mean, model.len_std);
            let phi = rls.build_phi(&emb, f_len, f_len_sq, entry.src_eb, entry.auth_eb);
            for r in 0..dim {
                rhs[r] += phi[r] * entry.y;
                for c in 0..dim {
                    g[r * dim + c] += phi[r] * phi[c];
                }
            }
        }

        // 1. Exact symmetry of P_t.
        for r in 0..dim {
            for c in 0..r {
                assert_eq!(
                    rls.p_inv[r * dim + c],
                    rls.p_inv[c * dim + r],
                    "P_t not bit-for-bit symmetric at ({r}, {c})"
                );
            }
        }

        // 2. G_t(λ) * P_t == I_{dim}.
        let mut max_inv_err = 0.0f64;
        for r in 0..dim {
            for c in 0..dim {
                let mut prod = 0.0f64;
                for k in 0..dim {
                    prod += g[r * dim + k] * rls.p_inv[k * dim + c];
                }
                let expected = if r == c { 1.0 } else { 0.0 };
                max_inv_err = max_inv_err.max((prod - expected).abs());
            }
        }
        assert!(
            max_inv_err < tol,
            "G_t(λ) P_t != I: max error = {max_inv_err:e} (tol = {tol:e})"
        );

        // 3. θ_t == G_t(λ)^{-1} r_t (solved independently via direct Cholesky).
        let l = cholesky_lower(&g, dim).expect("direct Gram Cholesky must succeed");
        let theta_exact = cholesky_solve(&l, &rhs, dim);
        let max_theta_err = rls
            .theta
            .iter()
            .zip(&theta_exact)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0f64, f64::max);
        assert!(
            max_theta_err < tol,
            "θ_t != exact Ridge solution: max error = {max_theta_err:e} (tol = {tol:e})"
        );
    }

    #[test]
    fn rls_inverse_gram_is_exact_across_all_regimes() {
        let dir = temp_dir("rls-regimes");
        let dim = 16; // d_total = 20, augmented dim = 21
        let mut db = Int8EmbeddingDb::open(&dir, dim, "test-rls-regimes").unwrap();

        let mut items = Vec::new();
        let mut examples = Vec::new();
        let mut metas_by_id = HashMap::new();
        for i in 0..32 {
            let id = format!("doc-{i}");
            let v = synthetic_unit_vec(dim, i as u64 + 100);
            let meta = ArticleMeta {
                id: id.clone(),
                feed_id: format!("feed-{}", i % 3),
                author: if i % 2 == 0 {
                    Some(format!("Author-{}", i % 4))
                } else {
                    None
                },
                char_count: 300 + i * 250,
            };
            let rating = ((i * 3) % 9 + 1) as u8;
            items.push((id.clone(), v));
            metas_by_id.insert(id, meta.clone());
            examples.push(TrainingExample { meta, rating });
        }
        let refs: Vec<(&str, &[f32])> = items.iter().map(|(k, v)| (k.as_str(), v.as_slice())).collect();
        db.put_batch(&refs).unwrap();

        let cfg = RidgeConfig {
            mrl_dim: dim,
            fixed_lambda: Some(1.5),
            ..Default::default()
        };

        // 1. Single example (n = 1).
        let (m1, r1) = train_ridge_with_rls(&db, &examples[..1], &cfg).unwrap();
        assert_rls_exact_against_direct_gram(&db, &m1, &r1, &metas_by_id, 1e-10);

        // 2. Zero-variance ratings (n = 4, all rated 9).
        let mut const_ex = examples[..4].to_vec();
        for ex in &mut const_ex {
            ex.rating = 9;
        }
        let (mc, rc) = train_ridge_with_rls(&db, &const_ex, &cfg).unwrap();
        assert_rls_exact_against_direct_gram(&db, &mc, &rc, &metas_by_id, 1e-10);

        // 3. Dual regime (n = 10 < d_total = 20, Woodbury inverse).
        let (md, rd) = train_ridge_with_rls(&db, &examples[..10], &cfg).unwrap();
        assert_rls_exact_against_direct_gram(&db, &md, &rd, &metas_by_id, 1e-10);

        // 4. Primal regime (n = 30 >= d_total = 20, Cholesky full inverse).
        let (mp, rp) = train_ridge_with_rls(&db, &examples[..30], &cfg).unwrap();
        assert_rls_exact_against_direct_gram(&db, &mp, &rp, &metas_by_id, 1e-10);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rls_sherman_morrison_matches_exact_batch_ridge_for_add_update_and_clear() {
        let dir = temp_dir("rls-sm-exact");
        let dim = 16; // d_total = 20
        let mut db = Int8EmbeddingDb::open(&dir, dim, "test-rls-sm").unwrap();

        let mut items = Vec::new();
        let mut examples = Vec::new();
        let mut metas_by_id = HashMap::new();
        for i in 0..45 {
            let id = format!("art-{i}");
            let v = synthetic_unit_vec(dim, i as u64 + 777);
            let meta = ArticleMeta {
                id: id.clone(),
                feed_id: format!("feed-{}", i % 4),
                author: Some(format!("Writer-{}", i % 5)),
                char_count: 500 + (i * 197) % 5000,
            };
            let rating = ((i * 5 + 2) % 9 + 1) as u8;
            items.push((id.clone(), v));
            metas_by_id.insert(id, meta.clone());
            examples.push(TrainingExample { meta, rating });
        }
        let refs: Vec<(&str, &[f32])> = items.iter().map(|(k, v)| (k.as_str(), v.as_slice())).collect();
        db.put_batch(&refs).unwrap();

        let cfg = RidgeConfig {
            mrl_dim: dim,
            fixed_lambda: Some(0.75),
            full_retrain_interval: 10,
            ..Default::default()
        };

        // Start in dual regime (n = 15 < d_total = 20) and cross into primal (n = 24 > 20) via 9 RLS steps!
        let (mut model, mut rls) = train_ridge_with_rls(&db, &examples[..15], &cfg).unwrap();
        for step in 0..9 {
            let ex = &examples[15 + step];
            let outcome = rls.apply_rating_update(&mut model, &db, &ex.meta, Some(ex.rating), &cfg);
            assert_eq!(outcome, RlsStepOutcome::Applied);
            assert_eq!(rls.updates_since_full, step + 1);
            assert_eq!(model.rls_updates_since_full, step + 1);
            assert_rls_exact_against_direct_gram(&db, &model, &rls, &metas_by_id, 1e-9);
        }

        // The 10th rating must request a full exact Ridge refit.
        let ex10 = &examples[24];
        let outcome10 = rls.apply_rating_update(&mut model, &db, &ex10.meta, Some(ex10.rating), &cfg);
        assert_eq!(outcome10, RlsStepOutcome::NeedsFullRetrain);

        // Now start in primal regime (n = 25 >= 20), test: add, re-rate existing, clear existing (downdate).
        let (mut model_p, mut rls_p) = train_ridge_with_rls(&db, &examples[..25], &cfg).unwrap();
        assert_rls_exact_against_direct_gram(&db, &model_p, &rls_p, &metas_by_id, 1e-10);

        // Add 3 new ratings.
        for i in 25..28 {
            let ex = &examples[i];
            assert_eq!(
                rls_p.apply_rating_update(&mut model_p, &db, &ex.meta, Some(ex.rating), &cfg),
                RlsStepOutcome::Applied
            );
            assert_rls_exact_against_direct_gram(&db, &model_p, &rls_p, &metas_by_id, 1e-9);
        }

        // Re-rate an existing article from its old rating to a different rating.
        let target_ex = &examples[3];
        let alt_rating = if target_ex.rating == 9 { 2 } else { 9 };
        assert_eq!(
            rls_p.apply_rating_update(&mut model_p, &db, &target_ex.meta, Some(alt_rating), &cfg),
            RlsStepOutcome::Applied
        );
        assert_rls_exact_against_direct_gram(&db, &model_p, &rls_p, &metas_by_id, 1e-9);

        // Re-pressing the exact same rating must be a no-op.
        let prev_steps = rls_p.updates_since_full;
        assert_eq!(
            rls_p.apply_rating_update(&mut model_p, &db, &target_ex.meta, Some(alt_rating), &cfg),
            RlsStepOutcome::Unchanged
        );
        assert_eq!(rls_p.updates_since_full, prev_steps);

        // Clear an existing rating (rank-1 Sherman–Morrison downdate).
        let clear_ex = &examples[10];
        assert_eq!(
            rls_p.apply_rating_update(&mut model_p, &db, &clear_ex.meta, None, &cfg),
            RlsStepOutcome::Applied
        );
        assert!(!rls_p.rated_targets.contains_key(&clear_ex.meta.id));
        assert_rls_exact_against_direct_gram(&db, &model_p, &rls_p, &metas_by_id, 1e-8);

        // Bootstrap from n = 1 -> add rating #2 via RLS -> matches exact 2-point Ridge.
        let (mut m1, mut r1) = train_ridge_with_rls(&db, &examples[..1], &cfg).unwrap();
        let ex2 = &examples[1];
        assert_eq!(
            r1.apply_rating_update(&mut m1, &db, &ex2.meta, Some(ex2.rating), &cfg),
            RlsStepOutcome::Applied
        );
        assert_rls_exact_against_direct_gram(&db, &m1, &r1, &metas_by_id, 1e-10);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rls_state_binary_roundtrip_and_compatibility_guards() {
        let dir = temp_dir("rls-io");
        let dim = 12;
        let mut db = Int8EmbeddingDb::open(&dir, dim, "test-rls-io").unwrap();
        let mut items = Vec::new();
        let mut examples = Vec::new();
        for i in 0..6 {
            let id = format!("io-{i}");
            items.push((id.clone(), synthetic_unit_vec(dim, i as u64 + 10)));
            examples.push(TrainingExample {
                meta: ArticleMeta {
                    id,
                    feed_id: "feed-a".to_string(),
                    author: Some("Alice".to_string()),
                    char_count: 1000 + i * 200,
                },
                rating: if i % 2 == 0 { 9 } else { 2 },
            });
        }
        let refs: Vec<(&str, &[f32])> = items.iter().map(|(k, v)| (k.as_str(), v.as_slice())).collect();
        db.put_batch(&refs).unwrap();

        let cfg = RidgeConfig {
            mrl_dim: dim,
            ..Default::default()
        };
        let (mut model, rls) = train_ridge_with_rls(&db, &examples, &cfg).unwrap();
        assert!(rls.is_compatible_with(&model));

        let model_path = dir.join("ridge.json");
        let rls_path = RidgeModel::rls_state_path(&model_path);
        model.save(&model_path).unwrap();
        rls.save(&rls_path).unwrap();

        let loaded = RlsState::load(&rls_path).unwrap();
        assert_eq!(loaded.emb_dim, rls.emb_dim);
        assert_eq!(loaded.dim, rls.dim);
        assert_eq!(loaded.lambda, rls.lambda);
        assert_eq!(loaded.updates_since_full, rls.updates_since_full);
        assert_eq!(loaded.theta, rls.theta);
        assert_eq!(loaded.p_inv, rls.p_inv);
        assert_eq!(loaded.rated_targets, rls.rated_targets);
        assert!(loaded.is_compatible_with(&model));

        // Out-of-band model change must fail compatibility check.
        model.trained_at += 1;
        assert!(!loaded.is_compatible_with(&model));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore]
    fn bench_rls_1024d_latency() {
        use std::time::Instant;

        let dir = temp_dir("rls-bench-1024");
        let dim = 1024;
        let mut db = Int8EmbeddingDb::open(&dir, dim, "bench-1024").unwrap();
        let n_total = 120;
        let mut items = Vec::with_capacity(n_total);
        let mut examples = Vec::with_capacity(n_total);
        for i in 0..n_total {
            let id = format!("b-{i}");
            items.push((id.clone(), synthetic_unit_vec(dim, i as u64 + 1)));
            examples.push(TrainingExample {
                meta: ArticleMeta {
                    id,
                    feed_id: format!("feed-{}", i % 8),
                    author: Some(format!("Auth-{}", i % 10)),
                    char_count: 800 + i * 37,
                },
                rating: ((i * 5) % 9 + 1) as u8,
            });
        }
        let refs: Vec<(&str, &[f32])> = items.iter().map(|(k, v)| (k.as_str(), v.as_slice())).collect();
        db.put_batch(&refs).unwrap();

        let cfg = RidgeConfig {
            mrl_dim: dim,
            full_retrain_interval: 100,
            ..Default::default()
        };

        let t_full = Instant::now();
        let (mut model, mut rls) = train_ridge_with_rls(&db, &examples[..100], &cfg).unwrap();
        let full_ms = t_full.elapsed().as_secs_f64() * 1e3;

        // Warm up 1 step
        let _ = rls.apply_rating_update(
            &mut model,
            &db,
            &examples[100].meta,
            Some(examples[100].rating),
            &cfg,
        );

        let iters = 19;
        let t_rls = Instant::now();
        for i in 0..iters {
            let ex = &examples[101 + i];
            assert_eq!(
                rls.apply_rating_update(&mut model, &db, &ex.meta, Some(ex.rating), &cfg),
                RlsStepOutcome::Applied
            );
        }
        let avg_rls_us = (t_rls.elapsed().as_secs_f64() * 1e6) / (iters as f64);

        // Also benchmark raw matvec_p and rank1_update_p over 50 iters
        let phi = vec![0.03f64; rls.dim];
        let t_mv = Instant::now();
        let mut u = Vec::new();
        for _ in 0..50 {
            u = rls.matvec_p(&phi);
        }
        let avg_mv_us = (t_mv.elapsed().as_secs_f64() * 1e6) / 50.0;

        let t_ger = Instant::now();
        for _ in 0..50 {
            assert!(rls.rank1_update_p(&u, -1e-6));
        }
        let avg_ger_us = (t_ger.elapsed().as_secs_f64() * 1e6) / 50.0;

        println!(
            "1024-d (D={}) benchmark: full_dual_ridge+P_t={full_ms:.2} ms | rls_step={avg_rls_us:.1} us (matvec={avg_mv_us:.1} us, rank1={avg_ger_us:.1} us)",
            rls.dim
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
