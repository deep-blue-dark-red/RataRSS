#[cfg(test)]
mod tests {
    use chrono::Utc;
    use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyEventState, KeyModifiers};
    use ratarss::config::{key_matches, AppConfig};
    use ratarss::model::Article;
    use ratarss::model::Feed;
    use ratarss::opml::{export_opml, parse_opml_str};
    use ratarss::reader::render_article_to_text;
    use ratarss::theme::Theme;

    #[test]
    fn test_opml_roundtrip() {
        let feeds = vec![
            Feed::new(
                "bloomberg".to_string(),
                "Bloomberg Markets".to_string(),
                "https://feeds.bloomberg.com/markets/news.rss".to_string(),
                Some("https://bloomberg.com".to_string()),
                Some("Fin Econ".to_string()),
            ),
            Feed::new(
                "hn".to_string(),
                "Hacker News".to_string(),
                "https://news.ycombinator.com/rss".to_string(),
                None,
                None,
            ),
        ];

        let xml = export_opml(&feeds, "Subscriptions").expect("export failed");
        assert!(xml.contains("Bloomberg Markets"));
        assert!(xml.contains("Fin Econ"));
        assert!(xml.contains("https://news.ycombinator.com/rss"));

        let parsed = parse_opml_str(&xml).expect("parse failed");
        assert_eq!(parsed.len(), 2);
    }

    #[test]
    fn test_themes_load_correctly() {
        let presets = Theme::all_presets();
        assert!(presets.len() >= 25, "Should have 25+ rich presets");
        let dark = Theme::by_name("RataRSS Dark");
        assert_eq!(dark.config.name, "RataRSS Dark");
        let mocha = Theme::by_name("Catppuccin Mocha");
        assert_eq!(mocha.config.name, "Catppuccin Mocha");
        let tokyo = Theme::by_name("Tokyo Night");
        assert_eq!(tokyo.config.name, "Tokyo Night");
        let rose = Theme::by_name("Rosé Pine");
        assert_eq!(rose.config.name, "Rosé Pine");
        let cyber = Theme::by_name("Cyberpunk Neon");
        assert_eq!(cyber.config.name, "Cyberpunk Neon");
        let solar = Theme::by_name("Solarized Dark");
        assert_eq!(solar.config.name, "Solarized Dark");

        // Verify backward compatibility aliases
        let legacy_dark = Theme::by_name("NetNewsWire Dark");
        assert_eq!(legacy_dark.config.name, "RataRSS Dark");
    }

    #[test]
    fn test_reader_rendering() {
        let theme = Theme::ratarss_dark();
        let article = Article {
            id: "test-1".to_string(),
            feed_id: "test-feed".to_string(),
            feed_title: "Tech News".to_string(),
            title: "Rust 2026 Edition Released".to_string(),
            author: Some("Ferris".to_string()),
            summary: Some("Summary preview".to_string()),
            content: Some(
                "<p>Hello <strong>World</strong>!</p><blockquote>Quoted wisdom</blockquote>"
                    .to_string(),
            ),
            url: "https://example.com/rust".to_string(),
            published: Some(Utc::now()),
            read: false,
            starred: true,
            created_at: Utc::now(),
            rating: Some(8),
            score: Some(0.84),
            char_count: 120,
        };

        let formatted = render_article_to_text(&article, None, &theme, 80);
        assert!(formatted.total_lines > 0);
        assert!(formatted.links.contains(&"https://example.com/rust".to_string()));
    }

    #[test]
    fn test_database_operations_and_filters() {
        use ratarss::model::{CurrentFilter, SmartFeedKind};
        use ratarss::storage::Database;

        let db = Database::in_memory().expect("in memory db failed");
        let feeds = db.get_all_feeds().expect("get feeds failed");
        assert!(!feeds.is_empty(), "Database should seed with default feeds");

        let counts = db.get_unread_counts().expect("counts failed");
        assert!(counts.all_articles > 0);

        let today_articles = db
            .get_articles_by_filter(&CurrentFilter::Smart(SmartFeedKind::Today))
            .expect("today failed");
        assert!(!today_articles.is_empty());

        let first_id = &today_articles[0].id;
        db.set_article_read(first_id, true)
            .expect("mark read failed");
        let updated_counts = db.get_unread_counts().expect("updated counts failed");
        assert_eq!(
            updated_counts.all_unread,
            counts.all_unread.saturating_sub(1)
        );

        db.set_article_starred(first_id, true).expect("star failed");
        let starred = db
            .get_articles_by_filter(&CurrentFilter::Smart(SmartFeedKind::Starred))
            .expect("starred query failed");
        assert!(starred.iter().any(|a| a.id == *first_id));
    }

    #[test]
    fn test_snippet_and_html_cleaning() {
        use ratarss::fetcher::{clean_html_tags, generate_snippet};

        let raw = "<p>This is a &amp; test with <b>bold</b> and <a href='https://example.com'>link</a> text.</p>";
        let cleaned = clean_html_tags(raw);
        assert_eq!(cleaned, "This is a & test with bold and link text.");

        let snippet = generate_snippet(raw, 20);
        assert!(snippet.chars().count() <= 22);
    }

    #[test]
    fn test_configurable_keybindings_matching() {
        let slash_key = KeyEvent {
            code: KeyCode::Char('/'),
            modifiers: KeyModifiers::NONE,
            kind: KeyEventKind::Press,
            state: KeyEventState::NONE,
        };
        assert!(key_matches(&slash_key, "/"));
        assert!(key_matches(&slash_key, "?, /"));

        let ctrl_f = KeyEvent {
            code: KeyCode::Char('f'),
            modifiers: KeyModifiers::CONTROL,
            kind: KeyEventKind::Press,
            state: KeyEventState::NONE,
        };
        assert!(key_matches(&ctrl_f, "ctrl+f"));
        assert!(key_matches(&ctrl_f, "ctrl+f, ctrl+s"));

        let shift_m = KeyEvent {
            code: KeyCode::Char('M'),
            modifiers: KeyModifiers::SHIFT,
            kind: KeyEventKind::Press,
            state: KeyEventState::NONE,
        };
        assert!(key_matches(&shift_m, "M"));

        let j_key = KeyEvent {
            code: KeyCode::Char('j'),
            modifiers: KeyModifiers::NONE,
            kind: KeyEventKind::Press,
            state: KeyEventState::NONE,
        };
        assert!(key_matches(&j_key, "j, down"));

        let down_key = KeyEvent {
            code: KeyCode::Down,
            modifiers: KeyModifiers::NONE,
            kind: KeyEventKind::Press,
            state: KeyEventState::NONE,
        };
        assert!(key_matches(&down_key, "j, down"));
    }

    #[test]
    fn test_app_config_keybindings_defaults() {
        let config = AppConfig::default();
        assert_eq!(config.keybindings.toggle_config, "/");
        assert!(config.keybindings.quit.contains("q"));
        assert!(config.keybindings.search.contains("ctrl+a"));
        assert!(config.keybindings.search_feeds.contains("ctrl+f"));
    }

    #[tokio::test]
    async fn test_mouse_events_handling() {
        use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
        use ratarss::model::ActivePane;

        let rt = tokio::runtime::Handle::current();
        let mut app = ratarss::App::new(rt).expect("app new failed");

        // Click on Sidebar (column 5, row 3)
        let click_sidebar = MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 5,
            row: 3,
            modifiers: KeyModifiers::NONE,
        };
        app.handle_mouse_event(click_sidebar, 100, 30);
        assert_eq!(app.active_pane, ActivePane::Sidebar);

        // Click on Article List (column 35, row 5)
        let click_articles = MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 35,
            row: 5,
            modifiers: KeyModifiers::NONE,
        };
        app.handle_mouse_event(click_articles, 100, 30);
        assert_eq!(app.active_pane, ActivePane::ArticleList);

        // Click on Reader View (column 80, row 10)
        let click_reader = MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 80,
            row: 10,
            modifiers: KeyModifiers::NONE,
        };
        app.handle_mouse_event(click_reader, 100, 30);
        assert_eq!(app.active_pane, ActivePane::Reader);

        // Scroll in reader
        let scroll_down = MouseEvent {
            kind: MouseEventKind::ScrollDown,
            column: 80,
            row: 10,
            modifiers: KeyModifiers::NONE,
        };
        let prev_offset = app.reader_scroll_offset;
        app.handle_mouse_event(scroll_down, 100, 30);
        assert!(app.reader_scroll_offset >= prev_offset);
    }

    #[test]
    fn test_zstd_compression_and_decompression() {
        use ratarss::storage::{compress_text, decompress_text, Database};
        use ratarss::model::CurrentFilter;

        let sample_html = "<article><h1>Very Large Article Content</h1><p>".repeat(50);
        let compressed = compress_text(&sample_html);
        assert!(compressed.starts_with(b"ZSTD"));
        assert!(compressed.len() < sample_html.len(), "Zstd should significantly reduce text size");

        let decompressed = decompress_text(&compressed).expect("decompress failed");
        assert_eq!(decompressed, sample_html);

        // Verify storage roundtrip with zstd in SQLite
        let db = Database::in_memory().expect("db in memory");
        let stats = db.get_db_stats().expect("stats failed");
        assert_eq!(stats.compression, "Zstandard (zstd level 3)");
        assert!(stats.wal_mode);

        let filter = CurrentFilter::Smart(ratarss::model::SmartFeedKind::AllArticles);
        let articles = db.get_articles_by_filter(&filter).expect("get articles failed");
        assert!(!articles.is_empty());
        // The list query deliberately leaves bodies behind; they are fetched
        // one at a time for the reader.
        assert!(articles[0].content.is_none());
        assert!(db.get_article_body(&articles[0].id).is_some());
    }

    /// A database written before compression holds `summary`/`content` as TEXT.
    /// Every smart feed must still list those articles: the sidebar counts them
    /// with a SQL aggregate that never looks at the column's type, so if the
    /// list query cannot read them the two disagree and the pane goes blank
    /// while the count says thousands.
    #[test]
    fn test_legacy_uncompressed_text_rows_still_list() {
        use ratarss::model::{CurrentFilter, SmartFeedKind};
        use ratarss::storage::Database;
        use rusqlite::{params, Connection};

        let db = Database::in_memory().expect("db in memory");

        let conn = Connection::open(db.get_path()).expect("open");
        conn.execute(
            "INSERT INTO articles (id, feed_id, feed_title, title, author, summary, content,
                                   url, published, read, starred, created_at)
             VALUES ('legacy-1', 'bloomberg-markets', 'Legacy Feed', 'Written before zstd', NULL,
                     ?1, ?2, 'https://example.com/legacy', ?3, 0, 0, ?3)",
            // Dated now, so the `Today` assertion below is about the column
            // type rather than about the date falling outside the window.
            params![
                "a plain TEXT summary",
                "a plain TEXT body",
                Utc::now().timestamp()
            ],
        )
        .expect("insert legacy row");

        assert_eq!(
            "text",
            conn.query_row(
                "SELECT typeof(summary) FROM articles WHERE id = 'legacy-1'",
                [],
                |r| r.get::<_, String>(0)
            )
            .expect("typeof"),
            "the fixture must actually be TEXT or it proves nothing"
        );
        drop(conn);

        for kind in [
            SmartFeedKind::AllArticles,
            SmartFeedKind::AllUnread,
            SmartFeedKind::Today,
        ] {
            let listed = db
                .get_articles_by_filter(&CurrentFilter::Smart(kind))
                .unwrap_or_else(|e| panic!("{kind:?} failed to list at all: {e}"));
            assert!(
                listed.iter().any(|a| a.id == "legacy-1"),
                "{kind:?} dropped the legacy row"
            );
        }

        let listed = db
            .get_articles_by_filter(&CurrentFilter::Smart(SmartFeedKind::AllArticles))
            .expect("all articles");
        let legacy = listed.iter().find(|a| a.id == "legacy-1").unwrap();
        assert_eq!(legacy.summary.as_deref(), Some("a plain TEXT summary"));
        assert_eq!(
            db.get_article_body("legacy-1").as_deref(),
            Some("a plain TEXT body"),
            "the reader must still decode a legacy TEXT body"
        );
    }
}

