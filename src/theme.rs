use crate::config::AppConfig;
use ratatui::style::{Color, Modifier, Style};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ThemeConfig {
    pub name: String,
    pub description: String,

    // Base Colors
    pub bg: String,
    pub fg: String,
    pub fg_dim: String,
    pub fg_subtle: String,
    pub accent: String,
    pub accent_subtle: String,
    pub selection_bg: String,
    pub selection_fg: String,

    // Borders
    pub border_active: String,
    pub border_inactive: String,
    pub border_accent: String,

    // Sidebar
    pub sidebar_bg: String,
    pub sidebar_header_fg: String,
    pub sidebar_folder_fg: String,
    pub sidebar_feed_fg: String,
    pub sidebar_unread_badge_bg: String,
    pub sidebar_unread_badge_fg: String,

    // Article List
    pub article_list_bg: String,
    pub article_card_bg: String,
    pub article_card_selected_bg: String,
    pub article_card_selected_border: String,
    pub article_title_unread: String,
    pub article_title_read: String,
    pub article_summary_fg: String,
    pub article_meta_fg: String,
    pub article_unread_dot: String,
    pub article_star: String,

    // Reader View
    pub reader_bg: String,
    pub reader_header_feed: String,
    pub reader_header_author: String,
    pub reader_title: String,
    pub reader_meta: String,
    pub reader_divider: String,
    pub reader_body: String,
    pub reader_h1: String,
    pub reader_h2: String,
    pub reader_h3: String,
    pub reader_quote_border: String,
    pub reader_quote_fg: String,
    pub reader_code_bg: String,
    pub reader_code_fg: String,
    pub reader_link: String,
    pub reader_link_url: String,

    // Status Bar & Modals
    pub status_bar_bg: String,
    pub status_bar_fg: String,
    pub modal_bg: String,
    pub modal_border: String,
    pub error_fg: String,
    pub success_fg: String,
    pub warning_fg: String,
}

/// A compact palette from which a full [`ThemeConfig`] is derived.
///
/// The full config names about fifty roles, but a palette only really has a
/// dozen decisions in it. Writing new themes as palettes keeps the derived
/// roles consistent across themes — and keeps a new theme to a dozen lines
/// instead of fifty near-identical ones.
pub struct Palette {
    pub name: &'static str,
    pub description: &'static str,
    /// Main background.
    pub bg: &'static str,
    /// Recessed background: sidebar, cards, status bar.
    pub bg_alt: &'static str,
    /// Selected-row background.
    pub bg_sel: &'static str,
    pub fg: &'static str,
    pub fg_dim: &'static str,
    pub fg_subtle: &'static str,
    pub accent: &'static str,
    pub red: &'static str,
    pub green: &'static str,
    pub yellow: &'static str,
    pub blue: &'static str,
    pub magenta: &'static str,
    pub cyan: &'static str,
}

impl From<Palette> for Theme {
    fn from(p: Palette) -> Self {
        ThemeConfig::from(p).into()
    }
}

impl From<Palette> for ThemeConfig {
    fn from(p: Palette) -> Self {
        ThemeConfig {
            name: p.name.to_string(),
            description: p.description.to_string(),

            bg: p.bg.to_string(),
            fg: p.fg.to_string(),
            fg_dim: p.fg_dim.to_string(),
            fg_subtle: p.fg_subtle.to_string(),
            accent: p.accent.to_string(),
            accent_subtle: p.bg_sel.to_string(),
            selection_bg: p.bg_sel.to_string(),
            selection_fg: p.fg.to_string(),

            border_active: p.accent.to_string(),
            border_inactive: p.bg_sel.to_string(),
            border_accent: p.blue.to_string(),

            sidebar_bg: p.bg_alt.to_string(),
            sidebar_header_fg: p.fg_subtle.to_string(),
            sidebar_folder_fg: p.blue.to_string(),
            sidebar_feed_fg: p.fg.to_string(),
            sidebar_unread_badge_bg: p.bg_sel.to_string(),
            sidebar_unread_badge_fg: p.accent.to_string(),

            article_list_bg: p.bg.to_string(),
            article_card_bg: p.bg_alt.to_string(),
            article_card_selected_bg: p.bg_sel.to_string(),
            article_card_selected_border: p.accent.to_string(),
            article_title_unread: p.fg.to_string(),
            article_title_read: p.fg_dim.to_string(),
            article_summary_fg: p.fg_dim.to_string(),
            article_meta_fg: p.cyan.to_string(),
            article_unread_dot: p.accent.to_string(),
            article_star: p.yellow.to_string(),

            reader_bg: p.bg.to_string(),
            reader_header_feed: p.blue.to_string(),
            reader_header_author: p.fg_dim.to_string(),
            reader_title: p.fg.to_string(),
            reader_meta: p.fg_subtle.to_string(),
            reader_divider: p.bg_sel.to_string(),
            reader_body: p.fg.to_string(),
            reader_h1: p.accent.to_string(),
            reader_h2: p.blue.to_string(),
            reader_h3: p.cyan.to_string(),
            reader_quote_border: p.magenta.to_string(),
            reader_quote_fg: p.fg_dim.to_string(),
            reader_code_bg: p.bg_alt.to_string(),
            reader_code_fg: p.green.to_string(),
            reader_link: p.accent.to_string(),
            reader_link_url: p.cyan.to_string(),

            status_bar_bg: p.bg_alt.to_string(),
            status_bar_fg: p.fg_dim.to_string(),
            modal_bg: p.bg.to_string(),
            modal_border: p.accent.to_string(),
            error_fg: p.red.to_string(),
            success_fg: p.green.to_string(),
            warning_fg: p.yellow.to_string(),
        }
    }
}

/// A bundled Maki / Helix-compatible TOML theme entry.
pub struct MakiThemeEntry {
    pub slug: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    pub toml: &'static str,
}

