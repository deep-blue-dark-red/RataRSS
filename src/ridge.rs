use crate::config::AppConfig;
use crate::embedding_db::Int8EmbeddingDb;
use chrono::Utc;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

/// Rating `1..=9` normalized to `[0.0, 1.0]` (`1 -> 0.0`, `5 -> 0.5`, `9 -> 1.0`).
#[inline]
pub fn normalize_rating(rating: u8) -> f64 {
    ((rating.clamp(1, 9) - 1) as f64) / 8.0
}

/// Empirical Bayes prior strength (equivalent pseudo-count) for feed/author target shrinkage.
pub const DEFAULT_EB_PRIOR_M: f64 = 5.0;

const LEN_FEATURE_SCALE: f64 = 0.25;
const NUM_META_FEATURES: usize = 4; // [z_len, z_len_sq, source_eb, author_eb]
const LAMBDA_GRID: [f64; 6] = [0.05, 0.25, 1.0, 5.0, 25.0, 100.0];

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
}

impl Default for RidgeConfig {
    fn default() -> Self {
        Self {
            mrl_dim: 1024,
            fixed_lambda: None,
            eb_prior_m: DEFAULT_EB_PRIOR_M,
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
}

#[allow(dead_code)]
impl RidgeModel {
    pub fn default_path() -> PathBuf {
        AppConfig::get_data_dir().join("ridge_model.json")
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
        let mut dot = 0.0f32;
        for i in 0..d {
            dot += emb[i] * self.emb_weights[i];
        }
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

/// Fit a Ridge Regression model exclusively from explicitly labeled articles (`1..=9` normalized to `[0, 1]`).
pub fn train_ridge(
    db: &Int8EmbeddingDb,
    examples: &[TrainingExample],
    cfg: &RidgeConfig,
) -> Result<RidgeModel, String> {
    let emb_dim = cfg.mrl_dim.min(db.dim());
    if emb_dim == 0 {
        return Err("Embedding dimension must be > 0".to_string());
    }

    struct ResolvedRow {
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

    // If all ratings are identical (zero variance), return constant predictor.
    let y_var: f64 = rows
        .iter()
        .map(|r| (r.y - global_mean_y).powi(2))
        .sum::<f64>()
        / (n as f64);
    if n < 2 || y_var < 1e-12 {
        return Ok(RidgeModel {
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
            lambda: cfg.fixed_lambda.unwrap_or(1.0),
            trained_count: n,
            cv_mse: Some(0.0),
            trained_at: Utc::now().timestamp(),
        });
    }

    // 3. Assemble dense feature matrix X (n × d_total) using LOO EB priors to prevent target leakage.
    let d_total = emb_dim + NUM_META_FEATURES;
    let mut x_raw = vec![0.0f64; n * d_total];
    let mut x_mean = vec![0.0f64; d_total];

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

    // 4. Solve via Dual (n < d_total) or Primal (n >= d_total) Cholesky + exact LOOCV/GCV lambda search.
    let lambdas: Vec<f64> = match cfg.fixed_lambda {
        Some(l) => vec![l.max(1e-6)],
        None => LAMBDA_GRID.to_vec(),
    };

    let (w, best_lambda, best_cv_mse) = if n < d_total {
        solve_dual_with_loocv(&x_tilde, &y_tilde, n, d_total, &lambdas)?
    } else {
        solve_primal_with_gcv(&x_tilde, &y_tilde, n, d_total, &lambdas)?
    };

    // Recover unpenalized intercept: b = y_mean - w^T x_mean.
    let mut wx_mean = 0.0f64;
    for d in 0..d_total {
        wx_mean += w[d] * x_mean[d];
    }
    let bias = global_mean_y - wx_mean;

    let emb_weights: Vec<f32> = w[..emb_dim].iter().map(|&v| v as f32).collect();

    Ok(RidgeModel {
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
        trained_at: Utc::now().timestamp(),
    })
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
fn solve_dual_with_loocv(
    x: &[f64],
    y: &[f64],
    n: usize,
    d: usize,
    lambdas: &[f64],
) -> Result<(Vec<f64>, f64, f64), String> {
    // Compute symmetric kernel matrix K = X X^T (n × n).
    let mut k_mat = vec![0.0f64; n * n];
    for i in 0..n {
        let xi = &x[i * d..(i + 1) * d];
        for j in 0..=i {
            let xj = &x[j * d..(j + 1) * d];
            let mut dot = 0.0f64;
            for col in 0..d {
                dot += xi[col] * xj[col];
            }
            k_mat[i * n + j] = dot;
            k_mat[j * n + i] = dot;
        }
    }

    let mut best_lambda = lambdas[0];
    let mut best_mse = f64::INFINITY;
    let mut best_c = vec![0.0f64; n];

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
        for col in 0..d {
            w[col] += xi[col] * ci;
        }
    }

    Ok((w, best_lambda, best_mse))
}

/// Primal solver for `n >= d`: computes `G = X^T X` (d × d) and `r = X^T y` once in parallel,
/// solves `(G + λI) w = r` via Cholesky, and picks `λ` via Generalized Cross-Validation (GCV).
fn solve_primal_with_gcv(
    x: &[f64],
    y: &[f64],
    n: usize,
    d: usize,
    lambdas: &[f64],
) -> Result<(Vec<f64>, f64, f64), String> {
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
                for row in 0..d {
                    let xr = xi[row];
                    r_local[row] += xr * yi;
                    let g_row = &mut g_local[row * d..row * d + row + 1];
                    for col in 0..=row {
                        g_row[col] += xr * xi[col];
                    }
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
        let mut w_g_w = 0.0f64;
        let mut w_r = 0.0f64;
        for row in 0..d {
            w_r += w[row] * rhs[row];
            let mut gw = 0.0f64;
            let g_row = &g_sym[row * d..(row + 1) * d];
            for col in 0..d {
                gw += g_row[col] * w[col];
            }
            w_g_w += w[row] * gw;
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
        }
    }

    if !best_gcv.is_finite() {
        return Err("Cholesky factorization failed for all candidate lambdas".to_string());
    }

    Ok((best_w, best_lambda, best_gcv))
}

/// Lower-triangular Cholesky decomposition `A = L L^T` for symmetric positive-definite `n × n`.
fn cholesky_lower(a: &[f64], n: usize) -> Option<Vec<f64>> {
    let mut l = vec![0.0f64; n * n];
    for i in 0..n {
        let i_off = i * n;
        for j in 0..=i {
            let j_off = j * n;
            let mut sum = a[i_off + j];
            for k in 0..j {
                sum -= l[i_off + k] * l[j_off + k];
            }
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

/// Solve `L L^T x = b` given lower-triangular `L`.
fn cholesky_solve(l: &[f64], b: &[f64], n: usize) -> Vec<f64> {
    let mut y = vec![0.0f64; n];
    for i in 0..n {
        let mut sum = b[i];
        let row = &l[i * n..i * n + i];
        for j in 0..i {
            sum -= row[j] * y[j];
        }
        y[i] = sum / l[i * n + i];
    }

    let mut x = vec![0.0f64; n];
    for i in (0..n).rev() {
        let mut sum = y[i];
        for j in (i + 1)..n {
            sum -= l[j * n + i] * x[j];
        }
        x[i] = sum / l[i * n + i];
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
            let mut s = 0.0f64;
            let row = &l[i * n..i * n + i];
            for k in j..i {
                s -= row[k] * col[k];
            }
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
                let mut s = 0.0f64;
                let row = &l[i * n..i * n + i];
                for k in j..i {
                    s -= row[k] * col[k - j];
                }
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
}