/// Rendering smoke tests.
///
/// The chrome rework changed pane geometry (no top bar, configurable padding)
/// and replaced per-cell background fills with whole-rect ones. Both are
/// arithmetic on `Rect`s, where an off-by-one panics inside the buffer rather
/// than merely looking wrong, so draw the panes at awkward sizes.
#[cfg(test)]
mod render_tests {
    use chrono::Utc;
    use ratarss::model::{
        ActivePane, Article, ArticleSlice, ArticleSortOrder, SidebarItem, SmartFeedKind,
    };
    use ratarss::theme::Theme;
    use ratarss::ui::article_list::ArticleListView;
    use ratarss::ui::sidebar::SidebarView;
    use ratatui::buffer::Buffer;
    use ratatui::layout::Rect;
    use ratatui::widgets::Widget;

    fn article(n: usize) -> Article {
        Article {
            id: format!("a{n}"),
            feed_id: "f".to_string(),
            feed_title: "A Rather Long Feed Title".to_string(),
            title: "An article title that is long enough to need truncating".to_string(),
            author: None,
            summary: Some("Summary text that also runs past the pane edge".to_string()),
            content: None,
            url: "https://example.com".to_string(),
            published: Some(Utc::now()),
            read: n % 2 == 0,
            starred: n % 3 == 0,
            created_at: Utc::now(),
            rating: if n % 5 == 0 { Some(9) } else { None },
            score: Some(((n % 10) as f32) / 10.0),
            char_count: 500 + n * 100,
        }
    }