/// All 46 color schemes sourced from Maki (`maki-ui/src/themes/*.toml`).
///
/// Ordered with the personal Maki palettes up front, followed by Maki's dark
/// classics and light themes; [`Theme::all_presets`] stably sorts light themes
/// to the bottom by background luminance.
pub static BUNDLED_MAKI_THEMES: &[MakiThemeEntry] = &[
    // Personal Maki palettes (Kanagawa Maki, Rosé Pine Maki, Dark Daltonized v2)
    MakiThemeEntry {
        slug: "kanagawa_maki",
        name: "Kanagawa Maki",
        description: "Kanagawa wave base with Maki personal UI palette",
        toml: include_str!("themes/kanagawa_maki.toml"),
    },
    MakiThemeEntry {
        slug: "kanagawa_maki_ink",
        name: "Kanagawa Maki Ink",
        description: "Near-black bg with bright lifted Kanagawa pastels",
        toml: include_str!("themes/kanagawa_maki_ink.toml"),
    },
    MakiThemeEntry {
        slug: "kanagawa_maki_lotus",
        name: "Kanagawa Maki Lotus",
        description: "Warm rose and mauve tones over a dark plum background",
        toml: include_str!("themes/kanagawa_maki_lotus.toml"),
    },
    MakiThemeEntry {
        slug: "kanagawa_maki_slate",
        name: "Kanagawa Maki Slate",
        description: "Kanagawa palette over a dark slate-blue background",
        toml: include_str!("themes/kanagawa_maki_slate.toml"),
    },
    MakiThemeEntry {
        slug: "kanagawa_maki_storm",
        name: "Kanagawa Maki Storm",
        description: "Blue-shifted cool Kanagawa variant with grey-indigo sky",
        toml: include_str!("themes/kanagawa_maki_storm.toml"),
    },
    MakiThemeEntry {
        slug: "kanagawa_maki_wave",
        name: "Kanagawa Maki Wave",
        description: "Kanagawa wave classic with pastels nudged toward lavender",
        toml: include_str!("themes/kanagawa_maki_wave.toml"),
    },
    MakiThemeEntry {
        slug: "rose_pine_maki",
        name: "Rosé Pine Maki",
        description: "Rosé Pine base with Maki personal UI palette",
        toml: include_str!("themes/rose_pine_maki.toml"),
    },
    MakiThemeEntry {
        slug: "rose_pine_maki_bloom",
        name: "Rosé Pine Maki Bloom",
        description: "Warmer, saturated Rosé Pine pinks and violets",
        toml: include_str!("themes/rose_pine_maki_bloom.toml"),
    },
    MakiThemeEntry {
        slug: "rose_pine_maki_dusk",
        name: "Rosé Pine Maki Dusk",
        description: "Deeper background with cooler lavender-shifted palette",
        toml: include_str!("themes/rose_pine_maki_dusk.toml"),
    },
    MakiThemeEntry {
        slug: "rose_pine_maki_haze",
        name: "Rosé Pine Maki Haze",
        description: "Muted, desaturated, smoky Rosé Pine pastels",
        toml: include_str!("themes/rose_pine_maki_haze.toml"),
    },
    MakiThemeEntry {
        slug: "rose_pine_maki_midnight",
        name: "Rosé Pine Maki Midnight",
        description: "Near-black background where Rosé Pine pastels pop bright",
        toml: include_str!("themes/rose_pine_maki_midnight.toml"),
    },
    MakiThemeEntry {
        slug: "rose_pine_maki_slate",
        name: "Rosé Pine Maki Slate",
        description: "Rosé Pine hues over a dark slate-blue background",
        toml: include_str!("themes/rose_pine_maki_slate.toml"),
    },
    MakiThemeEntry {
        slug: "dark_daltonized_v2",
        name: "Dark Daltonized v2",
        description: "IBM colorblind-safe dark palette with Maki v2 UI overrides",
        toml: include_str!("themes/dark_daltonized_v2.toml"),
    },
    MakiThemeEntry {
        slug: "dark_daltonized",
        name: "Dark Daltonized",
        description: "IBM colorblind-safe dark palette (blue, orange, yellow)",
        toml: include_str!("themes/dark_daltonized.toml"),
    },
    // Maki curated dark themes
    MakiThemeEntry {
        slug: "kanagawa",
        name: "Kanagawa",
        description: "Traditional Japanese ink & woodblock print colors (Maki)",
        toml: include_str!("themes/kanagawa.toml"),
    },
    MakiThemeEntry {
        slug: "kanagawa_ink",
        name: "Kanagawa Ink",
        description: "Kanagawa lifted brighter over a near-black ink background",
        toml: include_str!("themes/kanagawa_ink.toml"),
    },
    MakiThemeEntry {
        slug: "kanagawa_plum",
        name: "Kanagawa Plum",
        description: "Kanagawa hues drifted toward rose and mauve over dark plum",
        toml: include_str!("themes/kanagawa_plum.toml"),
    },
    MakiThemeEntry {
        slug: "rose_pine",
        name: "Rosé Pine",
        description: "All natural pine, faux fur and a bit of soho vibes (Maki)",
        toml: include_str!("themes/rose_pine.toml"),
    },
    MakiThemeEntry {
        slug: "rose_pine_moon",
        name: "Rosé Pine Moon",
        description: "Deeper midnight indigo Rosé Pine variant (Maki)",
        toml: include_str!("themes/rose_pine_moon.toml"),
    },
    MakiThemeEntry {
        slug: "rose_pine_midnight",
        name: "Rosé Pine Midnight",
        description: "Rosé Pine pastels over a near-black midnight background",
        toml: include_str!("themes/rose_pine_midnight.toml"),
    },
    MakiThemeEntry {
        slug: "catppuccin_mocha",
        name: "Catppuccin Mocha",
        description: "Soothing pastel dark theme with lavender and peach (Maki)",
        toml: include_str!("themes/catppuccin_mocha.toml"),
    },
    MakiThemeEntry {
        slug: "catppuccin_macchiato",
        name: "Catppuccin Macchiato",
        description: "Medium dark comforting Catppuccin palette (Maki)",
        toml: include_str!("themes/catppuccin_macchiato.toml"),
    },
    MakiThemeEntry {
        slug: "catppuccin_frappe",
        name: "Catppuccin Frappé",
        description: "Subdued, low-contrast dark Catppuccin palette (Maki)",
        toml: include_str!("themes/catppuccin_frappe.toml"),
    },
    MakiThemeEntry {
        slug: "tokyonight",
        name: "Tokyo Night",
        description: "Clean Tokyo Night palette with vivid neon accents (Maki)",
        toml: include_str!("themes/tokyonight.toml"),
    },
    MakiThemeEntry {
        slug: "dracula",
        name: "Dracula",
        description: "Iconic purple, pink, and cyan dark theme (Maki)",
        toml: include_str!("themes/dracula.toml"),
    },
    MakiThemeEntry {
        slug: "gruvbox",
        name: "Gruvbox Dark",
        description: "Warm retro groove palette with rich ochre and amber (Maki)",
        toml: include_str!("themes/gruvbox.toml"),
    },
    MakiThemeEntry {
        slug: "nord",
        name: "Nord",
        description: "Arctic, north-bluish clean pastel palette (Maki)",
        toml: include_str!("themes/nord.toml"),
    },
    MakiThemeEntry {
        slug: "onedark",
        name: "One Dark",
        description: "Classic Atom One Dark balanced code palette (Maki)",
        toml: include_str!("themes/onedark.toml"),
    },
    MakiThemeEntry {
        slug: "solarized_dark",
        name: "Solarized Dark",
        description: "Ethan Schoonover's precision dark teal theme (Maki)",
        toml: include_str!("themes/solarized_dark.toml"),
    },
    MakiThemeEntry {
        slug: "ayu_dark",
        name: "Ayu Dark",
        description: "Deep ink background with warm amber highlights (Maki)",
        toml: include_str!("themes/ayu_dark.toml"),
    },
    MakiThemeEntry {
        slug: "ayu_mirage",
        name: "Ayu Mirage",
        description: "Softer slate variant of Ayu, easy on the eyes (Maki)",
        toml: include_str!("themes/ayu_mirage.toml"),
    },
    MakiThemeEntry {
        slug: "everforest_dark",
        name: "Everforest Dark",
        description: "Soothing natural organic green-tinted dark theme (Maki)",
        toml: include_str!("themes/everforest_dark.toml"),
    },
    MakiThemeEntry {
        slug: "github_dark",
        name: "GitHub Dark",
        description: "Official GitHub Dark dimmed interface theme (Maki)",
        toml: include_str!("themes/github_dark.toml"),
    },
    MakiThemeEntry {
        slug: "monokai_pro",
        name: "Monokai Pro",
        description: "Warm charcoal with vibrant magenta, yellow & cyan (Maki)",
        toml: include_str!("themes/monokai_pro.toml"),
    },
    MakiThemeEntry {
        slug: "nightfox",
        name: "Nightfox",
        description: "Balanced dark blue with clear teal & violet hues (Maki)",
        toml: include_str!("themes/nightfox.toml"),
    },
    MakiThemeEntry {
        slug: "carbonfox",
        name: "Carbonfox",
        description: "IBM Carbon-inspired near-black with electric blue accents",
        toml: include_str!("themes/carbonfox.toml"),
    },
    MakiThemeEntry {
        slug: "fleet_dark",
        name: "Fleet Dark",
        description: "JetBrains Fleet sleek dark charcoal and ice-blue palette",
        toml: include_str!("themes/fleet_dark.toml"),
    },
    MakiThemeEntry {
        slug: "material_darker",
        name: "Material Darker",
        description: "Neutral dark charcoal Material theme with violet & cyan",
        toml: include_str!("themes/material_darker.toml"),
    },
    MakiThemeEntry {
        slug: "night_owl",
        name: "Night Owl",
        description: "Deep midnight navy tuned for late-night reading",
        toml: include_str!("themes/night_owl.toml"),
    },
    MakiThemeEntry {
        slug: "vscode_dark_plus",
        name: "VSCode Dark+",
        description: "Classic Visual Studio Code Dark+ developer palette",
        toml: include_str!("themes/vscode_dark_plus.toml"),
    },
    MakiThemeEntry {
        slug: "zenburn",
        name: "Zenburn",
        description: "Low-contrast muted classic, kind at 2am (Maki)",
        toml: include_str!("themes/zenburn.toml"),
    },
    // Maki light themes (sorted to bottom automatically by luminance)
    MakiThemeEntry {
        slug: "catppuccin_latte",
        name: "Catppuccin Latte",
        description: "Warm, soothing light pastel palette (Maki)",
        toml: include_str!("themes/catppuccin_latte.toml"),
    },
    MakiThemeEntry {
        slug: "rose_pine_dawn",
        name: "Rosé Pine Dawn",
        description: "Warm creamy paper light Rosé Pine theme (Maki)",
        toml: include_str!("themes/rose_pine_dawn.toml"),
    },
    MakiThemeEntry {
        slug: "gruvbox_light",
        name: "Gruvbox Light",
        description: "Warm parchment cream retro light palette (Maki)",
        toml: include_str!("themes/gruvbox_light.toml"),
    },
    MakiThemeEntry {
        slug: "solarized_light",
        name: "Solarized Light",
        description: "Precision warm beige Solarized light theme (Maki)",
        toml: include_str!("themes/solarized_light.toml"),
    },
    MakiThemeEntry {
        slug: "ayu_light",
        name: "Ayu Light",
        description: "Crisp warm white with amber and sky accents (Maki)",
        toml: include_str!("themes/ayu_light.toml"),
    },
];

