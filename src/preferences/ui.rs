//! Lightweight terminal UI primitives for Dagtie's interactive home.
//! Uses crossterm when compiled with the `tui` feature and falls back to
//! zero-dependency styled ANSI output on minimal builds.
use super::Language;
use rust_agent_cli_dev::workspace::Result;
use std::{
    env,
    io::{self, Write},
    path::Path,
};

#[cfg(feature = "tui")]
use crossterm::{
    cursor::{Hide, MoveTo, Show},
    event::{self, Event, KeyCode, KeyEventKind, KeyModifiers},
    execute,
    terminal::{self, Clear, ClearType, EnterAlternateScreen, LeaveAlternateScreen},
};
#[cfg(feature = "tui")]
use signal_hook::{consts::TERM_SIGNALS, flag};
#[cfg(feature = "tui")]
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Tone {
    Plain,
    Muted,
    Accent,
    Blue,
    Green,
    Yellow,
    Red,
}

#[derive(Clone)]
pub(super) struct MenuItem {
    pub key: Option<char>,
    pub title: String,
    pub subtitle: String,
    pub badge: Option<(String, Tone)>,
}

impl MenuItem {
    pub fn new(key: Option<char>, title: impl Into<String>, subtitle: impl Into<String>) -> Self {
        Self {
            key,
            title: title.into(),
            subtitle: subtitle.into(),
            badge: None,
        }
    }

    pub fn with_badge(mut self, text: impl Into<String>, tone: Tone) -> Self {
        self.badge = Some((text.into(), tone));
        self
    }
}

#[derive(Clone)]
pub(super) struct Banner {
    pub tone: Tone,
    pub text: String,
}

impl Banner {
    pub fn ok(text: impl Into<String>) -> Self {
        Self {
            tone: Tone::Green,
            text: text.into(),
        }
    }

    pub fn warn(text: impl Into<String>) -> Self {
        Self {
            tone: Tone::Yellow,
            text: text.into(),
        }
    }

    pub fn err(text: impl Into<String>) -> Self {
        Self {
            tone: Tone::Red,
            text: text.into(),
        }
    }
}

#[derive(Clone)]
pub(super) struct StyledLine {
    pub text: String,
    pub tone: Tone,
    pub bold: bool,
}

impl StyledLine {
    pub fn plain(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            tone: Tone::Plain,
            bold: false,
        }
    }

    pub fn muted(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            tone: Tone::Muted,
            bold: false,
        }
    }

    pub fn accent(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            tone: Tone::Accent,
            bold: true,
        }
    }

    pub fn toned(text: impl Into<String>, tone: Tone, bold: bool) -> Self {
        Self {
            text: text.into(),
            tone,
            bold,
        }
    }
}

/// Manages alternate screen lifetime when the `tui` feature is enabled.
pub(super) struct Session {
    #[cfg(feature = "tui")]
    active: bool,
    #[cfg(feature = "tui")]
    stop: Arc<AtomicBool>,
    #[cfg(feature = "tui")]
    interrupted: Arc<AtomicBool>,
}

impl Session {
    pub fn start() -> Result<Self> {
        #[cfg(feature = "tui")]
        {
            let stop = Arc::new(AtomicBool::new(false));
            let interrupted = Arc::new(AtomicBool::new(false));
            for &sig in TERM_SIGNALS.iter().chain([&libc::SIGHUP]) {
                if sig == libc::SIGINT {
                    let _ = flag::register(sig, interrupted.clone());
                } else {
                    let _ = flag::register(sig, stop.clone());
                }
            }
            let mut out = io::stdout();
            let active = execute!(out, EnterAlternateScreen).is_ok();
            Ok(Self {
                active,
                stop,
                interrupted,
            })
        }
        #[cfg(not(feature = "tui"))]
        {
            Ok(Self {})
        }
    }

    pub fn stopped(&self) -> bool {
        #[cfg(feature = "tui")]
        {
            self.stop.load(Ordering::Relaxed) || self.interrupted.load(Ordering::Relaxed)
        }
        #[cfg(not(feature = "tui"))]
        {
            false
        }
    }

    pub fn clear_screen(&self) {
        #[cfg(feature = "tui")]
        if self.active {
            let mut out = io::stdout();
            let _ = execute!(out, Clear(ClearType::All), MoveTo(0, 0));
            return;
        }
        let mut out = io::stdout();
        let _ = out.write_all(b"\n");
        let _ = out.flush();
    }

