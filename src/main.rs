mod app;
mod config;
mod embedder;
mod embedding_db;
mod fetcher;
mod fuzzy;
mod model;
mod opml;
mod reader;
mod ridge;
mod sample_data;
mod scoring;
mod simd;
mod storage;
mod theme;
mod ui;

use app::App;
use clap::Parser;
use crossterm::{
    event::{
        self, DisableMouseCapture, EnableMouseCapture, Event, KeyboardEnhancementFlags,
        PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
    },
    execute,
    terminal::{
        disable_raw_mode, enable_raw_mode, supports_keyboard_enhancement, EnterAlternateScreen,
        LeaveAlternateScreen,
    },
};
use ratatui::{backend::CrosstermBackend, Terminal};
use std::io::stdout;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

static KEYBOARD_ENHANCEMENT_ENABLED: AtomicBool = AtomicBool::new(false);

#[derive(Parser, Debug)]
#[command(
    name = "ratarss",
    version = "1.0.0",
    about = "A fast, beautiful, and customizable TUI RSS reader in Rust"
)]
struct Cli {
    /// Import subscriptions from an OPML file
    #[arg(short, long, value_name = "FILE")]
    import: Option<PathBuf>,

    /// Export subscriptions to an OPML file
    #[arg(short, long, value_name = "FILE")]
    export: Option<PathBuf>,

    /// Add a new RSS/Atom feed URL
    #[arg(short, long, value_name = "URL")]
    add: Option<String>,

    /// Optional folder name when adding a feed with --add
    #[arg(short, long, value_name = "FOLDER")]
    folder: Option<String>,

    /// Theme to use (e.g. "RataRSS Dark", "Catppuccin Mocha", "Tokyo Night", "Nord", "Gruvbox Dark", "Dracula", "Solarized Dark", "Rosé Pine")
    #[arg(short, long, value_name = "THEME")]
    theme: Option<String>,

    /// Download/compact erikkaum/lattice-retrieval if needed and embed all unembedded articles into the int8 DB
    #[arg(long)]
    embed: bool,

    /// Fit ridge regression on explicitly rated articles (1-9) and score all articles
    #[arg(long)]
    train: bool,

    /// Print top N unread articles ordered by predicted ridge score
    #[arg(long, value_name = "N")]
    score_top: Option<usize>,

    /// Rate an article (1-9, or 0 to clear): --rate <ARTICLE_ID> <RATING>
    #[arg(long, num_args = 2, value_names = ["ARTICLE_ID", "RATING"])]
    rate: Option<Vec<String>>,

    /// Show embedding database and ridge model statistics
    #[arg(long)]
    embed_stats: bool,

    /// Benchmark embedding & writing N synthetic RSS articles into a temporary int8 DB
    #[arg(long, value_name = "N")]
    bench_embed: Option<usize>,
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();

    // Create background multi-threaded Tokio runtime for async tasks (fetching feeds, background sync)
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .thread_name("ratarss-async-worker")
        .build()?;
    let runtime_handle = runtime.handle().clone();

    // Headless CLI operations
    if let Some(ref import_path) = cli.import {
        println!("📥 Importing feeds from OPML: {}", import_path.display());
        let feeds = opml::parse_opml_file(import_path)
            .map_err(|e| format!("Failed to parse OPML: {}", e))?;
        let db = storage::Database::new()?;
        let count = feeds.len();
        for feed in feeds {
            db.add_or_update_feed(&feed)?;
        }
        println!("✅ Successfully imported {count} feeds into RataRSS database.");
        return Ok(());
    }

    if let Some(ref export_path) = cli.export {
        println!("📤 Exporting feeds to OPML: {}", export_path.display());
        let db = storage::Database::new()?;
        let feeds = db.get_all_feeds()?;
        let opml_content = opml::export_opml(&feeds, "RataRSS Subscriptions")
            .map_err(|e| format!("Failed to export OPML: {}", e))?;
        std::fs::write(export_path, opml_content)?;
        println!("✅ Successfully exported {} feeds to {}", feeds.len(), export_path.display());
        return Ok(());
    }