    #[test]
    fn panes_render_at_any_width_and_padding() {
        let theme = Theme::ratarss_dark();
        let articles: Vec<Article> = (0..12).map(article).collect();
        let items = vec![
            SidebarItem::SmartHeader,
            SidebarItem::Smart(SmartFeedKind::Today, 12808),
            SidebarItem::FolderHeader {
                name: "Substack".to_string(),
                is_expanded: true,
                unread_count: 457,
                feed_count: 9,
            },
            SidebarItem::Feed {
                feed_id: "f".to_string(),
                title: "A feed with a name too long for a narrow pane".to_string(),
                folder: Some("Substack".to_string()),
                unread_count: 20,
                has_error: true,
            },
        ];

        for width in [8u16, 12, 20, 40, 120] {
            for padding in [0u16, 1, 3, 6] {
                for show_icons in [true, false] {
                    let area = Rect::new(0, 0, width, 14);
                    let mut buf = Buffer::empty(area);

                    SidebarView {
                        items: &items,
                        selected_index: 1,
                        active_pane: ActivePane::Sidebar,
                        theme: &theme,
                        scroll_offset: 0,
                        show_icons,
                        padding,
                        search_query: "fee",
                        is_searching: padding % 2 == 0,
                    }
                    .render(area, &mut buf);

                    ArticleListView {
                        articles: ArticleSlice {
                            all: &articles,
                            filtered: None,
                        },
                        selected_index: 3,
                        active_pane: ActivePane::ArticleList,
                        theme: &theme,
                        header_title: "All Articles",
                        unread_count: 12808,
                        search_query: "query",
                        is_searching: true,
                        scroll_offset: 0,
                        show_icons,
                        padding,
                        spacing: padding % 4,
                        sort_order: ArticleSortOrder::Newest,
                    }
                    .render(area, &mut buf);
                }
            }
        }
    }

    /// A `<` immediately followed by a multi-byte character used to panic the
    /// block-tag normalizer, which compared a byte-length slice of the input
    /// against each tag. Real feeds are full of curly quotes right after tags.
    #[test]
    fn html_with_multibyte_characters_after_tags_renders() {
        let theme = Theme::ratarss_dark();
        let mut a = article(1);
        a.title = "Curly ’quotes’".to_string();

        for html in [
            "<p>It’s fine</p>",
            "<’>",
            "<b>—</b><br/>naïve café ’’’",
            "<blockquote>“Quoted”</blockquote><li>é</li>",
        ] {
            let formatted = ratarss::reader::render_article_to_text(&a, Some(html), &theme, 40);
            assert!(formatted.total_lines > 0, "{html:?} produced nothing");
        }
    }

    /// Links in the body must survive wrapping as their own spans, and the
    /// recorded hit must point at the columns the anchor text was actually
    /// drawn in — that mapping is what makes them clickable.
    #[test]
    fn body_links_are_styled_and_hit_testable() {
        let theme = Theme::ratarss_dark();
        let a = article(1);
        let html = "<p>Go read <a href=\"https://example.com/story\">this fine story</a> today \
                    and then <a href=\"https://example.com/other\">another</a>.</p>";

        let formatted = ratarss::reader::render_article_to_text(&a, Some(html), &theme, 60);

        assert!(formatted.links.iter().any(|l| l == "https://example.com/story"));
        assert!(formatted.links.iter().any(|l| l == "https://example.com/other"));

        // Every hit must land on the text it claims to cover.
        assert!(!formatted.hits.is_empty());
        for hit in &formatted.hits {
            let url = formatted.links[hit.link].clone();
            let found = formatted
                .link_at(hit.line, hit.start_col)
                .expect("hit start must resolve to its link");
            assert_eq!(found, url);
            assert_eq!(formatted.link_at(hit.line, hit.end_col - 1).unwrap(), url);
            // The columns must be inside the line that was drawn.
            let line_width = formatted.lines[hit.line].width() as u16;
            assert!(
                hit.end_col <= line_width,
                "hit {:?} runs past its {line_width}-wide line",
                hit
            );
        }

        // A column outside every hit is not a link.
        let body_hit = formatted.hits.last().unwrap();
        assert!(formatted.link_at(body_hit.line, body_hit.end_col).is_none());
    }

    /// The header URL is clickable too, and a link split across a wrap still
    /// resolves on both of its lines.
    #[test]
    fn header_url_and_wrapped_links_resolve() {
        let theme = Theme::ratarss_dark();
        let a = article(1);
        let long = "<p><a href=\"https://example.com/x\">a very long anchor label that will \
                    certainly need to wrap across more than one line of the pane</a></p>";

        let formatted = ratarss::reader::render_article_to_text(&a, Some(long), &theme, 40);

        // article(1).url is https://example.com
        assert!(formatted.links.iter().any(|l| l == "https://example.com"));
        let header = formatted.hits.first().unwrap();
        assert_eq!(
            formatted.link_at(header.line, header.start_col).unwrap(),
            "https://example.com"
        );

        let wrapped: Vec<_> = formatted
            .hits
            .iter()
            .filter(|h| formatted.links[h.link] == "https://example.com/x")
            .collect();
        assert!(wrapped.len() > 1, "the long anchor should span several lines");
    }

    /// The list must run to the bottom edge of its pane. Card height rarely
    /// divides the available rows, and skipping the card that does not fully
    /// fit left a visible dead band above the border; the last card is drawn
    /// clipped instead.
    #[test]
    fn list_fills_to_the_bottom_edge() {
        let theme = Theme::ratarss_dark();
        let articles: Vec<Article> = (0..40).map(article).collect();

        for height in 8u16..24 {
            for spacing in [0u16, 1, 2] {
                let area = Rect::new(0, 0, 50, height);
                let mut buf = Buffer::empty(area);
                ArticleListView {
                    articles: ArticleSlice { all: &articles, filtered: None },
                    selected_index: 0,
                    active_pane: ActivePane::ArticleList,
                    theme: &theme,
                    header_title: "All",
                    unread_count: 3,
                    search_query: "",
                    is_searching: false,
                    scroll_offset: 0,
                    show_icons: true,
                    padding: 1,
                    spacing,
                    sort_order: ArticleSortOrder::Score,
                }
                .render(area, &mut buf);

                // Count blank rows above the bottom border. Anything beyond a
                // single inter-card gap is the dead band this fixes.
                let mut blank = 0u16;
                for y in (1..height - 1).rev() {
                    let row: String = (1..area.width - 1)
                        .map(|x| buf[(x, y)].symbol().to_string())
                        .collect();
                    if row.trim().is_empty() {
                        blank += 1;
                    } else {
                        break;
                    }
                }
                assert!(
                    blank <= spacing,
                    "height {height} spacing {spacing}: {blank} dead rows at the bottom"
                );
            }
        }
    }