    pub fn suspend_for_external<F: FnOnce() -> Result<()>>(&self, f: F) -> Result<()> {
        #[cfg(feature = "tui")]
        if self.active {
            let _ = terminal::disable_raw_mode();
            let mut out = io::stdout();
            let _ = execute!(out, Show, LeaveAlternateScreen);
            let res = f();
            // Ctrl+C stops the external foreground command (e.g. `dagtie web`) and
            // returns cleanly to the CLI home menu; SIGTERM/SIGHUP still exits.
            self.interrupted.store(false, Ordering::Relaxed);
            let _ = execute!(out, EnterAlternateScreen);
            return res;
        }
        f()
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        #[cfg(feature = "tui")]
        {
            let _ = terminal::disable_raw_mode();
            let mut out = io::stdout();
            if self.active {
                let _ = execute!(out, Show, LeaveAlternateScreen);
            } else {
                let _ = execute!(out, Show);
            }
            let _ = out.write_all(b"\x1b[0m");
            let _ = out.flush();
        }
    }
}

#[cfg(feature = "tui")]
struct RawModeGuard;

#[cfg(feature = "tui")]
impl RawModeGuard {
    fn enter() -> Result<Self> {
        terminal::enable_raw_mode().map_err(|_| "cannot enter terminal mode")?;
        let mut out = io::stdout();
        let _ = execute!(out, Hide);
        Ok(Self)
    }
}

#[cfg(feature = "tui")]
impl Drop for RawModeGuard {
    fn drop(&mut self) {
        let mut out = io::stdout();
        let _ = execute!(out, Show);
        let _ = terminal::disable_raw_mode();
    }
}

pub(super) struct Theme {
    pub color: bool,
}

impl Theme {
    pub fn detect() -> Self {
        let no_color = env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty());
        Self { color: !no_color }
    }

    pub fn paint(&self, text: &str, tone: Tone, bold: bool) -> String {
        if !self.color {
            return text.to_owned();
        }
        let code = match (tone, bold) {
            (Tone::Plain | Tone::Muted, false) => return text.to_owned(),
            (Tone::Plain | Tone::Muted, true) => "1",
            (Tone::Accent, false) => "36",
            (Tone::Accent, true) => "1;36",
            (Tone::Blue, false) => "34",
            (Tone::Blue, true) => "1;34",
            (Tone::Green, false) => "32",
            (Tone::Green, true) => "1;32",
            (Tone::Yellow, false) => "33",
            (Tone::Yellow, true) => "1;33",
            (Tone::Red, false) => "31",
            (Tone::Red, true) => "1;31",
        };
        format!("\x1b[{code}m{text}\x1b[0m")
    }

    pub fn border(&self, text: &str) -> String {
        self.paint(text, Tone::Plain, false)
    }

    pub fn accent_border(&self, text: &str) -> String {
        self.paint(text, Tone::Accent, true)
    }

    pub fn selected_row(&self, text: &str) -> String {
        if !self.color {
            return text.to_owned();
        }
        format!("\x1b[1;7m{text}\x1b[0m")
    }
}

