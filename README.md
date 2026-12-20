# 📰 RataRSS

A modern, beautiful, extremely fast RSS reader for your terminal.

Built with [Ratatui](https://ratatui.rs) in Rust.

![Rust](https://img.shields.io/badge/Rust-1.75%2B-orange.svg)
![Ratatui](https://img.shields.io/badge/Ratatui-0.29-blue.svg)
![License](https://img.shields.io/badge/license-MIT-green.svg)

---

RataRSS keeps every article you have ever fetched, compressed, on disk — and
still opens one in about **35 microseconds**. It reads like a native app, runs in
any terminal, and never makes you wait.

![RataRSS three-pane layout](docs/screenshots/three-panes.png)

<p align="center"><em>Sidebar, article list and reader — Catppuccin Macchiato.</em></p>

---

## It's Fast

Every number below was measured on a real library: **13,098 articles across 474
feeds**, a 21 MB database, on an ordinary laptop.

| Action | Time |
|---|---|
| Open an article — fetch, decompress, format | **35 µs** median · 49 µs p90 · 164 µs p99 |
| Open *All Unread* — 12,864 articles | **8.9 ms** |
| Open *Today* — 4,224 articles | **1.6 ms** |
| Fuzzy search, per keystroke, across 13,098 articles | **8–10 ms** |
| Resident memory, whole app | **21 MB** |

Nothing is precomputed overnight. There is no background daemon. The speed comes
from four decisions.

**The list never touches a compressed column.** Every article stores a short
plain-text snippet beside its compressed body, so drawing a list of 13,000
articles decompresses exactly nothing. Only the article you are actually reading
is ever expanded.

**The database sorts with an index, not a temp table.** Views order by a stored
sort key with covering indexes behind it, so SQLite walks rows that are already in
order instead of sorting the whole table on every click.

**Frames copy nothing.** Panes borrow the article list rather than cloning it, and
the reader holds its formatted, wrapped, styled text until the article, the pane
width or the theme actually changes. Scrolling redraws; it does not re-parse.

**The event loop sleeps.** It idles at 250 ms, wakes to 100 ms only while syncing,
and drains a whole burst of input before drawing — so holding `j` scrolls with the
key instead of trailing a frame behind it.

---

## It Remembers

Your library is an embedded SQLite database in WAL mode. **Nothing is ever deleted
unless you delete it.** No article cap, no retention window, no silent pruning.

Bodies and summaries are transparently compressed with **Zstandard** — typically
75–85% smaller. The library above holds 5.3 MB of compressed text and decompresses
at gigabytes per second, which is why opening an article is dominated by
formatting rather than by I/O.

Feeds sync concurrently in the background, ten at a time, without ever blocking
the interface.

---

## It Learns

RataRSS includes local **embedding + online supervised ranking** that learns your
taste as you read — in pure Rust, with no GPU, no Python, no cloud API, and
almost no added latency.

Press `1`–`9` on any article in the list or reader (`9` best, `1` worst; `0`
clears) to label it. Press `S` to toggle any view between *Newest* and *Score*
order, or open **For You** in the sidebar to read unread articles ranked best
first.

**Static embeddings, ~100,000 docs/sec.** RataRSS embeds articles with
[`erikkaum/lattice-retrieval`](https://huggingface.co/erikkaum/lattice-retrieval)
(1,024-d static Matryoshka embeddings) — an integer lookup-and-pool table rather
than a transformer forward pass. On first run (`E` or `--embed`), it downloads
once and compacts the 125 MB weights into a **30 MB** memory-mapped `int8` file,
deleting the raw download. Measured on a laptop CPU via `--bench-embed 10000`,
embedding **10,000 articles takes ~100 ms** (~10 µs/article), plus **~32 ms** to
quantize and write them (~0.66 s for 50,000 articles). Titles (0.65) and bodies
(0.35, capped at 4,000 characters) are pooled and L2-normalized separately so a
long body never drowns out a headline.

**Memory-mapped `int8` vector store.** Document vectors live on disk in
fixed-stride `int8` records (~1 KB per article, 4× smaller than `f32`) with
zero-copy reads and >0.9995 cosine fidelity. Once the model is cached, newly
synced articles are embedded and scored automatically after each refresh.

**Online supervised ridge regression (RLS + periodic full refit).** Every `1`–`9`
rating (or `0` to clear) queues an asynchronous update and rescore in the
background without dropping rapid keystrokes. The linear model combines the
1,024-d embedding with four compact metadata features — standardized `log1p`
length and its square (capturing preference for short or long reads, or a sweet
spot) plus leave-one-out Empirical Bayes feed and author priors — and an
unpenalized intercept.

- **Fast path (9 of every 10 ratings):** Recursive Least Squares (RLS) /
  Sherman–Morrison maintains the exact inverse regularized Gram matrix
  `P_t = G_t(λ)^{-1}` in `O(d²)` per step rather than `O(d³)` inversion —
  handling new ratings (rank-1 update), re-ratings, and cleared ratings (rank-1
  downdate) in **~155 µs** at 1,024-d. The `f64` inverse Gram state is cached in
  memory during a session and persisted in a compact binary `.rls` sidecar.
- **Full exact Ridge (every 10th rating):** Runs exact closed-form Cholesky
  ridge regression — dual (`n × n`) with exact LOOCV and Woodbury `P_t` while
  `n < d`, switching to primal (`d × d`) with GCV once `n >= d` — to re-select
  regularization `λ`, recalibrate length standardization and LOO Empirical Bayes
  priors, and rebuild `P_t` fresh.
- **Hand-tuned SIMD kernels:** Explicit multi-accumulator `aarch64` NEON and
  runtime-dispatched `x86_64` AVX2+FMA / SSE2 kernels accelerate 4-row
  register-blocked `P_t φ` matvecs, bit-for-bit symmetric FMA rank-1 updates,
  Cholesky factorizations, and parallel `int8` article scoring directly against
  the memory-mapped store.

**Zero latency on the reading path.** Predicted scores are stored in an indexed
SQLite column, so opening *For You* or toggling score sort (`S`) walks an index
just like *Today* or *All Unread*. Embedding and retraining always run off the
UI thread, leaving scrolling and article opens untouched.

---

## Three panes

**Sidebar** — Smart views (*Today*, *For You*, *All Unread*, *Starred*, *All
Articles*) above your folders and feeds, each with an unread badge. Folders
collapse.

**Article list** — Multi-line cards: unread dot, star, title, snippet, source,
optional rating/score, and a relative timestamp.

**Reader** — Real typography: headings, blockquotes, code blocks, lists and links.
Links are drawn underlined and **open in your browser when you click them**.

Move between panes with `Tab`, arrow keys, `h`/`l`, or by clicking. Jump straight
to one with `1`, `2`, `3` from the sidebar (or `Alt+1`, `Alt+2`, `Alt+3` from the
list and reader, where `1`–`9` rate articles). Scroll with `j`/`k`, arrows,
`PageUp`/`PageDown`, `Space`, or the mouse wheel — the wheel scrolls whichever
pane is under the pointer.

Press `f` for **Zen mode** and the focused pane fills the screen.

<p align="center">
  <img src="docs/screenshots/zen-mode.png" alt="Zen mode: the article list filling the screen" width="480">
</p>

<p align="center"><em>Zen mode — one pane, nothing else.</em></p>

---

## Fuzzy finding

`Ctrl+A` finds **articles** in the current view. `Ctrl+F` finds **feeds** — the
sidebar collapses to a flat, best-first list; arrows move, `Enter` opens, `Esc`
restores.

Matching is subsequence-based and ranked, so `bm` finds *Bloomberg Markets* and
`hn` finds *Hacker News*. Word starts, prefixes and consecutive runs score higher,
which puts the result you meant at the top rather than merely somewhere in the
list.

---

## Yours to shape

**68 built-in themes** (plus custom `.toml` themes from
`~/.config/ratarss/themes/`): RataRSS Dark and Light, 46 Maki / Helix-compatible
palettes — including the Kanagawa Maki and Rosé Pine Maki families, all four
Catppuccins, Tokyo Night, Gruvbox, Nord, Dracula, Solarized, Rosé Pine, Monokai
Pro, One Dark, GitHub, Kanagawa, Everforest, Nightfox, Carbonfox, Ayu (Dark,
Mirage, Light), Material Darker, Fleet Dark, Night Owl, VS Code Dark+, Zenburn
and Dark Daltonized — plus 20 extra RataRSS-native palettes (Tokyo Night
Storm/Moon/Day, Gruvbox Material, Material Ocean, Horizon, Iceberg, Oxocarbon,
Melange, Poimandres, Vesper, Flexoki, PaperColor, Cyberpunk Neon and Minimal
Monochrome).

Light themes always sort to the bottom of the picker — classified by measuring
each palette's background, not by trusting its name. Browsing the theme picker
(`T`) previews each palette live with inline color swatches, and `Esc` restores
your previous theme.

Press `/` for settings. Everything saves the moment you change it:

- **Theme**, with a live-preview picker (`T`)
- **Content padding**, 0–6 cells
- **Article spacing**, in half-row steps
- **Icons on or off** — every emoji in the interface disappears
- **Shortcut hints** in the status bar, or toggle them anywhere with `??`
- **Pane proportions**, auto-refresh, refresh interval, mark-read behaviour

![Settings menu](docs/screenshots/settings.png)

<p align="center"><em>Settings open over the Horizon theme. Every change saves immediately.</em></p>

Every key is rebindable in `~/.config/ratarss/config.toml`.

The interface itself stays out of the way: one status line at the bottom, no
header bar, no chrome you did not ask for.

---

## Quick start

```bash
git clone https://github.com/deep-blue-dark-red/RataRSS.git
cd RataRSS
cargo build --release
./target/release/ratarss
```

The binary is ~10 MB and depends on nothing but your terminal. SQLite is compiled
in.

### Bring your feeds

```bash
ratarss --import subscriptions.opml     # OPML 1.0 and 2.0, nested folders
ratarss --export backup.opml
ratarss --add https://example.com/feed --folder News
ratarss --theme "Rosé Pine"
```

Or do it in the app: `a` to add a feed or import OPML, `e` to export. Point `--add`
at a website rather than a feed and RataRSS will discover the feed for you.

### Embed and rank from the CLI

```bash
ratarss --embed                         # download/compact model and embed new articles
ratarss --train                         # fit ridge model on 1–9 ratings and rescore all
ratarss --rate <ARTICLE_ID> 8           # rate an article 1–9 (0 clears)
ratarss --score-top 20                  # print top 20 unread articles by predicted score
ratarss --embed-stats                   # inspect vector DB and ridge model stats
ratarss --bench-embed 10000             # benchmark embedding throughput on your CPU
```

---

## Keys

| | |
|---|---|
| `Tab` / `Shift+Tab` | Cycle panes |
| `1` `2` `3` (`Alt+1` `2` `3`) | Sidebar / articles / reader |
| `j` `k` · arrows · wheel | Move and scroll |
| `g` / `G` | Top / bottom |
| `Cmd+[` / `Cmd+]` (`[` / `]`) | Back / forward history |
| `Shift+[` / `Shift+]` | Resize article panel |
| `Enter` | Open selection |
| `Ctrl+A` / `Ctrl+F` | Fuzzy find articles / feeds |
| `1`–`9` / `0` | Rate article / clear rating (retrains online) |
| `S` | Toggle sort: Newest / Score |
| `E` | Embed new articles & retrain scorer |
| `m` / `M` | Mark read / mark all read |
| `s` | Star |
| `o` | Open in browser |
| `y` | Copy link |
| `r` / `R` | Refresh feed / all feeds |
| `a` / `e` / `d` | Add / export / delete |
| `f` | Zen mode |
| `/` · `T` | Settings · themes |
| `?` · `??` | Help · toggle status-bar hints |
| `q` | Quit |

---

## Building

```bash
cargo test              # unit, integration and render tests
cargo build --release   # LTO, single codegen unit
```

Requires Rust 1.75+ and a terminal with 24-bit colour. Developed and measured on
macOS.

---

## License

MIT.