    /// Half-row spacing cannot exist in a cell grid, so it is approximated by
    /// alternating gaps. The layout must average out, stay monotonic, and agree
    /// with the click hit-test that maps a row back to a card.
    #[test]
    fn half_row_spacing_distributes_and_round_trips() {
        use ratarss::ui::article_list::{card_at_row, card_top, spacing_label, CARD_HEIGHT};

        assert_eq!(spacing_label(0), "0");
        assert_eq!(spacing_label(1), "0.5");
        assert_eq!(spacing_label(3), "1.5");

        // Half-row spacing: gaps alternate 0, 1, 0, 1 ...
        let gaps: Vec<u16> = (0..6)
            .map(|k| card_top(k + 1, 1) - card_top(k, 1) - CARD_HEIGHT)
            .collect();
        assert_eq!(gaps, vec![0, 1, 0, 1, 0, 1]);

        // Flush and whole-row spacing stay exact.
        assert_eq!(card_top(4, 0), 12);
        assert_eq!(card_top(4, 2), 16);

        for halves in 0..=6u16 {
            // Monotonic, and every row inside a card maps back to that card.
            for k in 0..12usize {
                let top = card_top(k, halves);
                assert!(k == 0 || top > card_top(k - 1, halves));
                for row in top..top + CARD_HEIGHT {
                    assert_eq!(
                        card_at_row(row, halves),
                        k,
                        "halves {halves}: row {row} should hit card {k}"
                    );
                }
            }
        }
    }

    /// `ctrl+f` changed meaning from article search to feed search. A config
    /// written before that still says `search = "ctrl+f, ctrl+s"`, which would
    /// leave the user with no article-search binding and two things fighting
    /// over ctrl+f, so the untouched default is migrated on load — and a
    /// customised binding is not.
    #[test]
    fn old_search_binding_migrates_but_custom_one_survives() {
        use ratarss::config::AppConfig;

        let old = r#"
theme = "Nord"
sidebar_ratio = 22
article_list_ratio = 33
reader_ratio = 45
refresh_interval_minutes = 15
auto_refresh_on_startup = true
mark_read_on_open = true
max_articles_per_feed = 200
show_icons = true
wrap_article_text = true
"#;

        // Old default: migrated, and feed search gets the new default.
        let mut cfg: AppConfig =
            toml::from_str(&format!("{old}\n[keybindings]\nsearch = \"ctrl+f, ctrl+s\"\n"))
                .expect("old config must still parse");
        assert_eq!(cfg.keybindings.search_feeds, "ctrl+f");
        cfg.keybindings.migrate();
        assert_eq!(cfg.keybindings.search, "ctrl+a");

        // Custom binding: left alone.
        let mut custom: AppConfig =
            toml::from_str(&format!("{old}\n[keybindings]\nsearch = \"ctrl+k\"\n"))
                .expect("custom config must parse");
        custom.keybindings.migrate();
        assert_eq!(custom.keybindings.search, "ctrl+k");
    }

    /// Fuzzy search is only useful if the ranking is right: an acronym should
    /// find the multi-word title, a prefix should beat a mid-word coincidence,
    /// and out-of-order characters should not match at all.
    /// Drive the real key handler: ctrl+f must open the sidebar's feed filter
    /// and ctrl+a the article one. Assertions hold for any database contents —
    /// the smart views are always present, and no feed matches gibberish.
    #[tokio::test]
    async fn search_bindings_enter_the_right_mode() {
        use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
        use ratarss::model::ActivePane;

        fn key(c: char, mods: KeyModifiers) -> KeyEvent {
            KeyEvent {
                code: KeyCode::Char(c),
                modifiers: mods,
                kind: KeyEventKind::Press,
                state: crossterm::event::KeyEventState::NONE,
            }
        }

        let rt = tokio::runtime::Handle::current();
        let mut app = ratarss::App::new(rt).expect("app new failed");
        let sidebar_len = app.sidebar_items.len();
        assert!(sidebar_len > 0, "smart views should always be listed");

        // ctrl+f -> feed search, focused on the sidebar.
        app.handle_key_event(key('f', KeyModifiers::CONTROL));
        assert!(app.is_searching_feeds);
        assert_eq!(app.active_pane, ActivePane::Sidebar);

        // Typing filters the sidebar; gibberish matches nothing.
        for c in "zqxjv".chars() {
            app.handle_key_event(key(c, KeyModifiers::NONE));
        }
        assert_eq!(app.feed_search_query, "zqxjv");
        assert!(app.sidebar_items.is_empty(), "no feed should fuzzy-match gibberish");

        // Esc restores the normal sidebar.
        app.handle_key_event(KeyEvent {
            code: KeyCode::Esc,
            modifiers: KeyModifiers::NONE,
            kind: KeyEventKind::Press,
            state: crossterm::event::KeyEventState::NONE,
        });
        assert!(!app.is_searching_feeds);
        assert!(app.feed_search_query.is_empty());
        assert_eq!(app.sidebar_items.len(), sidebar_len);

        // ctrl+a -> article search, focused on the list.
        app.handle_key_event(key('a', KeyModifiers::CONTROL));
        assert!(app.is_searching);
        assert_eq!(app.active_pane, ActivePane::ArticleList);
    }