fn parse_rgb_hex(s: &str) -> Option<(u8, u8, u8)> {
    let hex = s.trim().strip_prefix('#')?;
    if hex.len() == 6 {
        let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
        let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
        let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
        Some((r, g, b))
    } else if hex.len() == 3 {
        let r = u8::from_str_radix(&hex[0..1], 16).ok()? * 17;
        let g = u8::from_str_radix(&hex[1..2], 16).ok()? * 17;
        let b = u8::from_str_radix(&hex[2..3], 16).ok()? * 17;
        Some((r, g, b))
    } else {
        None
    }
}

fn lerp_hex(from: &str, to: &str, t: f32) -> String {
    let t = t.clamp(0.0, 1.0);
    if let (Some((fr, fg, fb)), Some((tr, tg, tb))) = (parse_rgb_hex(from), parse_rgb_hex(to)) {
        let lerp = |a: u8, b: u8| -> u8 { (a as f32 + (b as f32 - a as f32) * t).round() as u8 };
        format!("#{:02x}{:02x}{:02x}", lerp(fr, tr), lerp(fg, tg), lerp(fb, tb))
    } else {
        from.to_string()
    }
}

fn resolve_maki_color(val: &str, palette: &HashMap<String, String>) -> Option<String> {
    let trimmed = val.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with('#') {
        return Some(trimmed.to_string());
    }
    if let Some(hex) = palette.get(trimmed) {
        return Some(hex.clone());
    }
    // Compatibility fallback for Catppuccin TOMLs whose [ui] references `peach`
    // while [palette] defines `orange`.
    if trimmed == "peach" {
        if let Some(hex) = palette.get("orange") {
            return Some(hex.clone());
        }
    }
    None
}

fn extract_maki_description(toml_str: &str) -> Option<String> {
    for line in toml_str.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(comment) = trimmed.strip_prefix('#') {
            let text = comment.trim();
            if !text.is_empty() && !text.starts_with("http") {
                return Some(text.to_string());
            }
        } else {
            break;
        }
    }
    None
}