    if let Some(ref feed_url) = cli.add {
        println!("➕ Adding feed: {}", feed_url);
        let folder = cli.folder.clone();
        let (feed, articles) = runtime
            .block_on(async {
                let fetcher = fetcher::FeedFetcher::new();
                fetcher.discover_or_create_feed(feed_url, folder).await
            })
            .map_err(|e| format!("Failed to add feed: {}", e))?;

        let db = storage::Database::new()?;
        let title = feed.title.clone();
        db.add_or_update_feed(&feed)?;
        let count = db.insert_articles(&articles)?;
        println!("✅ Successfully added '{}' with {} articles.", title, count);
        return Ok(());
    }

    if let Some(ref rate_args) = cli.rate {
        let article_id = &rate_args[0];
        let val: u8 = rate_args[1]
            .parse()
            .map_err(|_| format!("Invalid rating '{}': expected 0..=9", rate_args[1]))?;
        if val > 9 {
            return Err("Rating must be 1..=9 (or 0 to clear)".into());
        }
        let db = storage::Database::new()?;
        let rating = if val == 0 { None } else { Some(val) };
        db.set_article_rating(article_id, rating)?;
        // Invalidate any persisted RLS inverse Gram state so the next online rating syncs cleanly.
        let rls_path = ridge::RidgeModel::rls_state_path(&ridge::RidgeModel::default_path());
        let _ = std::fs::remove_file(&rls_path);
        match rating {
            Some(r) => println!(
                "Rated '{}' as {}/9 (normalized {:.3}).",
                article_id,
                r,
                ridge::normalize_rating(r)
            ),
            None => println!("Cleared rating for '{}'.", article_id),
        }
        return Ok(());
    }

    if cli.embed_stats {
        let db = storage::Database::new()?;
        let db_stats = db.get_db_stats()?;
        let (rated, scored) = db.get_scoring_stats()?;
        let model_dir = embedder::LatticeEmbedder::default_model_dir();
        let m_status = embedder::LatticeEmbedder::status(&model_dir);
        let emb_dir = embedding_db::Int8EmbeddingDb::default_dir();
        let emb_db = embedding_db::Int8EmbeddingDb::open(
            &emb_dir,
            embedder::FULL_DIM,
            embedder::MODEL_TAG,
        )?;
        let e_stats = emb_db.stats();

        println!("RataRSS Embedding & Scoring Stats");
        println!("  SQLite articles:  {}", db_stats.total_articles);
        println!("  Explicit ratings: {} (1-9)", rated);
        println!("  Scored articles:  {}", scored);
        println!(
            "  Embedder model:   {} ({}, {:.2} MB)",
            embedder::MODEL_REPO,
            if m_status.ready { "ready" } else { "not downloaded" },
            m_status.weights_bytes as f64 / 1_048_576.0
        );
        println!(
            "  Int8 Vector DB:   {} live / {} slots, dim={}, {:.2} MB (.vec) + {:.2} MB (.idx)",
            e_stats.live_count,
            e_stats.total_slots,
            e_stats.dim,
            e_stats.vec_file_bytes as f64 / 1_048_576.0,
            e_stats.idx_file_bytes as f64 / 1_048_576.0
        );
        if let Ok(model) = ridge::RidgeModel::load(&ridge::RidgeModel::default_path()) {
            println!(
                "  Ridge Model:      dim={}, lambda={:.3}, labeled={}, rls_steps={}/{}, cv_mse={:?}, sources={}, authors={}",
                model.emb_dim,
                model.lambda,
                model.trained_count,
                model.rls_updates_since_full,
                ridge::DEFAULT_FULL_RETRAIN_INTERVAL,
                model.cv_mse,
                model.source_priors.len(),
                model.author_priors.len()
            );
        } else {
            println!("  Ridge Model:      not trained yet");
        }
        return Ok(());
    }