    #[test]
    fn fuzzy_ranks_the_way_a_reader_expects() {
        use ratarss::fuzzy::{score, score_any};

        // Subsequence, case-insensitive.
        assert!(score("Bloomberg Markets", "bm").is_some());
        assert!(score("Bloomberg Markets", "blmkt").is_some());
        // Out of order does not match. ("mb" would match Bloo*m*_b_erg, which is
        // correct subsequence behaviour, so pick letters that truly reverse.)
        assert!(score("Hacker News", "nh").is_none());
        // Absent character does not match.
        assert!(score("Hacker News", "hz").is_none());
        // Empty needle matches everything; empty haystack matches nothing.
        assert_eq!(score("anything", ""), Some(0));
        assert!(score("", "a").is_none());

        // Word-start acronym beats an accidental mid-word subsequence.
        let acronym = score("Bloomberg Markets", "bm").unwrap();
        let midword = score("Abbreviated Plumber", "bm").unwrap();
        assert!(acronym > midword, "acronym {acronym} should beat {midword}");

        // A prefix match beats the same letters buried later.
        let prefix = score("Rust Blog", "rust").unwrap();
        let buried = score("The Trust Fall", "rust").unwrap();
        assert!(prefix > buried, "prefix {prefix} should beat {buried}");

        // Consecutive runs beat scattered characters.
        let tight = score("Hacker News", "hacker").unwrap();
        let loose = score("Have A Chance To Kill Every Rabbit", "hacker").unwrap();
        assert!(tight > loose, "tight {tight} should beat loose {loose}");

        // score_any takes the best field.
        let best = score_any(["nothing here", "Hacker News"], "hn").unwrap();
        assert_eq!(best, score("Hacker News", "hn").unwrap());
        assert!(score_any(["alpha", "beta"], "zz").is_none());
    }

    #[test]
    fn article_slice_indexes_through_search_matches() {
        let articles: Vec<Article> = (0..5).map(article).collect();
        let filtered = [1u32, 4];
        let slice = ArticleSlice {
            all: &articles,
            filtered: Some(&filtered),
        };

        assert_eq!(slice.len(), 2);
        assert_eq!(slice.get(0).unwrap().id, "a1");
        assert_eq!(slice.get(1).unwrap().id, "a4");
        assert!(slice.get(2).is_none());
    }

    #[test]
    fn end_to_end_embed_train_and_score_pipeline() {
        use chrono::Duration;
        use ratarss::embedder::LatticeEmbedder;
        use ratarss::embedding_db::Int8EmbeddingDb;
        use ratarss::model::{CurrentFilter, Feed};
        use ratarss::ridge::RidgeConfig;
        use ratarss::scoring::{embed_missing_articles, train_and_score_all};
        use ratarss::storage::Database;
        use tokenizers::Tokenizer;

        let dim = 32;
        let vocab_words = [
            "[UNK]", "rust", "compiler", "kernel", "memory", "simd", "celebrity", "gossip",
            "fashion", "rumor", "markets", "yields",
        ];
        let vocab_entries: Vec<String> = vocab_words
            .iter()
            .enumerate()
            .map(|(i, w)| format!("\"{w}\": {i}"))
            .collect();
        let tk_json = format!(
            r#"{{"version":"1.0","model":{{"type":"WordLevel","vocab":{{{}}},"unk_token":"[UNK]"}},"pre_tokenizer":{{"type":"Whitespace"}}}}"#,
            vocab_entries.join(",")
        );
        let tk = Tokenizer::from_bytes(tk_json.as_bytes()).unwrap();

        let mut weights = vec![0.0f32; vocab_words.len() * dim];
        // Systems tokens in dims 0..8, gossip in 8..16, finance in 16..24.
        for tok in 1..=5 {
            weights[tok * dim + (tok - 1)] = 1.0;
            weights[tok * dim + 5] = 0.5;
        }
        for tok in 6..=9 {
            weights[tok * dim + 8 + (tok - 6)] = 1.0;
            weights[tok * dim + 12] = 0.5;
        }
        for tok in 10..=11 {
            weights[tok * dim + 16 + (tok - 10)] = 1.0;
        }

        let embedder =
            LatticeEmbedder::from_fp32_weights(tk, &weights, vocab_words.len(), dim).unwrap();

        let db = Database::in_memory().unwrap();
        let now = Utc::now();
        let feeds = [
            Feed::new(
                "sys-feed".to_string(),
                "Systems Weekly".to_string(),
                "https://sys.example/rss".to_string(),
                None,
                Some("Tech".to_string()),
            ),
            Feed::new(
                "tabloid-feed".to_string(),
                "Daily Gossip".to_string(),
                "https://gossip.example/rss".to_string(),
                None,
                Some("Misc".to_string()),
            ),
        ];
        for f in &feeds {
            db.add_or_update_feed(f).unwrap();
        }

        let long_body = "rust compiler kernel memory simd ".repeat(80);
        let short_body = "celebrity gossip rumor fashion";
        let mut articles = Vec::new();
        for i in 0..8 {
            articles.push(Article {
                id: format!("sys-{i}"),
                feed_id: "sys-feed".to_string(),
                feed_title: "Systems Weekly".to_string(),
                title: "rust compiler simd".to_string(),
                author: Some("Alice".to_string()),
                summary: Some(long_body.clone()),
                content: Some(long_body.clone()),
                url: format!("https://sys.example/{i}"),
                published: Some(now - Duration::minutes(i as i64)),
                read: i < 6,
                starred: false,
                created_at: now - Duration::minutes(i as i64),
                rating: None,
                score: None,
                char_count: 0,
            });
            articles.push(Article {
                id: format!("gos-{i}"),
                feed_id: "tabloid-feed".to_string(),
                feed_title: "Daily Gossip".to_string(),
                title: "celebrity gossip fashion".to_string(),
                author: Some("Bob".to_string()),
                summary: Some(short_body.to_string()),
                content: Some(short_body.to_string()),
                url: format!("https://gossip.example/{i}"),
                published: Some(now - Duration::minutes(i as i64)),
                read: i < 6,
                starred: false,
                created_at: now - Duration::minutes(i as i64),
                rating: None,
                score: None,
                char_count: 0,
            });
        }
        db.insert_articles(&articles).unwrap();

        // Rate 0..4 explicitly (9 for systems, 1 for gossip); leave 4..6 read-but-unlabeled (excluded from training); leave 6..8 unread.
        for i in 0..4 {
            db.set_article_rating(&format!("sys-{i}"), Some(9)).unwrap();
            db.set_article_rating(&format!("gos-{i}"), Some(1)).unwrap();
        }

        let tmp_dir =
            std::env::temp_dir().join(format!("ratarss-e2e-{}", uuid::Uuid::new_v4()));
        let mut emb_db = Int8EmbeddingDb::open(&tmp_dir, dim, "test-e2e").unwrap();

        let emb_sum = embed_missing_articles(&db, &embedder, &mut emb_db, |_, _| {}).unwrap();
        assert!(emb_sum.newly_embedded >= 16);

        let ridge_path = tmp_dir.join("ridge.json");
        let cfg = RidgeConfig {
            mrl_dim: dim,
            ..Default::default()
        };
        let train_sum = train_and_score_all(&db, &emb_db, &ridge_path, &cfg).unwrap();
        // Only the 8 explicitly rated articles are trained on; read-but-unlabeled rows are ignored.
        assert_eq!(train_sum.trained_count, 8);
        assert!(train_sum.scored_count >= 16);

        // Recommended ("For You") view must rank unread systems articles above unread gossip articles.
        let rec = db
            .get_articles_by_filter(&CurrentFilter::Smart(SmartFeedKind::Recommended))
            .unwrap();
        let sys_unread = rec.iter().find(|a| a.id == "sys-7").unwrap();
        let gos_unread = rec.iter().find(|a| a.id == "gos-7").unwrap();
        assert!(
            sys_unread.score.unwrap() > gos_unread.score.unwrap() + 0.3,
            "expected systems score ({:?}) >> gossip score ({:?})",
            sys_unread.score,
            gos_unread.score
        );
        assert!(sys_unread.char_count > gos_unread.char_count);

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn online_rls_cadence_full_ridge_every_10_ratings() {
        use chrono::Duration;
        use ratarss::embedding_db::Int8EmbeddingDb;
        use ratarss::model::Feed;
        use ratarss::ridge::{ArticleMeta, OnlineUpdateKind, RidgeConfig, RidgeModel};
        use ratarss::scoring::{
            online_update_and_score_with_cache, train_and_score_all, CachedOnlineModel,
            OnlineRatingEvent,
        };
        use ratarss::storage::Database;

        let dim = 32;
        let db = Database::in_memory().unwrap();
        let now = Utc::now();
        let feed = Feed::new(
            "tech-feed".to_string(),
            "Tech Daily".to_string(),
            "https://tech.example/rss".to_string(),
            None,
            Some("Tech".to_string()),
        );
        db.add_or_update_feed(&feed).unwrap();

        let mut articles = Vec::new();
        let mut emb_items: Vec<(String, Vec<f32>)> = Vec::new();
        let mut metas = Vec::new();

        for i in 0..24 {
            let id = format!("online-{i}");
            let is_good = i % 2 == 0;
            let body = if is_good {
                "rust systems kernels simd performance ".repeat(40)
            } else {
                "celebrity gossip rumor tabloid".to_string()
            };
            let char_count = body.len();
            articles.push(Article {
                id: id.clone(),
                feed_id: "tech-feed".to_string(),
                feed_title: "Tech Daily".to_string(),
                title: format!("Article {i}"),
                author: Some(if is_good { "Alice" } else { "Bob" }.to_string()),
                summary: Some(body.clone()),
                content: Some(body),
                url: format!("https://tech.example/{i}"),
                published: Some(now - Duration::minutes(i as i64)),
                read: false,
                starred: false,
                created_at: now - Duration::minutes(i as i64),
                rating: None,
                score: None,
                char_count,
            });
            metas.push(ArticleMeta {
                id: id.clone(),
                feed_id: "tech-feed".to_string(),
                author: Some(if is_good { "Alice" } else { "Bob" }.to_string()),
                char_count,
            });

            let mut v = vec![0.0f32; dim];
            if is_good {
                v[i % 8] = 1.0;
                v[8] = 0.5;
            } else {
                v[16 + (i % 8)] = 1.0;
                v[24] = 0.5;
            }
            let norm: f32 = v.iter().map(|x| x * x).sum::<f32>().sqrt();
            for x in &mut v {
                *x /= norm;
            }
            emb_items.push((id, v));
        }
        db.insert_articles(&articles).unwrap();

        let tmp_dir =
            std::env::temp_dir().join(format!("ratarss-rls-cadence-{}", uuid::Uuid::new_v4()));
        let mut emb_db = Int8EmbeddingDb::open(&tmp_dir, dim, "test-rls-cadence").unwrap();
        let refs: Vec<(&str, &[f32])> = emb_items
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_slice()))
            .collect();
        emb_db.put_batch(&refs).unwrap();