fn title_case_slug(slug: &str) -> String {
    slug.split(['_', '-'])
        .filter(|s| !s.is_empty())
        .map(|word| {
            let mut chars = word.chars();
            match chars.next() {
                Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn normalize_theme_key(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(|c| c.to_lowercase())
        .collect()
}

impl ThemeConfig {
    /// Parse a Maki / Helix-compatible TOML theme into a [`ThemeConfig`].
    ///
    /// Preserves Maki's three-color UI hierarchy (`panel_border`, warm `accent`,
    /// and cool `active`/`item`), its recessed `tool_bg`/`background_2` surfaces,
    /// its `input_border` inactive border, its personal `user_bg` highlight tint,
    /// and its `markup.*` reader colors.
    pub fn from_maki_toml(
        name: &str,
        description: &str,
        toml_str: &str,
    ) -> Result<Self, String> {
        let table: toml::Table = toml::from_str(toml_str).map_err(|e| e.to_string())?;

        let palette: HashMap<String, String> = table
            .get("palette")
            .and_then(|v| v.as_table())
            .map(|t| {
                t.iter()
                    .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_owned())))
                    .collect()
            })
            .unwrap_or_default();

        let ui_table = table.get("ui").and_then(|v| v.as_table());

        let pal = |key: &str| -> Option<String> { palette.get(key).cloned() };

        let ui_fg = |key: &str| -> Option<String> {
            let entry = ui_table?.get(key)?.as_table()?;
            resolve_maki_color(entry.get("fg")?.as_str()?, &palette)
        };

        let ui_bg = |key: &str| -> Option<String> {
            let entry = ui_table?.get(key)?.as_table()?;
            resolve_maki_color(entry.get("bg")?.as_str()?, &palette)
        };

        let scope_fg = |key: &str| -> Option<String> {
            let entry = table.get(key)?.as_table()?;
            resolve_maki_color(entry.get("fg")?.as_str()?, &palette)
        };

        let bg = pal("background").ok_or_else(|| "missing palette.background".to_string())?;
        let fg = pal("foreground").ok_or_else(|| "missing palette.foreground".to_string())?;

        // Surface hierarchy: main bg, recessed sidebar/card bg, unfocused & focused selection.
        let bg_alt = ui_bg("tool_bg")
            .or_else(|| pal("background_2"))
            .or_else(|| pal("current_line"))
            .unwrap_or_else(|| bg.clone());

        let bg_cur = pal("current_line")
            .or_else(|| pal("selection"))
            .unwrap_or_else(|| bg_alt.clone());

        // Personal Maki themes set `ui.user.bg` (e.g. `user_bg = "#232e37"`),
        // giving selected rows/cards their signature slate highlight.
        let bg_sel = ui_bg("user")
            .or_else(|| pal("selection"))
            .unwrap_or_else(|| bg_cur.clone());

        let fg_subtle = pal("comment")
            .or_else(|| ui_fg("status_dim"))
            .unwrap_or_else(|| lerp_hex(&bg, &fg, 0.45));

        let fg_dim = pal("comment_lighter")
            .unwrap_or_else(|| lerp_hex(&fg_subtle, &fg, 0.42));

        let summary_fg = lerp_hex(&fg_subtle, &fg_dim, 0.65);

        // Maki's three-color UI accent harmony:
        //   - panel_border: signature pane/modal border & folder/header color
        //   - accent: warm accent (orange/gold/peach) for highlights & unread dots
        //   - active / item: cool secondary accent (cyan/foam/rose) for metadata & links
        let accent = ui_fg("accent")
            .or_else(|| ui_fg("panel_border"))
            .or_else(|| pal("orange"))
            .or_else(|| pal("blue"))
            .unwrap_or_else(|| fg.clone());

        let panel_border = ui_fg("panel_border").unwrap_or_else(|| accent.clone());

        let input_border = ui_fg("input_border").unwrap_or_else(|| bg_sel.clone());

        let active = ui_fg("active")
            .or_else(|| ui_fg("keybind_key"))
            .or_else(|| pal("cyan"))
            .unwrap_or_else(|| panel_border.clone());

        let item_fg = ui_fg("item").unwrap_or_else(|| active.clone());

        let asst_pfx = ui_fg("assistant_prefix")
            .or_else(|| pal("purple"))
            .unwrap_or_else(|| panel_border.clone());

        let error_fg = ui_fg("error")
            .or_else(|| pal("red"))
            .unwrap_or_else(|| "#f85149".to_string());

        let success_fg = ui_fg("todo_completed")
            .or_else(|| pal("green"))
            .unwrap_or_else(|| "#3fb950".to_string());

        let warning_fg = ui_fg("todo_in_progress")
            .or_else(|| pal("yellow"))
            .unwrap_or_else(|| "#d29922".to_string());

        // Reader typography from Maki's `markup.*` scopes
        let reader_h1 = scope_fg("markup.heading").unwrap_or_else(|| panel_border.clone());
        let reader_h2 = if asst_pfx != reader_h1 {
            asst_pfx.clone()
        } else {
            accent.clone()
        };
        let reader_h3 = active.clone();

        let reader_quote_border = ui_fg("plan_rule")
            .or_else(|| Some(asst_pfx.clone()))
            .unwrap_or_else(|| accent.clone());
        let reader_quote_fg = scope_fg("markup.quote").unwrap_or_else(|| fg_dim.clone());

        let reader_code_fg = scope_fg("markup.raw")
            .filter(|c| !c.eq_ignore_ascii_case(&fg))
            .unwrap_or_else(|| success_fg.clone());

        let reader_link = scope_fg("markup.link.text").unwrap_or_else(|| accent.clone());
        let reader_link_url = scope_fg("markup.link.url").unwrap_or_else(|| active.clone());

        Ok(ThemeConfig {
            name: name.to_string(),
            description: description.to_string(),

            bg: bg.clone(),
            fg: fg.clone(),
            fg_dim: fg_dim.clone(),
            fg_subtle: fg_subtle.clone(),
            accent: accent.clone(),
            accent_subtle: bg_cur,
            selection_bg: bg_sel.clone(),
            selection_fg: fg.clone(),

            border_active: panel_border.clone(),
            border_inactive: input_border.clone(),
            border_accent: accent.clone(),

            sidebar_bg: bg_alt.clone(),
            sidebar_header_fg: fg_subtle.clone(),
            sidebar_folder_fg: panel_border.clone(),
            sidebar_feed_fg: fg.clone(),
            sidebar_unread_badge_bg: bg_sel.clone(),
            sidebar_unread_badge_fg: active.clone(),

            article_list_bg: bg.clone(),
            article_card_bg: bg_alt.clone(),
            article_card_selected_bg: bg_sel,
            article_card_selected_border: panel_border.clone(),
            article_title_unread: fg.clone(),
            article_title_read: fg_dim.clone(),
            article_summary_fg: summary_fg,
            article_meta_fg: item_fg,
            article_unread_dot: accent,
            article_star: warning_fg.clone(),

            reader_bg: bg.clone(),
            reader_header_feed: panel_border.clone(),
            reader_header_author: fg_dim.clone(),
            reader_title: fg.clone(),
            reader_meta: fg_subtle,
            reader_divider: input_border,
            reader_body: fg,
            reader_h1,
            reader_h2,
            reader_h3,
            reader_quote_border,
            reader_quote_fg,
            reader_code_bg: bg_alt.clone(),
            reader_code_fg,
            reader_link,
            reader_link_url,

            status_bar_bg: bg_alt,
            status_bar_fg: fg_dim,
            modal_bg: bg,
            modal_border: panel_border,
            error_fg,
            success_fg,
            warning_fg,
        })
    }
}

pub fn parse_color(color_str: &str) -> Color {
    let s = color_str.trim();
    if s.is_empty() || s.eq_ignore_ascii_case("reset") {
        return Color::Reset;
    }
    if s.starts_with('#') {
        let hex = &s[1..];
        if hex.len() == 6 {
            if let (Ok(r), Ok(g), Ok(b)) = (
                u8::from_str_radix(&hex[0..2], 16),
                u8::from_str_radix(&hex[2..4], 16),
                u8::from_str_radix(&hex[4..6], 16),
            ) {
                return Color::Rgb(r, g, b);
            }
        } else if hex.len() == 3 {
            let r_char = &hex[0..1];
            let g_char = &hex[1..2];
            let b_char = &hex[2..3];
            let r_str = format!("{r_char}{r_char}");
            let g_str = format!("{g_char}{g_char}");
            let b_str = format!("{b_char}{b_char}");
            if let (Ok(r), Ok(g), Ok(b)) = (
                u8::from_str_radix(&r_str, 16),
                u8::from_str_radix(&g_str, 16),
                u8::from_str_radix(&b_str, 16),
            ) {
                return Color::Rgb(r, g, b);
            }
        }
    }

    match s.to_lowercase().as_str() {
        "black" => Color::Black,
        "red" => Color::Red,
        "green" => Color::Green,
        "yellow" => Color::Yellow,
        "blue" => Color::Blue,
        "magenta" => Color::Magenta,
        "cyan" => Color::Cyan,
        "gray" | "grey" => Color::Gray,
        "darkgray" | "darkgrey" | "dark_gray" => Color::DarkGray,
        "lightred" | "light_red" => Color::LightRed,
        "lightgreen" | "light_green" => Color::LightGreen,
        "lightyellow" | "light_yellow" => Color::LightYellow,
        "lightblue" | "light_blue" => Color::LightBlue,
        "lightmagenta" | "light_magenta" => Color::LightMagenta,
        "lightcyan" | "light_cyan" => Color::LightCyan,
        "white" => Color::White,
        _ => Color::Reset,
    }
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct Theme {
    pub config: ThemeConfig,

    pub bg: Color,
    pub fg: Color,
    pub fg_dim: Color,
    pub fg_subtle: Color,
    pub accent: Color,
    pub accent_subtle: Color,
    pub selection_bg: Color,
    pub selection_fg: Color,

    pub border_active: Color,
    pub border_inactive: Color,
    pub border_accent: Color,

    pub sidebar_bg: Color,
    pub sidebar_header_fg: Color,
    pub sidebar_folder_fg: Color,
    pub sidebar_feed_fg: Color,
    pub sidebar_unread_badge_bg: Color,
    pub sidebar_unread_badge_fg: Color,

    pub article_list_bg: Color,
    pub article_card_bg: Color,
    pub article_card_selected_bg: Color,
    pub article_card_selected_border: Color,
    pub article_title_unread: Color,
    pub article_title_read: Color,
    pub article_summary_fg: Color,
    pub article_meta_fg: Color,
    pub article_unread_dot: Color,
    pub article_star: Color,

    pub reader_bg: Color,
    pub reader_header_feed: Color,
    pub reader_header_author: Color,
    pub reader_title: Color,
    pub reader_meta: Color,
    pub reader_divider: Color,
    pub reader_body: Color,
    pub reader_h1: Color,
    pub reader_h2: Color,
    pub reader_h3: Color,
    pub reader_quote_border: Color,
    pub reader_quote_fg: Color,
    pub reader_code_bg: Color,
    pub reader_code_fg: Color,
    pub reader_link: Color,
    pub reader_link_url: Color,

    pub status_bar_bg: Color,
    pub status_bar_fg: Color,
    pub modal_bg: Color,
    pub modal_border: Color,
    pub error_fg: Color,
    pub success_fg: Color,
    pub warning_fg: Color,
}

impl From<ThemeConfig> for Theme {
    fn from(c: ThemeConfig) -> Self {
        Self {
            bg: parse_color(&c.bg),
            fg: parse_color(&c.fg),
            fg_dim: parse_color(&c.fg_dim),
            fg_subtle: parse_color(&c.fg_subtle),
            accent: parse_color(&c.accent),
            accent_subtle: parse_color(&c.accent_subtle),
            selection_bg: parse_color(&c.selection_bg),
            selection_fg: parse_color(&c.selection_fg),

            border_active: parse_color(&c.border_active),
            border_inactive: parse_color(&c.border_inactive),
            border_accent: parse_color(&c.border_accent),

            sidebar_bg: parse_color(&c.sidebar_bg),
            sidebar_header_fg: parse_color(&c.sidebar_header_fg),
            sidebar_folder_fg: parse_color(&c.sidebar_folder_fg),
            sidebar_feed_fg: parse_color(&c.sidebar_feed_fg),
            sidebar_unread_badge_bg: parse_color(&c.sidebar_unread_badge_bg),
            sidebar_unread_badge_fg: parse_color(&c.sidebar_unread_badge_fg),

            article_list_bg: parse_color(&c.article_list_bg),
            article_card_bg: parse_color(&c.article_card_bg),
            article_card_selected_bg: parse_color(&c.article_card_selected_bg),
            article_card_selected_border: parse_color(&c.article_card_selected_border),
            article_title_unread: parse_color(&c.article_title_unread),
            article_title_read: parse_color(&c.article_title_read),
            article_summary_fg: parse_color(&c.article_summary_fg),
            article_meta_fg: parse_color(&c.article_meta_fg),
            article_unread_dot: parse_color(&c.article_unread_dot),
            article_star: parse_color(&c.article_star),

            reader_bg: parse_color(&c.reader_bg),
            reader_header_feed: parse_color(&c.reader_header_feed),
            reader_header_author: parse_color(&c.reader_header_author),
            reader_title: parse_color(&c.reader_title),
            reader_meta: parse_color(&c.reader_meta),
            reader_divider: parse_color(&c.reader_divider),
            reader_body: parse_color(&c.reader_body),
            reader_h1: parse_color(&c.reader_h1),
            reader_h2: parse_color(&c.reader_h2),
            reader_h3: parse_color(&c.reader_h3),
            reader_quote_border: parse_color(&c.reader_quote_border),
            reader_quote_fg: parse_color(&c.reader_quote_fg),
            reader_code_bg: parse_color(&c.reader_code_bg),
            reader_code_fg: parse_color(&c.reader_code_fg),
            reader_link: parse_color(&c.reader_link),
            reader_link_url: parse_color(&c.reader_link_url),

            status_bar_bg: parse_color(&c.status_bar_bg),
            status_bar_fg: parse_color(&c.status_bar_fg),
            modal_bg: parse_color(&c.modal_bg),
            modal_border: parse_color(&c.modal_border),
            error_fg: parse_color(&c.error_fg),
            success_fg: parse_color(&c.success_fg),
            warning_fg: parse_color(&c.warning_fg),

            config: c,
        }
    }
}

impl Theme {
    /// Load a theme from a Maki / Helix-compatible TOML string.
    pub fn from_maki_toml(name: &str, description: &str, toml_str: &str) -> Result<Self, String> {
        ThemeConfig::from_maki_toml(name, description, toml_str).map(Self::from)
    }

    /// Load a custom theme `.toml` file (either Maki/Helix format or direct
    /// [`ThemeConfig`] format).
    pub fn from_toml_file(path: &Path) -> Result<Self, String> {
        let content = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        if let Ok(cfg) = toml::from_str::<ThemeConfig>(&content) {
            return Ok(cfg.into());
        }
        let slug = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("Custom");
        let name = title_case_slug(slug);
        let desc = extract_maki_description(&content)
            .unwrap_or_else(|| "Custom user theme".to_string());
        Self::from_maki_toml(&name, &desc, &content)
    }

    pub fn ratarss_dark() -> Self {
        ThemeConfig {
            name: "RataRSS Dark".to_string(),
            description: "Default sleek dark RSS desktop theme with crisp blue accents".to_string(),

            bg: "#16181c".to_string(),
            fg: "#eceff4".to_string(),
            fg_dim: "#9aa2b1".to_string(),
            fg_subtle: "#545b68".to_string(),
            accent: "#388bfd".to_string(),
            accent_subtle: "#1f3b64".to_string(),
            selection_bg: "#2b3547".to_string(),
            selection_fg: "#ffffff".to_string(),

            border_active: "#388bfd".to_string(),
            border_inactive: "#282c34".to_string(),
            border_accent: "#f0883e".to_string(),

            sidebar_bg: "#131418".to_string(),
            sidebar_header_fg: "#7d8590".to_string(),
            sidebar_folder_fg: "#58a6ff".to_string(),
            sidebar_feed_fg: "#d1d5db".to_string(),
            sidebar_unread_badge_bg: "#252b38".to_string(),
            sidebar_unread_badge_fg: "#89a4c7".to_string(),

            article_list_bg: "#16181d".to_string(),
            article_card_bg: "#1a1d24".to_string(),
            article_card_selected_bg: "#253347".to_string(),
            article_card_selected_border: "#388bfd".to_string(),
            article_title_unread: "#ffffff".to_string(),
            article_title_read: "#9aa2b1".to_string(),
            article_summary_fg: "#8b949e".to_string(),
            article_meta_fg: "#58a6ff".to_string(),
            article_unread_dot: "#388bfd".to_string(),
            article_star: "#e3b341".to_string(),

            reader_bg: "#16181d".to_string(),
            reader_header_feed: "#58a6ff".to_string(),
            reader_header_author: "#8b949e".to_string(),
            reader_title: "#ffffff".to_string(),
            reader_meta: "#6e7681".to_string(),
            reader_divider: "#30363d".to_string(),
            reader_body: "#d8dee9".to_string(),
            reader_h1: "#58a6ff".to_string(),
            reader_h2: "#79c0ff".to_string(),
            reader_h3: "#a5d6ff".to_string(),
            reader_quote_border: "#58a6ff".to_string(),
            reader_quote_fg: "#8b949e".to_string(),
            reader_code_bg: "#0d1117".to_string(),
            reader_code_fg: "#58a6ff".to_string(),
            reader_link: "#79c0ff".to_string(),
            reader_link_url: "#484f58".to_string(),

            status_bar_bg: "#0d1117".to_string(),
            status_bar_fg: "#8b949e".to_string(),
            modal_bg: "#161b22".to_string(),
            modal_border: "#388bfd".to_string(),
            error_fg: "#f85149".to_string(),
            success_fg: "#3fb950".to_string(),
            warning_fg: "#d29922".to_string(),
        }
        .into()
    }

    #[allow(dead_code)]
    pub fn netnewswire_dark() -> Self {
        Self::ratarss_dark()
    }

    pub fn ratarss_light() -> Self {
        ThemeConfig {
            name: "RataRSS Light".to_string(),
            description: "Clean Apple macOS inspired crisp light theme".to_string(),

            bg: "#ffffff".to_string(),
            fg: "#1d2129".to_string(),
            fg_dim: "#606770".to_string(),
            fg_subtle: "#8d949e".to_string(),
            accent: "#0066cc".to_string(),
            accent_subtle: "#e7f3ff".to_string(),
            selection_bg: "#e4edf7".to_string(),
            selection_fg: "#0055b3".to_string(),

            border_active: "#0066cc".to_string(),
            border_inactive: "#e1e4e8".to_string(),
            border_accent: "#f58220".to_string(),

            sidebar_bg: "#f5f6f8".to_string(),
            sidebar_header_fg: "#606770".to_string(),
            sidebar_folder_fg: "#0066cc".to_string(),
            sidebar_feed_fg: "#24292e".to_string(),
            sidebar_unread_badge_bg: "#e1e4e8".to_string(),
            sidebar_unread_badge_fg: "#444d56".to_string(),

            article_list_bg: "#ffffff".to_string(),
            article_card_bg: "#fafbfc".to_string(),
            article_card_selected_bg: "#e8f2fe".to_string(),
            article_card_selected_border: "#0066cc".to_string(),
            article_title_unread: "#1a1a1a".to_string(),
            article_title_read: "#586069".to_string(),
            article_summary_fg: "#586069".to_string(),
            article_meta_fg: "#0066cc".to_string(),
            article_unread_dot: "#0066cc".to_string(),
            article_star: "#d97706".to_string(),

            reader_bg: "#ffffff".to_string(),
            reader_header_feed: "#0066cc".to_string(),
            reader_header_author: "#586069".to_string(),
            reader_title: "#111827".to_string(),
            reader_meta: "#6b7280".to_string(),
            reader_divider: "#e5e7eb".to_string(),
            reader_body: "#1f2937".to_string(),
            reader_h1: "#0066cc".to_string(),
            reader_h2: "#1d4ed8".to_string(),
            reader_h3: "#2563eb".to_string(),
            reader_quote_border: "#0066cc".to_string(),
            reader_quote_fg: "#4b5563".to_string(),
            reader_code_bg: "#f3f4f6".to_string(),
            reader_code_fg: "#0066cc".to_string(),
            reader_link: "#0066cc".to_string(),
            reader_link_url: "#6b7280".to_string(),

            status_bar_bg: "#ebeef2".to_string(),
            status_bar_fg: "#4b5563".to_string(),
            modal_bg: "#ffffff".to_string(),
            modal_border: "#0066cc".to_string(),
            error_fg: "#cb2431".to_string(),
            success_fg: "#22863a".to_string(),
            warning_fg: "#b08800".to_string(),
        }
        .into()
    }

    #[allow(dead_code)]
    pub fn netnewswire_light() -> Self {
        Self::ratarss_light()
    }

    // ---- Additional RataRSS-native themes (beyond Maki's 46) ------------

    pub fn tokyo_night_storm() -> Self {
        Palette {
            name: "Tokyo Night Storm",
            description: "Slightly brighter Tokyo Night Storm variant",
            bg: "#24283b", bg_alt: "#1f2335", bg_sel: "#2f354f",
            fg: "#c0caf5", fg_dim: "#9aa5ce", fg_subtle: "#565f89",
            accent: "#7aa2f7", red: "#f7768e", green: "#9ece6a",
            yellow: "#e0af68", blue: "#7aa2f7", magenta: "#bb9af7", cyan: "#7dcfff",
        }
        .into()
    }

    pub fn tokyo_night_moon() -> Self {
        Palette {
            name: "Tokyo Night Moon",
            description: "Lighter, bluer sibling of Tokyo Night",
            bg: "#222436", bg_alt: "#1e2030", bg_sel: "#2f334d",
            fg: "#c8d3f5", fg_dim: "#a9b8e8", fg_subtle: "#636da6",
            accent: "#82aaff", red: "#ff757f", green: "#c3e88d",
            yellow: "#ffc777", blue: "#82aaff", magenta: "#c099ff", cyan: "#86e1fc",
        }
        .into()
    }

    pub fn gruvbox_material() -> Self {
        Palette {
            name: "Gruvbox Material",
            description: "Softened Gruvbox with lower saturation",
            bg: "#282828", bg_alt: "#1d2021", bg_sel: "#3c3836",
            fg: "#d4be98", fg_dim: "#bdae93", fg_subtle: "#928374",
            accent: "#a9b665", red: "#ea6962", green: "#a9b665",
            yellow: "#d8a657", blue: "#7daea3", magenta: "#d3869b", cyan: "#89b482",
        }
        .into()
    }

    pub fn material_ocean() -> Self {
        Palette {
            name: "Material Ocean",
            description: "Deep ocean blues from the Material palette",
            bg: "#0f111a", bg_alt: "#090b10", bg_sel: "#1f2233",
            fg: "#a6accd", fg_dim: "#8f96b3", fg_subtle: "#4b526d",
            accent: "#89ddff", red: "#f07178", green: "#c3e88d",
            yellow: "#ffcb6b", blue: "#82aaff", magenta: "#c792ea", cyan: "#89ddff",
        }
        .into()
    }

    pub fn iceberg() -> Self {
        Palette {
            name: "Iceberg",
            description: "Cold blue-grey with restrained accents",
            bg: "#161821", bg_alt: "#0f1117", bg_sel: "#272c42",
            fg: "#c6c8d1", fg_dim: "#a3a6b3", fg_subtle: "#6b7089",
            accent: "#84a0c6", red: "#e27878", green: "#b4be82",
            yellow: "#e2a478", blue: "#84a0c6", magenta: "#a093c7", cyan: "#89b8c2",
        }
        .into()
    }

    pub fn oxocarbon() -> Self {
        Palette {
            name: "Oxocarbon",
            description: "IBM Carbon-derived near-black with vivid accents",
            bg: "#161616", bg_alt: "#0d0d0d", bg_sel: "#262626",
            fg: "#f2f4f8", fg_dim: "#c6c6c6", fg_subtle: "#6f6f6f",
            accent: "#33b1ff", red: "#ee5396", green: "#42be65",
            yellow: "#ffe97b", blue: "#33b1ff", magenta: "#be95ff", cyan: "#3ddbd9",
        }
        .into()
    }

    pub fn melange_dark() -> Self {
        Palette {
            name: "Melange Dark",
            description: "Warm cocoa browns, low glare",
            bg: "#292522", bg_alt: "#211f1c", bg_sel: "#403a35",
            fg: "#ece1d7", fg_dim: "#c1a78e", fg_subtle: "#867462",
            accent: "#d3a94a", red: "#d47766", green: "#85b695",
            yellow: "#ebc06d", blue: "#a3a9ce", magenta: "#cf9bc2", cyan: "#89b3b6",
        }
        .into()
    }

    pub fn poimandres() -> Self {
        Palette {
            name: "Poimandres",
            description: "Muted teal-on-navy, minimal and calm",
            bg: "#1b1e28", bg_alt: "#171922", bg_sel: "#282c39",
            fg: "#a6accd", fg_dim: "#8f95b2", fg_subtle: "#506477",
            accent: "#5de4c7", red: "#d0679d", green: "#5de4c7",
            yellow: "#fffac2", blue: "#89ddff", magenta: "#fcc5e9", cyan: "#add7ff",
        }
        .into()
    }

    pub fn vesper() -> Self {
        Palette {
            name: "Vesper",
            description: "Near-monochrome dark with a single warm accent",
            bg: "#101010", bg_alt: "#0a0a0a", bg_sel: "#232323",
            fg: "#ffffff", fg_dim: "#a0a0a0", fg_subtle: "#505050",
            accent: "#ffc799", red: "#ff8080", green: "#99ffe4",
            yellow: "#ffc799", blue: "#a0a0a0", magenta: "#ffcfa8", cyan: "#99ffe4",
        }
        .into()
    }

    pub fn flexoki_dark() -> Self {
        Palette {
            name: "Flexoki Dark",
            description: "Inky paper-inspired palette tuned for reading",
            bg: "#100f0f", bg_alt: "#1c1b1a", bg_sel: "#282726",
            fg: "#cecdc3", fg_dim: "#b7b5ac", fg_subtle: "#6f6e69",
            accent: "#d0a215", red: "#d14d41", green: "#879a39",
            yellow: "#d0a215", blue: "#4385be", magenta: "#ce5d97", cyan: "#3aa99f",
        }
        .into()
    }

    pub fn cyberpunk_neon() -> Self {
        Palette {
            name: "Cyberpunk Neon",
            description: "High-contrast synthwave neon cyberpunk palette",
            bg: "#05050f", bg_alt: "#080616", bg_sel: "#24183a",
            fg: "#f0f0ff", fg_dim: "#8888b0", fg_subtle: "#444470",
            accent: "#00ffcc", red: "#ff0055", green: "#00ffcc",
            yellow: "#ffe600", blue: "#00e5ff", magenta: "#ff007f", cyan: "#00e5ff",
        }
        .into()
    }

    pub fn horizon() -> Self {
        Palette {
            name: "Horizon",
            description: "Warm dusk dual-tone neon purple and apricot theme",
            bg: "#1c1e26", bg_alt: "#16171d", bg_sel: "#2e303e",
            fg: "#d5d8da", fg_dim: "#9da0a2", fg_subtle: "#6c6f71",
            accent: "#e95678", red: "#e95678", green: "#29d398",
            yellow: "#fac29a", blue: "#26bbd9", magenta: "#b877db", cyan: "#26bbd9",
        }
        .into()
    }

    pub fn minimal_mono() -> Self {
        Palette {
            name: "Minimal Monochrome",
            description: "High contrast minimalist black and white terminal",
            bg: "#000000", bg_alt: "#0d0d0d", bg_sel: "#222222",
            fg: "#ffffff", fg_dim: "#999999", fg_subtle: "#555555",
            accent: "#ffffff", red: "#ffffff", green: "#ffffff",
            yellow: "#ffffff", blue: "#ffffff", magenta: "#cccccc", cyan: "#dddddd",
        }
        .into()
    }

    // ---- Additional Light themes ----------------------------------------

    pub fn github_light() -> Self {
        Palette {
            name: "GitHub Light",
            description: "Official GitHub clean light theme",
            bg: "#ffffff", bg_alt: "#f6f8fa", bg_sel: "#ddf4ff",
            fg: "#1f2328", fg_dim: "#656d76", fg_subtle: "#8c959f",
            accent: "#0969da", red: "#cf222e", green: "#1a7f37",
            yellow: "#9a6700", blue: "#0969da", magenta: "#8250df", cyan: "#0550ae",
        }
        .into()
    }

    pub fn everforest_light() -> Self {
        Palette {
            name: "Everforest Light",
            description: "Soothing natural organic green-tinted light theme",
            bg: "#fdf6e3", bg_alt: "#f4f0d9", bg_sel: "#eaedc8",
            fg: "#4c555b", fg_dim: "#7a8478", fg_subtle: "#939f91",
            accent: "#8da101", red: "#f85552", green: "#8da101",
            yellow: "#dfa000", blue: "#3a94c5", magenta: "#df69ba", cyan: "#35a77c",
        }
        .into()
    }

    pub fn papercolor_light() -> Self {
        Palette {
            name: "PaperColor Light",
            description: "High-contrast paper white, strong primaries",
            bg: "#eeeeee", bg_alt: "#e4e4e4", bg_sel: "#d0d0d0",
            fg: "#444444", fg_dim: "#5f5f5f", fg_subtle: "#878787",
            accent: "#0087af", red: "#af0000", green: "#008700",
            yellow: "#d75f00", blue: "#0087af", magenta: "#8700af", cyan: "#005f87",
        }
        .into()
    }

    pub fn flexoki_light() -> Self {
        Palette {
            name: "Flexoki Light",
            description: "Warm paper tone designed for long reading",
            bg: "#fffcf0", bg_alt: "#f2f0e5", bg_sel: "#e6e4d9",
            fg: "#100f0f", fg_dim: "#403e3c", fg_subtle: "#878580",
            accent: "#bc5215", red: "#af3029", green: "#66800b",
            yellow: "#ad8301", blue: "#205ea6", magenta: "#a02f6f", cyan: "#24837b",
        }
        .into()
    }

    pub fn melange_light() -> Self {
        Palette {
            name: "Melange Light",
            description: "Soft sand tones, the light side of Melange",
            bg: "#f1f1f1", bg_alt: "#e9e1db", bg_sel: "#dcd3cd",
            fg: "#54433a", fg_dim: "#6b5a50", fg_subtle: "#a98a78",
            accent: "#a06d00", red: "#c77b8b", green: "#6e9b72",
            yellow: "#bc5c00", blue: "#7892bd", magenta: "#be79bb", cyan: "#739797",
        }
        .into()
    }

    pub fn tokyo_night_day() -> Self {
        Palette {
            name: "Tokyo Night Day",
            description: "Daylight counterpart to Tokyo Night",
            bg: "#e1e2e7", bg_alt: "#d0d5e3", bg_sel: "#c4c8da",
            fg: "#3760bf", fg_dim: "#535f89", fg_subtle: "#848cb5",
            accent: "#2e7de9", red: "#f52a65", green: "#587539",
            yellow: "#8c6c3e", blue: "#2e7de9", magenta: "#9854f1", cyan: "#007197",
        }
        .into()
    }

    pub fn iceberg_light() -> Self {
        Palette {
            name: "Iceberg Light",
            description: "Pale blue-grey, the light Iceberg variant",
            bg: "#e8e9ec", bg_alt: "#dcdfe7", bg_sel: "#cad0de",
            fg: "#33374c", fg_dim: "#575f78", fg_subtle: "#8389a3",
            accent: "#2d539e", red: "#cc517a", green: "#668e3d",
            yellow: "#c57339", blue: "#2d539e", magenta: "#7759b4", cyan: "#3f83a6",
        }
        .into()
    }

    /// Discover optional user-defined `.toml` themes in `<config_dir>/themes/`.
    fn load_user_themes() -> Vec<Theme> {
        let dir = AppConfig::get_config_dir().join("themes");
        let Ok(entries) = fs::read_dir(&dir) else {
            return Vec::new();
        };
        let mut paths: Vec<_> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|ext| ext == "toml"))
            .collect();
        paths.sort();

        paths
            .into_iter()
            .filter_map(|p| Self::from_toml_file(&p).ok())
            .collect()
    }

    pub fn all_presets() -> Vec<Theme> {
        let mut presets = Vec::with_capacity(BUNDLED_MAKI_THEMES.len() + 24);

        presets.push(Self::ratarss_dark());
        presets.push(Self::ratarss_light());

        // All 46 bundled Maki themes
        for entry in BUNDLED_MAKI_THEMES {
            if let Ok(theme) = Self::from_maki_toml(entry.name, entry.description, entry.toml) {
                presets.push(theme);
            }
        }

        // Extra RataRSS-native dark & light themes
        presets.extend([
            Self::tokyo_night_storm(),
            Self::tokyo_night_moon(),
            Self::gruvbox_material(),
            Self::material_ocean(),
            Self::iceberg(),
            Self::oxocarbon(),
            Self::melange_dark(),
            Self::poimandres(),
            Self::vesper(),
            Self::flexoki_dark(),
            Self::cyberpunk_neon(),
            Self::horizon(),
            Self::minimal_mono(),
            Self::github_light(),
            Self::everforest_light(),
            Self::papercolor_light(),
            Self::flexoki_light(),
            Self::melange_light(),
            Self::tokyo_night_day(),
            Self::iceberg_light(),
        ]);

        // Merge user-defined themes from `<config_dir>/themes/*.toml`
        // (user overrides replace bundled themes with the same normalized name).
        for user_theme in Self::load_user_themes() {
            let key = normalize_theme_key(&user_theme.config.name);
            if let Some(existing) = presets
                .iter_mut()
                .find(|t| normalize_theme_key(&t.config.name) == key)
            {
                *existing = user_theme;
            } else {
                presets.push(user_theme);
            }
        }

        // Light themes go last. Judged by the background's luminance rather
        // than by name, so a theme is classified by how it actually looks and
        // nothing has to be kept in a parallel list.
        //
        // `sort_by_key` is stable, so the curated order within each group holds.
        presets.sort_by_key(|t| t.is_light());
        presets
    }

    /// Whether this theme reads as a light theme, from the perceived luminance
    /// of its background.
    pub fn is_light(&self) -> bool {
        fn channel(hex: &str, at: usize) -> f32 {
            u8::from_str_radix(hex.get(at..at + 2).unwrap_or("00"), 16).unwrap_or(0) as f32 / 255.0
        }
        let hex = self.config.bg.trim_start_matches('#');
        if hex.len() < 6 {
            return false;
        }
        // Rec. 709 luma; 0.5 splits every bundled palette correctly.
        let luma = 0.2126 * channel(hex, 0) + 0.7152 * channel(hex, 2) + 0.0722 * channel(hex, 4);
        luma > 0.5
    }

    pub fn by_name(name: &str) -> Self {
        if name.eq_ignore_ascii_case("NetNewsWire Dark") || name.eq_ignore_ascii_case("RataRSS Dark")
        {
            return Self::ratarss_dark();
        }
        if name.eq_ignore_ascii_case("NetNewsWire Light")
            || name.eq_ignore_ascii_case("RataRSS Light")
        {
            return Self::ratarss_light();
        }

        let presets = Self::all_presets();

        // 1. Exact case-insensitive match against display name
        if let Some(found) = presets
            .iter()
            .find(|t| t.config.name.eq_ignore_ascii_case(name))
        {
            return found.clone();
        }

        // 2. Match against Maki slugs (e.g. `kanagawa_maki`, `tokyonight`, `gruvbox`, `onedark`)
        if let Some(entry) = BUNDLED_MAKI_THEMES
            .iter()
            .find(|e| e.slug.eq_ignore_ascii_case(name))
        {
            if let Some(found) = presets
                .iter()
                .find(|t| t.config.name.eq_ignore_ascii_case(entry.name))
            {
                return found.clone();
            }
        }

        // 3. Normalized alphanumeric match (e.g. `rose-pine-maki` or `catppuccin frappe`)
        let target = normalize_theme_key(name);
        if let Some(found) = presets
            .iter()
            .find(|t| normalize_theme_key(&t.config.name) == target)
        {
            return found.clone();
        }

        Self::ratarss_dark()
    }

    // Helper styles
    pub fn title_style(&self, unread: bool) -> Style {
        if unread {
            Style::default()
                .fg(self.article_title_unread)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(self.article_title_read)
        }
    }

    pub fn active_border_style(&self) -> Style {
        Style::default()
            .fg(self.border_active)
            .add_modifier(Modifier::BOLD)
    }

    pub fn inactive_border_style(&self) -> Style {
        Style::default().fg(self.border_inactive)
    }
}