    if let Some(n_docs) = cli.bench_embed {
        let model_dir = embedder::LatticeEmbedder::default_model_dir();
        let embedder = runtime.block_on(async {
            embedder::LatticeEmbedder::ensure_ready(&model_dir, |msg| println!("  {msg}")).await
        })?;

        let sample_titles = [
            "Rust 1.98 stabilizes async generators and faster parallel frontend",
            "Global bond yields slide as central banks signal rate cuts",
            "How we built a 10M-row memory-mapped int8 vector index in pure Rust",
            "Inside the semiconductor supply chain behind next-gen AI clusters",
        ];
        let sample_body = "Modern systems programming balances memory safety, predictable latency, \
            and high throughput on commodity hardware. By avoiding runtime garbage collection and \
            laying out fixed-stride int8 arrays contiguously in memory, analytical scans and linear \
            models can score tens of thousands of RSS articles in milliseconds on a laptop CPU.";
        let pairs: Vec<(String, String)> = (0..n_docs)
            .map(|i| {
                (
                    format!("{} (#{})", sample_titles[i % sample_titles.len()], i),
                    sample_body.to_string(),
                )
            })
            .collect();
        let ids: Vec<String> = (0..n_docs).map(|i| format!("bench-{i}")).collect();

        let t0 = Instant::now();
        let vecs = embedder.embed_articles_batch(&pairs, embedder::FULL_DIM);
        let embed_secs = t0.elapsed().as_secs_f64();

        let tmp_dir = std::env::temp_dir().join(format!("ratarss-bench-{}", uuid::Uuid::new_v4()));
        let mut emb_db = embedding_db::Int8EmbeddingDb::open(
            &tmp_dir,
            embedder::FULL_DIM,
            embedder::MODEL_TAG,
        )?;
        let t1 = Instant::now();
        let batch: Vec<(&str, &[f32])> = ids
            .iter()
            .zip(vecs.iter())
            .map(|(id, v)| (id.as_str(), v.as_slice()))
            .collect();
        emb_db.put_batch(&batch)?;
        let write_secs = t1.elapsed().as_secs_f64();
        let total_secs = embed_secs + write_secs;
        let stats = emb_db.stats();
        let _ = std::fs::remove_dir_all(&tmp_dir);

        println!(
            "Benchmarked {} docs at {}-d (title weight {:.2} / body weight {:.2}):",
            n_docs,
            embedder::FULL_DIM,
            embedder.title_weight(),
            embedder.body_weight()
        );
        println!(
            "  Embed:      {:.3}s ({:.0} docs/sec)",
            embed_secs,
            n_docs as f64 / embed_secs.max(1e-6)
        );
        println!(
            "  Int8 Write: {:.3}s ({:.2} MB on disk)",
            write_secs,
            stats.vec_file_bytes as f64 / 1_048_576.0
        );
        println!(
            "  Total:      {:.3}s ({:.0} docs/sec, est. 50k docs = {:.2}s)",
            total_secs,
            n_docs as f64 / total_secs.max(1e-6),
            50_000.0 / (n_docs as f64 / total_secs.max(1e-6))
        );
        return Ok(());
    }

    if cli.embed || cli.train {
        let db = storage::Database::new()?;
        let model_dir = embedder::LatticeEmbedder::default_model_dir();
        let emb_dir = embedding_db::Int8EmbeddingDb::default_dir();
        let ridge_path = ridge::RidgeModel::default_path();

        if cli.embed {
            let embedder = runtime.block_on(async {
                embedder::LatticeEmbedder::ensure_ready(&model_dir, |msg| println!("  {msg}"))
                    .await
            })?;
            let mut emb_db = embedding_db::Int8EmbeddingDb::open(
                &emb_dir,
                embedder::FULL_DIM,
                embedder::MODEL_TAG,
            )?;
            let summary = scoring::embed_missing_articles(&db, &embedder, &mut emb_db, |d, t| {
                println!("  Embedded {d}/{t}...");
            })?;
            let rate = if summary.elapsed_secs > 0.0 {
                summary.newly_embedded as f64 / summary.elapsed_secs
            } else {
                0.0
            };
            println!(
                "Embedded {} new articles ({} total in int8 DB) in {:.2}s ({:.0} docs/sec).",
                summary.newly_embedded, summary.total_embedded, summary.elapsed_secs, rate
            );
        }

        if cli.train {
            let emb_db = embedding_db::Int8EmbeddingDb::open(
                &emb_dir,
                embedder::FULL_DIM,
                embedder::MODEL_TAG,
            )?;
            let summary = scoring::train_and_score_all(
                &db,
                &emb_db,
                &ridge_path,
                &ridge::RidgeConfig::default(),
            )?;
            println!(
                "Trained ridge model in {:.3}s (labeled={}, lambda={:.3}, cv_mse={:.5}); scored {} articles.",
                summary.elapsed_secs,
                summary.trained_count,
                summary.lambda,
                summary.cv_mse.unwrap_or(0.0),
                summary.scored_count
            );
        }
        return Ok(());
    }