        // Seed 4 initial ratings and run initial full Ridge fit (creates ridge.json + ridge.rls).
        for i in 0..4 {
            let r = if i % 2 == 0 { 9 } else { 1 };
            db.set_article_rating(&format!("online-{i}"), Some(r))
                .unwrap();
        }
        let ridge_path = tmp_dir.join("ridge.json");
        let cfg = RidgeConfig {
            mrl_dim: dim,
            ..Default::default()
        };
        let init_sum = train_and_score_all(&db, &emb_db, &ridge_path, &cfg).unwrap();
        assert_eq!(init_sum.trained_count, 4);
        assert!(RidgeModel::rls_state_path(&ridge_path).is_file());

        let mut cache: Option<CachedOnlineModel> = None;

        // Ratings 1..=9 after full fit MUST use fast O(d²) RLS / Sherman–Morrison.
        for step in 1..=9 {
            let idx = 3 + step; // online-4 ..= online-12
            let r = if idx % 2 == 0 { 9 } else { 1 };
            db.set_article_rating(&metas[idx].id, Some(r)).unwrap();
            let ev = OnlineRatingEvent {
                meta: metas[idx].clone(),
                rating: Some(r),
            };
            let sum = online_update_and_score_with_cache(
                &db,
                &emb_db,
                &ridge_path,
                &[ev],
                &cfg,
                Some(&mut cache),
            )
            .unwrap()
            .expect("expected update summary");
            assert_eq!(
                sum.kind,
                OnlineUpdateKind::RlsShermanMorrison,
                "step {step} should use RLS"
            );
            assert_eq!(sum.rls_updates_since_full, step);
            assert_eq!(sum.trained_count, 4 + step);
        }

        // 10th rating MUST trigger a full exact Ridge refit and reset counter to 0.
        let idx10 = 13;
        let r10 = if idx10 % 2 == 0 { 9 } else { 1 };
        db.set_article_rating(&metas[idx10].id, Some(r10)).unwrap();
        let sum10 = online_update_and_score_with_cache(
            &db,
            &emb_db,
            &ridge_path,
            &[OnlineRatingEvent {
                meta: metas[idx10].clone(),
                rating: Some(r10),
            }],
            &cfg,
            Some(&mut cache),
        )
        .unwrap()
        .expect("expected full ridge summary on 10th rating");
        assert_eq!(sum10.kind, OnlineUpdateKind::FullRidge);
        assert_eq!(sum10.rls_updates_since_full, 0);
        assert_eq!(sum10.trained_count, 14);

