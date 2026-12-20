use crate::embedder::{LatticeEmbedder, FULL_DIM, MAX_BODY_CHARS, MODEL_TAG};
use crate::embedding_db::Int8EmbeddingDb;
use crate::ridge::{train_ridge, RidgeConfig, RidgeModel};
use crate::storage::Database;
use std::path::Path;
use std::time::Instant;

const EMBED_CHUNK_SIZE: usize = 1024;

#[derive(Debug, Clone)]
pub struct EmbedRunSummary {
    pub newly_embedded: usize,
    pub total_embedded: usize,
    pub elapsed_secs: f64,
}

#[derive(Debug, Clone)]
pub struct TrainRunSummary {
    pub trained_count: usize,
    pub scored_count: usize,
    pub lambda: f64,
    pub cv_mse: Option<f64>,
    pub elapsed_secs: f64,
}

#[derive(Debug, Clone)]
pub struct PipelineRunSummary {
    pub embed: EmbedRunSummary,
    pub train: Option<TrainRunSummary>,
}

/// Embed all articles in `db` that are not yet present in `emb_db`, in memory-bounded chunks.
pub fn embed_missing_articles<F>(
    db: &Database,
    embedder: &LatticeEmbedder,
    emb_db: &mut Int8EmbeddingDb,
    mut on_progress: F,
) -> Result<EmbedRunSummary, String>
where
    F: FnMut(usize, usize),
{
    let start = Instant::now();
    let existing = emb_db.embedded_ids();
    let missing = db
        .get_unembedded_article_texts(&existing, MAX_BODY_CHARS)
        .map_err(|e| format!("Failed reading unembedded articles: {e}"))?;

    let total = missing.len();
    if total == 0 {
        return Ok(EmbedRunSummary {
            newly_embedded: 0,
            total_embedded: emb_db.len(),
            elapsed_secs: start.elapsed().as_secs_f64(),
        });
    }

    let dim = emb_db.dim().min(embedder.dim());
    let mut done = 0usize;

    for chunk in missing.chunks(EMBED_CHUNK_SIZE) {
        let pairs: Vec<(String, String)> = chunk
            .iter()
            .map(|(_, title, body)| (title.clone(), body.clone()))
            .collect();
        let vecs = embedder.embed_articles_batch(&pairs, dim);
        let batch: Vec<(&str, &[f32])> = chunk
            .iter()
            .zip(vecs.iter())
            .map(|((id, _, _), v)| (id.as_str(), v.as_slice()))
            .collect();
        emb_db.put_batch(&batch)?;
        done += chunk.len();
        on_progress(done, total);
    }

    Ok(EmbedRunSummary {
        newly_embedded: done,
        total_embedded: emb_db.len(),
        elapsed_secs: start.elapsed().as_secs_f64(),
    })
}

/// Fit ridge regression on all explicitly rated (`1..=9`) embedded articles,
/// save the model to `model_path`, and rescore every article in `db`.
pub fn train_and_score_all(
    db: &Database,
    emb_db: &Int8EmbeddingDb,
    model_path: &Path,
    cfg: &RidgeConfig,
) -> Result<TrainRunSummary, String> {
    let start = Instant::now();
    let examples = db
        .get_training_examples()
        .map_err(|e| format!("Failed loading training examples: {e}"))?;
    let model = train_ridge(emb_db, &examples, cfg)?;
    model.save(model_path)?;

    let metas = db
        .get_all_article_metas()
        .map_err(|e| format!("Failed loading article metadata: {e}"))?;
    let scores = model.score_batch(emb_db, &metas);
    let scored_count = db
        .update_article_scores(&scores)
        .map_err(|e| format!("Failed persisting article scores: {e}"))?;

    Ok(TrainRunSummary {
        trained_count: model.trained_count,
        scored_count,
        lambda: model.lambda,
        cv_mse: model.cv_mse,
        elapsed_secs: start.elapsed().as_secs_f64(),
    })
}

/// Rescore articles using an already-trained `RidgeModel` on disk (without retraining).
#[allow(dead_code)]
pub fn rescore_with_saved_model(
    db: &Database,
    emb_db: &Int8EmbeddingDb,
    model_path: &Path,
) -> Result<usize, String> {
    let model = RidgeModel::load(model_path)?;
    let metas = db
        .get_all_article_metas()
        .map_err(|e| format!("Failed loading article metadata: {e}"))?;
    let scores = model.score_batch(emb_db, &metas);
    db.update_article_scores(&scores)
        .map_err(|e| format!("Failed persisting article scores: {e}"))
}

/// Full end-to-end async pipeline: ensure model downloaded & compacted, embed missing articles,
/// then train & rescore if there are any explicitly rated articles.
pub async fn run_full_pipeline<F>(
    db: &Database,
    model_dir: &Path,
    emb_db_dir: &Path,
    ridge_model_path: &Path,
    cfg: &RidgeConfig,
    mut on_status: F,
) -> Result<PipelineRunSummary, String>
where
    F: FnMut(String),
{
    let embedder = LatticeEmbedder::ensure_ready(model_dir, |msg| on_status(msg)).await?;
    let mut emb_db = Int8EmbeddingDb::open(emb_db_dir, FULL_DIM, MODEL_TAG)?;

    let embed = embed_missing_articles(db, &embedder, &mut emb_db, |done, total| {
        on_status(format!("Embedding articles {done}/{total}..."));
    })?;

    let (rated, _) = db
        .get_scoring_stats()
        .map_err(|e| format!("Failed reading scoring stats: {e}"))?;

    let train = if rated > 0 {
        on_status("Training ridge regression & scoring...".to_string());
        Some(train_and_score_all(db, &emb_db, ridge_model_path, cfg)?)
    } else {
        None
    };

    Ok(PipelineRunSummary { embed, train })
}