    if let Some(top_n) = cli.score_top {
        let db = storage::Database::new()?;
        let articles = db.get_top_scored_unread(top_n)?;
        for (idx, a) in articles.iter().enumerate() {
            let sc = a
                .score
                .map(|s| format!("{s:.3}"))
                .unwrap_or_else(|| "  -  ".to_string());
            let rt = a
                .rating
                .map(|r| format!("[{r}]"))
                .unwrap_or_else(|| "   ".to_string());
            println!(
                "{:>2}. {} {} | {:<20} | {} ({} chars)",
                idx + 1,
                sc,
                rt,
                a.feed_title,
                a.title,
                a.char_count
            );
        }
        return Ok(());
    }

    // Set panic hook to restore terminal gracefully
    let original_panic = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if KEYBOARD_ENHANCEMENT_ENABLED.swap(false, Ordering::SeqCst) {
            let _ = execute!(stdout(), PopKeyboardEnhancementFlags);
        }
        let _ = disable_raw_mode();
        let _ = execute!(stdout(), LeaveAlternateScreen, DisableMouseCapture);
        original_panic(info);
    }));

    // Setup terminal
    enable_raw_mode()?;
    let mut stdout = stdout();
    execute!(stdout, EnterAlternateScreen, EnableMouseCapture)?;
    if matches!(supports_keyboard_enhancement(), Ok(true)) {
        if execute!(
            stdout,
            PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
        )
        .is_ok()
        {
            KEYBOARD_ENHANCEMENT_ENABLED.store(true, Ordering::SeqCst);
        }
    }
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;
    terminal.clear()?;

    // Create App state
    let mut app = App::new(runtime_handle)?;

    if let Some(theme_name) = cli.theme {
        app.theme = theme::Theme::by_name(&theme_name);
        app.config.theme = app.theme.config.name.clone();
    }

    // Main event loop (performance optimized to minimize CPU cycles)
    let mut last_tick = Instant::now();
    let mut needs_redraw = true;

    while !app.should_quit {
        if needs_redraw {
            terminal.draw(|f| ui::render_app(&app, f))?;
            needs_redraw = false;
        }

        // Dynamic tick rate: 100ms when animations, toasts, embedding, or syncing active; 250ms when idle
        let tick_rate = if app.is_syncing
            || app.is_embedding
            || app.modal_is_loading
            || app.toast_time.is_some()
        {
            Duration::from_millis(100)
        } else {
            Duration::from_millis(250)
        };

        let timeout = tick_rate.saturating_sub(last_tick.elapsed());
        if event::poll(timeout)? {
            // Drain everything the terminal has already queued before drawing.
            // Holding j/k or spinning the scroll wheel delivers events far
            // faster than a frame takes, and redrawing once per event makes the
            // UI lag behind the input; applying the whole burst and drawing the
            // final state once keeps scrolling attached to the key.
            loop {
                match event::read()? {
                    Event::Key(key) => {
                        // Ignore Release events (avoid double triggers on Windows/macOS)
                        if matches!(
                            key.kind,
                            crossterm::event::KeyEventKind::Press
                                | crossterm::event::KeyEventKind::Repeat
                        ) {
                            app.handle_key_event(key);
                            needs_redraw = true;
                        }
                    }
                    Event::Mouse(mouse) => {
                        let size = terminal.size().unwrap_or_default();
                        app.handle_mouse_event(mouse, size.width, size.height);
                        needs_redraw = true;
                    }
                    Event::Resize(_, _) => {
                        needs_redraw = true;
                    }
                    _ => {}
                }

                if app.should_quit || !event::poll(Duration::ZERO)? {
                    break;
                }
            }
        }

        if last_tick.elapsed() >= tick_rate {
            let updated = app.on_tick();
            if updated {
                needs_redraw = true;
            }
            last_tick = Instant::now();
        }
    }

    // Restore terminal
    if KEYBOARD_ENHANCEMENT_ENABLED.swap(false, Ordering::SeqCst) {
        let _ = execute!(terminal.backend_mut(), PopKeyboardEnhancementFlags);
    }
    disable_raw_mode()?;
    execute!(
        terminal.backend_mut(),
        LeaveAlternateScreen,
        DisableMouseCapture
    )?;
    terminal.show_cursor()?;

    Ok(())
}
