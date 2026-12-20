use ratarss::theme::{Theme, BUNDLED_MAKI_THEMES};
use ratatui::style::Color;

/// Light themes must sort to the bottom, and the classifier must agree with
/// what each theme is actually called — a palette misjudged by luminance would
/// scatter light themes through the dark ones.
#[test]
fn light_themes_sort_last_and_are_classified_correctly() {
    let presets = Theme::all_presets();
    assert!(
        presets.len() >= 65,
        "expected Maki + RataRSS theme set, got {}",
        presets.len()
    );

    // No dark theme after the first light one.
    let first_light = presets.iter().position(|t| t.is_light());
    if let Some(idx) = first_light {
        for t in &presets[idx..] {
            assert!(
                t.is_light(),
                "dark theme '{}' sorted after a light one",
                t.config.name
            );
        }
    }

    // Names that say light/dawn/day/latte must be classified light, and vice versa.
    for t in &presets {
        let name = t.config.name.to_lowercase();
        let says_light = name.contains("light")
            || name.contains("dawn")
            || name.contains("day")
            || name.contains("latte");
        let says_dark = name.contains("dark")
            || name.contains("mocha")
            || name.contains("night")
            || name.contains("moon");
        if says_light {
            assert!(t.is_light(), "'{}' is named light but reads as dark", t.config.name);
        }
        if says_dark && !says_light {
            assert!(!t.is_light(), "'{}' is named dark but reads as light", t.config.name);
        }
    }

    // Every theme is reachable by name, and names are unique.
    let mut names: Vec<&str> = presets.iter().map(|t| t.config.name.as_str()).collect();
    names.sort_unstable();
    let before = names.len();
    names.dedup();
    assert_eq!(before, names.len(), "duplicate theme names");
    for t in &presets {
        let found = Theme::by_name(&t.config.name);
        assert_eq!(found.config.name, t.config.name);
    }
}

/// Every bundled Maki TOML color scheme must parse with concrete RGB colors for
/// all key UI roles and be resolvable by both its display name and Maki slug.
#[test]
fn all_bundled_maki_themes_parse_and_resolve_by_slug() {
    assert_eq!(BUNDLED_MAKI_THEMES.len(), 46);

    for entry in BUNDLED_MAKI_THEMES {
        let t = Theme::from_maki_toml(entry.name, entry.description, entry.toml)
            .unwrap_or_else(|e| panic!("Maki theme '{}' failed to parse: {e}", entry.slug));

        for (role, color) in [
            ("bg", t.bg),
            ("fg", t.fg),
            ("fg_dim", t.fg_dim),
            ("fg_subtle", t.fg_subtle),
            ("accent", t.accent),
            ("border_active", t.border_active),
            ("border_inactive", t.border_inactive),
            ("selection_bg", t.selection_bg),
            ("selection_fg", t.selection_fg),
            ("sidebar_bg", t.sidebar_bg),
            ("article_meta_fg", t.article_meta_fg),
            ("reader_h1", t.reader_h1),
            ("reader_code_fg", t.reader_code_fg),
            ("error_fg", t.error_fg),
            ("success_fg", t.success_fg),
            ("warning_fg", t.warning_fg),
        ] {
            assert_ne!(
                color,
                Color::Reset,
                "Maki theme '{}' left role '{role}' unresolved",
                entry.slug
            );
        }

        let by_slug = Theme::by_name(entry.slug);
        assert_eq!(
            by_slug.config.name, entry.name,
            "Maki slug '{}' should resolve to '{}'",
            entry.slug, entry.name
        );
    }
}

/// Personal Maki themes must carry their signature Maki overrides (`user_bg`,
/// `input_border = #8888b0`, three-color UI accent harmony).
#[test]
fn personal_maki_themes_preserve_signature_palette() {
    let km = Theme::by_name("kanagawa_maki");
    assert_eq!(km.config.name, "Kanagawa Maki");
    assert_eq!(km.bg, Color::Rgb(0x1f, 0x1f, 0x28));
    assert_eq!(km.sidebar_bg, Color::Rgb(0x16, 0x16, 0x1d));
    assert_eq!(km.selection_bg, Color::Rgb(0x23, 0x2e, 0x37));
    assert_eq!(km.border_active, Color::Rgb(0x7e, 0x9c, 0xd8));
    assert_eq!(km.border_inactive, Color::Rgb(0x88, 0x88, 0xb0));
    assert_eq!(km.accent, Color::Rgb(0xff, 0xa0, 0x66));

    let rpm = Theme::by_name("rose_pine_maki_midnight");
    assert_eq!(rpm.config.name, "Rosé Pine Maki Midnight");
    assert_eq!(rpm.bg, Color::Rgb(0x07, 0x08, 0x1a));
    assert_eq!(rpm.selection_bg, Color::Rgb(0x23, 0x2e, 0x37));
    assert_eq!(rpm.border_active, Color::Rgb(0xd4, 0xb8, 0xfc));
    assert_eq!(rpm.border_inactive, Color::Rgb(0x88, 0x88, 0xb0));
    assert_eq!(rpm.accent, Color::Rgb(0xf8, 0xd8, 0x80));

    let ddv2 = Theme::by_name("dark_daltonized_v2");
    assert_eq!(ddv2.config.name, "Dark Daltonized v2");
    assert_eq!(ddv2.bg, Color::Rgb(0x0a, 0x0a, 0x0f));
    assert_eq!(ddv2.selection_bg, Color::Rgb(0x23, 0x2e, 0x37));
    assert_eq!(ddv2.border_active, Color::Rgb(0x64, 0x8f, 0xff));
    assert_eq!(ddv2.border_inactive, Color::Rgb(0x88, 0x88, 0xb0));
    assert_eq!(ddv2.accent, Color::Rgb(0xfe, 0x61, 0x00));

    // Catppuccin `peach` -> `orange` compatibility fallback
    let mocha = Theme::by_name("catppuccin_mocha");
    assert_eq!(mocha.config.name, "Catppuccin Mocha");
    assert_eq!(mocha.accent, Color::Rgb(0xfa, 0xb3, 0x87));
}

/// Theme picker live-previews as you browse and restores the original theme on Esc.
#[tokio::test]
async fn theme_picker_live_previews_and_restores_on_cancel() {
    use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyEventState, KeyModifiers};
    use ratarss::storage::Database;

    let key = |code| KeyEvent {
        code,
        modifiers: KeyModifiers::NONE,
        kind: KeyEventKind::Press,
        state: KeyEventState::NONE,
    };

    let rt = tokio::runtime::Handle::current();
    let db = Database::in_memory().expect("in memory db");
    let mut app = ratarss::App::with_db(rt, db).expect("app with_db");
    let initial_name = app.theme.config.name.clone();

    app.handle_key_event(key(KeyCode::Char('t')));
    assert!(app.show_theme_modal);

    // Move to a different theme (Down or Up depending on where initial theme sits).
    if app.theme_picker_selected_idx + 1 < app.all_themes.len() {
        app.handle_key_event(key(KeyCode::Down));
    } else {
        app.handle_key_event(key(KeyCode::Up));
    }
    assert_ne!(
        app.theme.config.name, initial_name,
        "moving selection in theme picker should live-preview the highlighted theme"
    );

    // Cancelling with Esc restores the original theme.
    app.handle_key_event(key(KeyCode::Esc));
    assert!(!app.show_theme_modal);
    assert_eq!(app.theme.config.name, initial_name);
}