        // 11th rating (with cache cleared to also exercise disk reload of .rls) MUST use RLS again.
        cache = None;
        let idx11 = 14;
        let r11 = if idx11 % 2 == 0 { 9 } else { 1 };
        db.set_article_rating(&metas[idx11].id, Some(r11)).unwrap();
        let sum11 = online_update_and_score_with_cache(
            &db,
            &emb_db,
            &ridge_path,
            &[OnlineRatingEvent {
                meta: metas[idx11].clone(),
                rating: Some(r11),
            }],
            &cfg,
            Some(&mut cache),
        )
        .unwrap()
        .expect("expected RLS summary on 11th rating");
        assert_eq!(sum11.kind, OnlineUpdateKind::RlsShermanMorrison);
        assert_eq!(sum11.rls_updates_since_full, 1);
        assert_eq!(sum11.trained_count, 15);

        // Re-rating the same value must be a no-op (does not advance the RLS step counter).
        let noop = online_update_and_score_with_cache(
            &db,
            &emb_db,
            &ridge_path,
            &[OnlineRatingEvent {
                meta: metas[idx11].clone(),
                rating: Some(r11),
            }],
            &cfg,
            Some(&mut cache),
        )
        .unwrap();
        assert!(noop.is_none());

        // Verify learned scores still cleanly rank unseen good > unseen bad.
        let top = db.get_top_scored_unread(24).unwrap();
        let good_score = top
            .iter()
            .find(|a| a.id == "online-22")
            .and_then(|a| a.score)
            .unwrap();
        let bad_score = top
            .iter()
            .find(|a| a.id == "online-23")
            .and_then(|a| a.score)
            .unwrap();
        assert!(
            good_score > bad_score + 0.3,
            "expected good ({good_score}) >> bad ({bad_score})"
        );

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[tokio::test]
    async fn digit_keys_rate_in_article_list_and_focus_in_sidebar() {
        use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyEventState, KeyModifiers};
        use ratarss::model::ActivePane;
        use ratarss::storage::Database;

        let rt = tokio::runtime::Handle::current();
        let db = Database::in_memory().expect("in memory db failed");
        let mut app = ratarss::App::with_db(rt, db).expect("app with_db failed");

        let press = |c: char| KeyEvent {
            code: KeyCode::Char(c),
            modifiers: KeyModifiers::NONE,
            kind: KeyEventKind::Press,
            state: KeyEventState::NONE,
        };

        // In Sidebar, '2' focuses ArticleList.
        app.active_pane = ActivePane::Sidebar;
        app.handle_key_event(press('2'));
        assert_eq!(app.active_pane, ActivePane::ArticleList);