/// Sanitize untrusted/external strings before rendering to a terminal.
pub(super) fn safe_text(s: &str, max_chars: usize) -> String {
    let mut out = String::new();
    for (count, c) in s.chars().enumerate() {
        if count >= max_chars {
            out.push('…');
            break;
        }
        match c {
            '\u{061c}'
            | '\u{200e}'..='\u{200f}'
            | '\u{2028}'..='\u{202e}'
            | '\u{2066}'..='\u{2069}' => out.push('?'),
            c if c.is_control() => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

pub(super) fn short_path(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let shortened = if let Some(home) = env::var_os("HOME") {
        let home_s = home.to_string_lossy();
        if !home_s.is_empty() && raw.as_ref() == home_s.as_ref() {
            "~".to_owned()
        } else if !home_s.is_empty() && raw.starts_with(home_s.as_ref()) {
            let rest = &raw[home_s.len()..];
            if rest.starts_with('/') {
                format!("~{rest}")
            } else {
                raw.into_owned()
            }
        } else {
            raw.into_owned()
        }
    } else {
        raw.into_owned()
    };
    safe_text(&shortened, 120)
}

pub(super) fn char_width(c: char) -> usize {
    #[cfg(feature = "tui")]
    {
        unicode_width::UnicodeWidthChar::width(c).unwrap_or(0)
    }
    #[cfg(not(feature = "tui"))]
    {
        if c.is_control() {
            return 0;
        }
        let u = c as u32;
        if (0x1100..=0x115F).contains(&u)
            || (0x2E80..=0x303E).contains(&u)
            || (0x3040..=0xA4CF).contains(&u)
            || (0xAC00..=0xD7A3).contains(&u)
            || (0xF900..=0xFAFF).contains(&u)
            || (0xFE10..=0xFE6F).contains(&u)
            || (0xFF00..=0xFF60).contains(&u)
            || (0xFFE0..=0xFFE6).contains(&u)
            || (0x20000..=0x3FFFD).contains(&u)
        {
            2
        } else {
            1
        }
    }
}

pub(super) fn display_width(s: &str) -> usize {
    s.chars().map(char_width).sum()
}

pub(super) fn truncate(s: &str, max_width: usize) -> String {
    if display_width(s) <= max_width {
        return s.to_owned();
    }
    if max_width <= 1 {
        return "…".repeat(max_width);
    }
    let mut out = String::new();
    let mut w = 0;
    for c in s.chars() {
        let cw = char_width(c);
        if w + cw + 1 > max_width {
            break;
        }
        out.push(c);
        w += cw;
    }
    out.push('…');
    out
}

pub(super) fn pad_right(s: &str, target: usize) -> String {
    let fitted = truncate(s, target);
    let w = display_width(&fitted);
    if w >= target {
        fitted
    } else {
        format!("{fitted}{}", " ".repeat(target - w))
    }
}

pub(super) fn box_width() -> usize {
    #[cfg(feature = "tui")]
    {
        let cols = terminal::size().map_or(80, |(c, _)| usize::from(c));
        cols.saturating_sub(4).clamp(44, 78)
    }
    #[cfg(not(feature = "tui"))]
    {
        70
    }
}

/// Renders a rounded card with an optional title embedded in the top border.
pub(super) fn render_card(
    theme: &Theme,
    title: Option<&str>,
    lines: &[StyledLine],
    width: usize,
    accent: bool,
) -> String {
    let inner = width.saturating_sub(4).max(16);
    let mut out = String::new();
    let draw_border = |s: &str| {
        if accent {
            theme.accent_border(s)
        } else {
            theme.border(s)
        }
    };
    if let Some(t) = title {
        let t_fit = truncate(t, inner.saturating_sub(2));
        let t_w = display_width(&t_fit);
        let fill = (width.saturating_sub(4)).saturating_sub(t_w + 1);
        out.push_str("  ");
        out.push_str(&draw_border("╭─ "));
        out.push_str(&theme.paint(&t_fit, if accent { Tone::Accent } else { Tone::Blue }, true));
        out.push_str(&draw_border(&format!(" {}╮", "─".repeat(fill))));
        out.push('\n');
    } else {
        out.push_str("  ");
        out.push_str(&draw_border(&format!("╭{}╮", "─".repeat(width - 2))));
        out.push('\n');
    }
    for line in lines {
        let fitted = pad_right(&line.text, inner);
        out.push_str("  ");
        out.push_str(&draw_border("│ "));
        out.push_str(&theme.paint(&fitted, line.tone, line.bold));
        out.push_str(&draw_border(" │"));
        out.push('\n');
    }
    out.push_str("  ");
    out.push_str(&draw_border(&format!("╰{}╯", "─".repeat(width - 2))));
    out.push('\n');
    out
}

/// Renders a two-column left/right aligned text line (plain characters only).
pub(super) fn split_row(left: &str, right: &str, width: usize) -> String {
    let rw = display_width(right);
    if rw + 2 >= width {
        return truncate(left, width);
    }
    let lw_max = width - rw - 2;
    let left_fit = truncate(left, lw_max);
    let lw = display_width(&left_fit);
    let gap = width.saturating_sub(lw + rw).max(1);
    format!("{left_fit}{}{right}", " ".repeat(gap))
}

/// Renders a visual progress meter bar, e.g. `████████░░░░`.
pub(super) fn progress_bar(used: u64, total: u64, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    let filled = if total == 0 {
        0
    } else {
        ((u128::from(used.min(total)) * width as u128) / u128::from(total)) as usize
    };
    let filled = filled.min(width);
    format!("{}{}", "█".repeat(filled), "░".repeat(width - filled))
}

/// Formats nano-USD (`1 USD = 1_000_000_000 nUSD`) cleanly for humans.
pub(super) fn format_nusd(nusd: u64) -> String {
    if nusd == 0 {
        return "$0.00".into();
    }
    let whole = nusd / 1_000_000_000;
    let rem = nusd % 1_000_000_000;
    if nusd >= 10_000_000 {
        // Show 2 decimals when exact to cents, else up to 4 trimmed decimals.
        if rem.is_multiple_of(10_000_000) {
            format!("${whole}.{:02}", rem / 10_000_000)
        } else {
            let frac = format!("{:09}", rem);
            let trimmed = frac[..4].trim_end_matches('0');
            if trimmed.len() <= 2 {
                format!("${whole}.{:02}", rem / 10_000_000)
            } else {
                format!("${whole}.{trimmed}")
            }
        }
    } else {
        let frac = format!("{:09}", rem);
        let trimmed = frac.trim_end_matches('0');
        format!("${whole}.{trimmed}")
    }
}

/// Formats nUSD/token as USD per 1M tokens (`1000 nUSD/token = $1.00 / 1M`).
#[cfg(any(feature = "http", test))]
pub(super) fn format_rate_per_m(nusd_per_token: u64) -> String {
    let whole = nusd_per_token / 1000;
    let rem = nusd_per_token % 1000;
    if rem == 0 {
        format!("${whole}.00 / 1M")
    } else if rem.is_multiple_of(10) {
        format!("${whole}.{:02} / 1M", rem / 10)
    } else {
        format!("${whole}.{rem:03} / 1M")
    }
}

/// Parses a human USD cap (e.g. `5`, `0.50`, `$2.5`) or explicit `<N> nusd` into exact nUSD.
#[cfg(any(feature = "http", test))]
pub(super) fn parse_usd_to_nusd(raw: &str) -> Result<u64> {
    let s = raw.trim().replace([',', '_'], "");
    if s.is_empty() {
        return Err("expected a spending cap");
    }
    let lower = s.to_ascii_lowercase();
    if let Some(prefix) = lower.strip_suffix("nusd") {
        let n = prefix
            .trim()
            .parse::<u64>()
            .map_err(|_| "invalid nUSD amount")?;
        return Ok(n);
    }
    let num = s.strip_prefix('$').unwrap_or(&s).trim();
    parse_fixed_decimal(num, 9).map_err(|_| "enter USD like 5 or 0.50 (or '<N> nusd')")
}

/// Parses USD per 1M tokens (e.g. `1`, `0.25`, `$2.50`) or `<N> nusd` into exact nUSD/token.
#[cfg(any(feature = "http", test))]
pub(super) fn parse_per_million_to_nusd(raw: &str) -> Result<u64> {
    let s = raw.trim().replace([',', '_'], "");
    if s.is_empty() {
        return Err("expected a rate");
    }
    let lower = s.to_ascii_lowercase();
    if let Some(prefix) = lower.strip_suffix("nusd") {
        let n = prefix
            .trim()
            .parse::<u64>()
            .map_err(|_| "invalid nUSD rate")?;
        return Ok(n);
    }
    let num = s.strip_prefix('$').unwrap_or(&s).trim();
    let num = num
        .strip_suffix("/1M")
        .or_else(|| num.strip_suffix("/1m"))
        .or_else(|| num.strip_suffix("/M"))
        .or_else(|| num.strip_suffix("/m"))
        .unwrap_or(num)
        .trim();
    parse_fixed_decimal(num, 3).map_err(|_| "enter USD per 1M tokens like 1.00 or 0.15")
}

#[cfg(any(feature = "http", test))]
fn parse_fixed_decimal(s: &str, scale: usize) -> Result<u64> {
    if s.is_empty() || s.starts_with('-') || s.starts_with('+') {
        return Err("invalid decimal");
    }
    let (whole_s, frac_s) = match s.split_once('.') {
        Some((w, f)) if !f.contains('.') => (w, f),
        Some(_) => return Err("invalid decimal"),
        None => (s, ""),
    };
    if (whole_s.is_empty() && frac_s.is_empty())
        || !whole_s.bytes().all(|b| b.is_ascii_digit())
        || !frac_s.bytes().all(|b| b.is_ascii_digit())
        || frac_s.len() > scale
    {
        return Err("invalid decimal");
    }
    let whole: u64 = if whole_s.is_empty() {
        0
    } else {
        whole_s.parse().map_err(|_| "number too large")?
    };
    let mut frac_padded = frac_s.to_owned();
    while frac_padded.len() < scale {
        frac_padded.push('0');
    }
    let frac: u64 = if frac_padded.is_empty() {
        0
    } else {
        frac_padded.parse().map_err(|_| "number too large")?
    };
    let factor = 10u64.pow(scale as u32);
    whole
        .checked_mul(factor)
        .and_then(|v| v.checked_add(frac))
        .ok_or("number too large")
}

/// Formats a Unix millisecond timestamp as a short readable relative time + UTC date.
pub(super) fn format_age(ts_ms: u64, now_ms: u64, lang: Language) -> String {
    let diff_s = now_ms.saturating_sub(ts_ms) / 1000;
    let rel = match lang {
        Language::Zh => {
            if diff_s < 60 {
                "刚刚".into()
            } else if diff_s < 3600 {
                format!("{} 分钟前", diff_s / 60)
            } else if diff_s < 86400 {
                format!("{} 小时前", diff_s / 3600)
            } else {
                format!("{} 天前", diff_s / 86400)
            }
        }
        Language::En => {
            if diff_s < 60 {
                "just now".into()
            } else if diff_s < 3600 {
                format!("{}m ago", diff_s / 60)
            } else if diff_s < 86400 {
                format!("{}h ago", diff_s / 3600)
            } else {
                format!("{}d ago", diff_s / 86400)
            }
        }
    };
    let (y, m, d) = civil_from_days((ts_ms / 86_400_000) as i64);
    format!("{y:04}-{m:02}-{d:02} · {rel}")
}

fn civil_from_days(days_since_epoch: i64) -> (i64, u32, u32) {
    // Howard Hinnant's civil-from-days algorithm (pure integer, zero deps).
    let z = days_since_epoch + 719_468;
    let era = z.div_euclid(146_097);
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    (y + i64::from(m <= 2), m, d)
}

/// Interactive selector: uses arrow keys + shortcuts under `tui`, styled numbered
/// line selection on minimal builds.
#[allow(clippy::too_many_arguments)]
pub(super) fn pick_menu(
    session: &Session,
    theme: &Theme,
    lang: Language,
    header_card: &str,
    banner: Option<&Banner>,
    section_title: Option<&str>,
    items: &[MenuItem],
    initial: usize,
    allow_escape: bool,
) -> Result<Option<usize>> {
    if items.is_empty() {
        return Ok(None);
    }
    let initial = initial.min(items.len() - 1);

    #[cfg(feature = "tui")]
    {
        if session.stopped() {
            return Err("terminal closed");
        }
        let _raw = RawModeGuard::enter()?;
        let mut cursor = initial;
        let mut dirty = true;
        loop {
            if session.stopped() {
                return Err("terminal closed");
            }
            if dirty {
                let frame = format_menu_frame(
                    theme,
                    lang,
                    header_card,
                    banner,
                    section_title,
                    items,
                    Some(cursor),
                    allow_escape,
                    true,
                );
                let mut out = io::stdout();
                let _ = execute!(out, Clear(ClearType::All), MoveTo(0, 0));
                // Raw mode requires CRLF for clean column-0 line breaks.
                let crlf = frame.replace('\n', "\r\n");
                out.write_all(crlf.as_bytes())
                    .and_then(|_| out.flush())
                    .map_err(|_| "terminal output failed")?;
                dirty = false;
            }

            if !event::poll(std::time::Duration::from_millis(200))
                .map_err(|_| "terminal input failed")?
            {
                continue;
            }
            let ev = event::read().map_err(|_| "terminal input failed")?;
            match ev {
                Event::Resize(..) => dirty = true,
                Event::Key(key) if key.kind != KeyEventKind::Release => match key.code {
                    KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                        return Err("terminal closed");
                    }
                    KeyCode::Up | KeyCode::Char('k') => {
                        cursor = if cursor == 0 {
                            items.len() - 1
                        } else {
                            cursor - 1
                        };
                        dirty = true;
                    }
                    KeyCode::Down | KeyCode::Char('j') => {
                        cursor = (cursor + 1) % items.len();
                        dirty = true;
                    }
                    KeyCode::Home | KeyCode::Char('g') => {
                        cursor = 0;
                        dirty = true;
                    }
                    KeyCode::End | KeyCode::Char('G') => {
                        cursor = items.len() - 1;
                        dirty = true;
                    }
                    KeyCode::Enter | KeyCode::Char(' ') => return Ok(Some(cursor)),
                    KeyCode::Esc => {
                        if allow_escape {
                            return Ok(None);
                        }
                    }
                    KeyCode::Char(ch) => {
                        let low = ch.to_ascii_lowercase();
                        if let Some(idx) = items.iter().position(|item| {
                            item.key.is_some_and(|k| k.to_ascii_lowercase() == low)
                        }) {
                            return Ok(Some(idx));
                        }
                        if allow_escape && low == 'q' {
                            return Ok(None);
                        }
                    }
                    _ => {}
                },
                _ => {}
            }
        }
    }

    #[cfg(not(feature = "tui"))]
    {
        let _ = initial;
        loop {
            session.clear_screen();
            let frame = format_menu_frame(
                theme,
                lang,
                header_card,
                banner,
                section_title,
                items,
                None,
                allow_escape,
                false,
            );
            print!("{frame}");
            let label = if lang == Language::Zh {
                "选择"
            } else {
                "Choose"
            };
            let input = prompt_raw(theme, label, None)?;
            let low = input.trim().to_ascii_lowercase();
            if low.is_empty() {
                continue;
            }
            if let Some(idx) = items.iter().position(|item| {
                item.key
                    .is_some_and(|k| low == k.to_ascii_lowercase().to_string())
            }) {
                return Ok(Some(idx));
            }
            if let Ok(n) = low.parse::<usize>()
                && (1..=items.len()).contains(&n)
            {
                return Ok(Some(n - 1));
            }
            if allow_escape && low == "q" {
                return Ok(None);
            }
            println!(
                "  {}",
                theme.paint(
                    if lang == Language::Zh {
                        "请输入列表中有的编号或快捷键。"
                    } else {
                        "Enter a listed number or key."
                    },
                    Tone::Yellow,
                    false
                )
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn format_menu_frame(
    theme: &Theme,
    lang: Language,
    header_card: &str,
    banner: Option<&Banner>,
    section_title: Option<&str>,
    items: &[MenuItem],
    selected: Option<usize>,
    allow_escape: bool,
    arrow_mode: bool,
) -> String {
    let width = box_width();
    let mut out = String::new();
    out.push('\n');
    out.push_str(header_card);
    if let Some(b) = banner {
        let icon = match b.tone {
            Tone::Green => "✓",
            Tone::Yellow => "!",
            Tone::Red => "✕",
            _ => "•",
        };
        let msg = truncate(&format!("{icon} {}", safe_text(&b.text, 160)), width - 2);
        out.push_str("  ");
        out.push_str(&theme.paint(&msg, b.tone, true));
        out.push('\n');
    }
    out.push('\n');
    if let Some(title) = section_title {
        out.push_str("  ");
        out.push_str(&theme.paint(title, Tone::Blue, true));
        out.push('\n');
        out.push_str("  ");
        out.push_str(&theme.border(&"─".repeat(width.saturating_sub(2))));
        out.push('\n');
    }
    let title_col = items
        .iter()
        .filter(|it| !it.subtitle.is_empty())
        .map(|it| display_width(&it.title))
        .max()
        .unwrap_or(16)
        .clamp(12, 28);
    for (idx, item) in items.iter().enumerate() {
        let is_sel = selected == Some(idx);
        let key_str = item
            .key
            .map(|c| c.to_string())
            .unwrap_or_else(|| format!("{}", idx + 1));
        let pointer = if is_sel { "▸" } else { " " };
        let key_cell = format!("{key_str:>2}");
        let badge_w = item.badge.as_ref().map_or(0, |(b, _)| display_width(b) + 3);
        let (title_cell, sub_fit) = if item.subtitle.is_empty() {
            let max_t = width.saturating_sub(8 + badge_w);
            (truncate(&item.title, max_t), String::new())
        } else {
            let sub_avail = width.saturating_sub(8 + title_col + badge_w);
            (
                pad_right(&item.title, title_col),
                truncate(&item.subtitle, sub_avail),
            )
        };

        out.push_str("  ");
        if is_sel {
            out.push_str(&theme.paint(pointer, Tone::Accent, true));
            out.push(' ');
            out.push_str(&theme.paint(&key_cell, Tone::Accent, true));
            out.push_str("  ");
            out.push_str(&theme.selected_row(&title_cell));
            if !sub_fit.is_empty() {
                out.push_str("  ");
                out.push_str(&theme.paint(&sub_fit, Tone::Plain, false));
            }
        } else {
            out.push_str("  ");
            out.push_str(&theme.paint(&key_cell, Tone::Muted, false));
            out.push_str("  ");
            out.push_str(&theme.paint(&title_cell, Tone::Plain, false));
            if !sub_fit.is_empty() {
                out.push_str("  ");
                out.push_str(&theme.paint(&sub_fit, Tone::Muted, false));
            }
        }
        if let Some((badge, tone)) = &item.badge {
            out.push_str("  ");
            out.push_str(&theme.paint(&format!("[{badge}]"), *tone, is_sel));
        }
        out.push('\n');
    }
    out.push('\n');
    let hint = match (arrow_mode, allow_escape, lang) {
        (true, true, Language::Zh) => "↑↓ 移动 · Enter 确认 · 快捷键直达 · Esc 返回",
        (true, false, Language::Zh) => "↑↓ 移动 · Enter 确认 · 快捷键直达",
        (true, true, Language::En) => "↑↓ Move · Enter Select · Shortcut key · Esc Back",
        (true, false, Language::En) => "↑↓ Move · Enter Select · Shortcut key",
        (false, true, Language::Zh) => "输入编号后按回车 · q 返回",
        (false, false, Language::Zh) => "输入编号后按回车",
        (false, true, Language::En) => "Type number + Enter · q Back",
        (false, false, Language::En) => "Type number + Enter",
    };
    out.push_str("  ");
    out.push_str(&theme.paint(hint, Tone::Muted, false));
    out.push('\n');
    out
}

/// Shows a read-only info card and waits for any key (under `tui`) or Enter.
pub(super) fn pause_screen(
    session: &Session,
    theme: &Theme,
    lang: Language,
    content: &str,
) -> Result<()> {
    session.clear_screen();
    let hint = if lang == Language::Zh {
        "按任意键或回车返回…"
    } else {
        "Press any key or Enter to continue…"
    };
    #[cfg(feature = "tui")]
    {
        if session.stopped() {
            return Err("terminal closed");
        }
        let _raw = RawModeGuard::enter()?;
        let mut out = io::stdout();
        let full = format!("\n{content}\n  {}\n", theme.paint(hint, Tone::Muted, false));
        out.write_all(full.replace('\n', "\r\n").as_bytes())
            .and_then(|_| out.flush())
            .map_err(|_| "terminal output failed")?;
        loop {
            if session.stopped() {
                return Err("terminal closed");
            }
            if !event::poll(std::time::Duration::from_millis(200))
                .map_err(|_| "terminal input failed")?
            {
                continue;
            }
            if let Event::Key(key) = event::read().map_err(|_| "terminal input failed")?
                && key.kind != KeyEventKind::Release
            {
                if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
                    return Err("terminal closed");
                }
                return Ok(());
            }
        }
    }
    #[cfg(not(feature = "tui"))]
    {
        print!("\n{content}\n  {}\n", theme.paint(hint, Tone::Muted, false));
        let _ = io::stdout().flush();
        let mut line = String::new();
        let _ = io::stdin().read_line(&mut line);
        Ok(())
    }
}

/// Draws a clean step header when switching into line-input form mode (preserves IME).
pub(super) fn begin_form(
    session: &Session,
    theme: &Theme,
    title: &str,
    subtitle: Option<&str>,
    context_lines: &[StyledLine],
) {
    session.clear_screen();
    let width = box_width();
    let mut lines = Vec::new();
    if let Some(sub) = subtitle {
        lines.push(StyledLine::muted(sub));
    }
    lines.extend_from_slice(context_lines);
    if lines.is_empty() {
        lines.push(StyledLine::plain(title));
        print!("\n{}", render_card(theme, None, &lines, width, true));
    } else {
        print!("\n{}", render_card(theme, Some(title), &lines, width, true));
    }
    println!();
    let _ = io::stdout().flush();
}

pub(super) fn prompt_raw(theme: &Theme, label: &str, default: Option<&str>) -> Result<String> {
    print!(
        "  {} {}",
        theme.paint("▸", Tone::Accent, true),
        theme.paint(label, Tone::Plain, true)
    );
    if let Some(d) = default
        && !d.is_empty()
    {
        print!(
            " {}",
            theme.paint(&format!("[{}]", safe_text(d, 64)), Tone::Muted, false)
        );
    }
    print!("{} ", theme.paint(":", Tone::Accent, false));
    io::stdout().flush().map_err(|_| "terminal output failed")?;
    let mut line = String::new();
    if io::stdin()
        .read_line(&mut line)
        .map_err(|_| "terminal input failed")?
        == 0
    {
        return Err("terminal closed");
    }
    let value = line.trim();
    if value.len() > 16384 || value.chars().any(char::is_control) {
        return Err("invalid terminal field");
    }
    Ok(if value.is_empty() {
        default.unwrap_or("").to_owned()
    } else {
        value.to_owned()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usd_and_rate_parsing_is_exact_integer_math() {
        assert_eq!(parse_usd_to_nusd("5").unwrap(), 5_000_000_000);
        assert_eq!(parse_usd_to_nusd("$0.50").unwrap(), 500_000_000);
        assert_eq!(parse_usd_to_nusd("1.25").unwrap(), 1_250_000_000);
        assert_eq!(parse_usd_to_nusd("1000000000 nusd").unwrap(), 1_000_000_000);
        assert!(parse_usd_to_nusd("-1").is_err());
        assert!(parse_usd_to_nusd("abc").is_err());

        assert_eq!(parse_per_million_to_nusd("1").unwrap(), 1000);
        assert_eq!(parse_per_million_to_nusd("$0.15/1M").unwrap(), 150);
        assert_eq!(parse_per_million_to_nusd("0.001").unwrap(), 1);
        assert_eq!(parse_per_million_to_nusd("0").unwrap(), 0);
        assert_eq!(parse_per_million_to_nusd("250 nusd").unwrap(), 250);
        assert!(parse_per_million_to_nusd("0.0001").is_err());
    }

    #[test]
    fn money_and_width_formatting_stay_readable() {
        assert_eq!(format_nusd(0), "$0.00");
        assert_eq!(format_nusd(5_000_000_000), "$5.00");
        assert_eq!(format_nusd(50_000_000), "$0.05");
        assert_eq!(format_nusd(1_500_000), "$0.0015");
        assert_eq!(format_rate_per_m(1000), "$1.00 / 1M");
        assert_eq!(format_rate_per_m(150), "$0.15 / 1M");
        assert_eq!(display_width("中文ab"), 6);
        assert_eq!(display_width(&pad_right("中文ab", 10)), 10);
        assert_eq!(progress_bar(5, 10, 10), "█████░░░░░");
        assert_eq!(civil_from_days(0), (1970, 1, 1));
    }

    #[test]
    fn theme_avoids_dim_escape_codes_and_respects_no_color() {
        let colored = Theme { color: true };
        for tone in [
            Tone::Plain,
            Tone::Muted,
            Tone::Accent,
            Tone::Blue,
            Tone::Green,
            Tone::Yellow,
            Tone::Red,
        ] {
            for bold in [false, true] {
                let rendered = colored.paint("sample", tone, bold);
                assert!(
                    !rendered.contains("\x1b[2m"),
                    "dim ANSI breaks translucent/light terminals: {rendered:?}"
                );
                assert!(
                    !rendered.contains(";2m"),
                    "bold-dim ANSI breaks translucent/light terminals: {rendered:?}"
                );
                assert!(
                    !rendered.contains("\x1b[96m") && !rendered.contains(";96m"),
                    "bright cyan washes out on light/gray terminals: {rendered:?}"
                );
            }
        }
        let sel = colored.selected_row("item");
        assert!(!sel.contains("\x1b[2m"));
        assert!(!sel.contains("96m"));
        let plain = Theme { color: false };
        assert_eq!(plain.paint("sample", Tone::Accent, true), "sample");
        assert_eq!(plain.selected_row("item"), "item");
    }
}