        // In ArticleList, '8' rates the selected article 8/9 instead of changing panes.
        if !app.articles.is_empty() {
            app.handle_key_event(press('8'));
            assert_eq!(app.active_pane, ActivePane::ArticleList);
            assert_eq!(app.selected_article().and_then(|a| a.rating), Some(8));

            // '0' clears the rating.
            app.handle_key_event(press('0'));
            assert_eq!(app.selected_article().and_then(|a| a.rating), None);
        }
    }

    #[test]
    fn key_matching_distinguishes_cmd_plain_and_shift_brackets() {
        use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyEventState, KeyModifiers};
        use ratarss::config::{key_matches, AppConfig, KeyBindingsConfig};

        let ev = |c: char, mods: KeyModifiers| KeyEvent {
            code: KeyCode::Char(c),
            modifiers: mods,
            kind: KeyEventKind::Press,
            state: KeyEventState::NONE,
        };

        let kb = KeyBindingsConfig::default();

        // Cmd+[ / Cmd+] and plain [ / ] trigger history navigation.
        assert!(key_matches(&ev('[', KeyModifiers::SUPER), &kb.history_back));
        assert!(key_matches(&ev('[', KeyModifiers::META), &kb.history_back));
        assert!(key_matches(&ev('[', KeyModifiers::NONE), &kb.history_back));
        assert!(key_matches(&ev(']', KeyModifiers::SUPER), &kb.history_forward));
        assert!(key_matches(&ev(']', KeyModifiers::NONE), &kb.history_forward));

        // Shift+[ / Shift+] (whether reported as '{'/'}' or SHIFT+'['/']') resize the panel,
        // and never trigger history navigation.
        for e in [
            ev('{', KeyModifiers::NONE),
            ev('{', KeyModifiers::SHIFT),
            ev('[', KeyModifiers::SHIFT),
        ] {
            assert!(key_matches(&e, &kb.resize_article_dec), "expected resize dec for {e:?}");
            assert!(!key_matches(&e, &kb.history_back), "unexpected history back for {e:?}");
        }
        for e in [
            ev('}', KeyModifiers::NONE),
            ev('}', KeyModifiers::SHIFT),
            ev(']', KeyModifiers::SHIFT),
        ] {
            assert!(key_matches(&e, &kb.resize_article_inc), "expected resize inc for {e:?}");
            assert!(!key_matches(&e, &kb.history_forward), "unexpected history forward for {e:?}");
        }

        // Cmd+[ / Cmd+] must never trigger resize or plain char bindings.
        assert!(!key_matches(&ev('[', KeyModifiers::SUPER), &kb.resize_article_dec));
        assert!(!key_matches(&ev(']', KeyModifiers::SUPER), &kb.resize_article_inc));
        assert!(!key_matches(&ev('q', KeyModifiers::SUPER), &kb.quit));

        // Migration moves untouched '[' / ']' resize defaults onto shift+[ / shift+],
        // leaving custom bindings untouched.
        let mut old: AppConfig = toml::from_str(
            "[keybindings]\nresize_article_dec = \"[\"\nresize_article_inc = \"]\"\n",
        )
        .unwrap();
        old.keybindings.migrate();
        assert_eq!(old.keybindings.resize_article_dec, "shift+[");
        assert_eq!(old.keybindings.resize_article_inc, "shift+]");
        assert_eq!(old.keybindings.history_back, "cmd+[, [");
        assert_eq!(old.keybindings.history_forward, "cmd+], ]");

        let mut custom: AppConfig = toml::from_str(
            "[keybindings]\nresize_article_dec = \"(\"\nresize_article_inc = \")\"\n",
        )
        .unwrap();
        custom.keybindings.migrate();
        assert_eq!(custom.keybindings.resize_article_dec, "(");
        assert_eq!(custom.keybindings.resize_article_inc, ")");
    }

    #[tokio::test]
    async fn back_forward_history_and_shift_bracket_panel_resize() {
        use chrono::Utc;
        use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyEventState, KeyModifiers};
        use ratarss::model::{ActivePane, Article, CurrentFilter, Feed, SidebarItem};
        use ratarss::storage::Database;

        let ev = |c: char, mods: KeyModifiers| KeyEvent {
            code: KeyCode::Char(c),
            modifiers: mods,
            kind: KeyEventKind::Press,
            state: KeyEventState::NONE,
        };

        let db = Database::in_memory().expect("in memory db failed");
        let f1 = Feed::new(
            "feed-1".into(),
            "Alpha Feed".into(),
            "https://alpha.example/rss".into(),
            None,
            None,
        );
        let f2 = Feed::new(
            "feed-2".into(),
            "Beta Feed".into(),
            "https://beta.example/rss".into(),
            None,
            None,
        );
        db.add_or_update_feed(&f1).unwrap();
        db.add_or_update_feed(&f2).unwrap();

        let now = Utc::now();
        let make_art = |id: &str, feed: &Feed, mins_ago: i64| Article {
            id: id.into(),
            feed_id: feed.id.clone(),
            feed_title: feed.title.clone(),
            title: format!("Title {id}"),
            author: None,
            summary: Some(format!("Summary {id}")),
            content: Some(format!("<p>Body {id}</p>")),
            url: format!("https://example.com/{id}"),
            published: Some(now - chrono::Duration::minutes(mins_ago)),
            read: false,
            starred: false,
            created_at: now - chrono::Duration::minutes(mins_ago),
            rating: None,
            score: None,
            char_count: 100,
        };
        db.insert_articles(&[
            make_art("a1", &f1, 1),
            make_art("a2", &f1, 2),
            make_art("b1", &f2, 3),
            make_art("b2", &f2, 4),
        ])
        .unwrap();

        let rt = tokio::runtime::Handle::current();
        let mut app = ratarss::App::with_db(rt, db).expect("app with_db failed");
        app.config.mark_read_on_open = false;
        app.config.keybindings = ratarss::config::KeyBindingsConfig::default();

        // Start in Today on newest article ("a1"), then move to feed-1 via sidebar,
        // pick a2, scroll reader, then switch to feed-2 and pick b2.
        let feed1_pos = app
            .sidebar_items
            .iter()
            .position(|it| matches!(it, SidebarItem::Feed { feed_id, .. } if feed_id == "feed-1"))
            .expect("feed-1 in sidebar");
        app.active_pane = ActivePane::Sidebar;
        while app.sidebar_selected_idx < feed1_pos {
            app.handle_key_event(ev('j', KeyModifiers::NONE));
        }
        assert_eq!(app.current_filter, CurrentFilter::Feed("feed-1".into()));
        assert_eq!(app.selected_article().map(|a| a.id.as_str()), Some("a1"));

        // Move to a2 in ArticleList and scroll reader to offset 14.
        app.active_pane = ActivePane::ArticleList;
        app.handle_key_event(ev('j', KeyModifiers::NONE));
        assert_eq!(app.selected_article().map(|a| a.id.as_str()), Some("a2"));
        app.reader_scroll_offset = 14;

        // Jump to feed-2 via sidebar.
        let feed2_pos = app
            .sidebar_items
            .iter()
            .position(|it| matches!(it, SidebarItem::Feed { feed_id, .. } if feed_id == "feed-2"))
            .expect("feed-2 in sidebar");
        app.active_pane = ActivePane::Sidebar;
        while app.sidebar_selected_idx < feed2_pos {
            app.handle_key_event(ev('j', KeyModifiers::NONE));
        }
        assert_eq!(app.current_filter, CurrentFilter::Feed("feed-2".into()));
        assert_eq!(app.selected_article().map(|a| a.id.as_str()), Some("b1"));

        // Step down to b2 and scroll reader to offset 6.
        app.active_pane = ActivePane::ArticleList;
        app.handle_key_event(ev('j', KeyModifiers::NONE));
        assert_eq!(app.selected_article().map(|a| a.id.as_str()), Some("b2"));
        app.reader_scroll_offset = 6;

        // Cmd+[ steps back: b2 -> b1 -> (feed-1, a2 with scroll 14) -> (feed-1, a1).
        app.handle_key_event(ev('[', KeyModifiers::SUPER));
        assert_eq!(app.current_filter, CurrentFilter::Feed("feed-2".into()));
        assert_eq!(app.selected_article().map(|a| a.id.as_str()), Some("b1"));
        assert!(app.can_navigate_forward());

        app.handle_key_event(ev('[', KeyModifiers::SUPER));
        assert_eq!(app.current_filter, CurrentFilter::Feed("feed-1".into()));
        assert_eq!(app.selected_article().map(|a| a.id.as_str()), Some("a2"));
        assert_eq!(app.reader_scroll_offset, 14);
        assert_eq!(app.sidebar_selected_idx, feed1_pos);

        // Cmd+] steps forward back to (feed-2, b1) then (feed-2, b2 with scroll 6).
        app.handle_key_event(ev(']', KeyModifiers::SUPER));
        assert_eq!(app.current_filter, CurrentFilter::Feed("feed-2".into()));
        assert_eq!(app.selected_article().map(|a| a.id.as_str()), Some("b1"));

        app.handle_key_event(ev(']', KeyModifiers::SUPER));
        assert_eq!(app.current_filter, CurrentFilter::Feed("feed-2".into()));
        assert_eq!(app.selected_article().map(|a| a.id.as_str()), Some("b2"));
        assert_eq!(app.reader_scroll_offset, 6);
        assert!(!app.can_navigate_forward());

        // Go back to a2, then branch by selecting a1 -> forward history must be cleared.
        app.handle_key_event(ev('[', KeyModifiers::SUPER));
        app.handle_key_event(ev('[', KeyModifiers::SUPER));
        assert_eq!(app.selected_article().map(|a| a.id.as_str()), Some("a2"));
        assert!(app.can_navigate_forward());

        app.handle_key_event(ev('k', KeyModifiers::NONE));
        assert_eq!(app.selected_article().map(|a| a.id.as_str()), Some("a1"));
        assert!(!app.can_navigate_forward());

        // Shift+[ / Shift+] resize the article panel without affecting history.
        let w0 = app.article_width_percent;
        let r0 = app.reader_width_percent;
        app.handle_key_event(ev('{', KeyModifiers::SHIFT));
        assert_eq!(app.article_width_percent, w0 - 2);
        assert_eq!(app.reader_width_percent, r0 + 2);
        assert_eq!(app.selected_article().map(|a| a.id.as_str()), Some("a1"));

        app.handle_key_event(ev(']', KeyModifiers::SHIFT));
        assert_eq!(app.article_width_percent, w0);
        assert_eq!(app.reader_width_percent, r0);
        assert_eq!(app.selected_article().map(|a| a.id.as_str()), Some("a1"));
    }
}
