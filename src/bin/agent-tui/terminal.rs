use crate::dashboard::{Dashboard, TABS};
use crossterm::{
    cursor::{Hide, MoveTo, Show},
    event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers},
    execute, queue,
    style::{Attribute, Color, Print, ResetColor, SetAttribute, SetForegroundColor},
    terminal::{self, Clear, ClearType, EnterAlternateScreen, LeaveAlternateScreen},
};
use rust_agent_cli_dev::workspace::Result;
use signal_hook::{consts::TERM_SIGNALS, flag};
use std::{
    io::{self, IsTerminal, Write},
    os::unix::fs::MetadataExt,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use unicode_width::UnicodeWidthChar;

struct Screen;
impl Drop for Screen {
    fn drop(&mut self) {
        let _ = execute!(io::stdout(), ResetColor, Show, LeaveAlternateScreen);
        let _ = terminal::disable_raw_mode();
    }
}

#[derive(Default)]
struct Panel {
    page: usize,
    offset: usize,
    data: Option<Dashboard>,
    error: Option<&'static str>,
}

enum Action {
    Draw,
    Refresh,
    Quit,
}

impl Panel {
    fn update(&mut self, next: Result<Dashboard>) {
        match next {
            Ok(data) => {
                self.data = Some(data);
                self.error = None;
            }
            Err(e) => {
                if self.error != Some(e) {
                    self.offset = 0;
                }
                self.error = Some(e);
            }
        }
    }

    fn key(&mut self, key: KeyEvent) -> Action {
        use KeyCode::*;
        let page = match key.code {
            Char('q') | Esc => return Action::Quit,
            Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => return Action::Quit,
            Char('r') => return Action::Refresh,
            Char(n @ '1'..='4') => n as usize - '1' as usize,
            Right | Tab => (self.page + 1) % TABS.len(),
            Left | BackTab => (self.page + TABS.len() - 1) % TABS.len(),
            code => {
                match code {
                    Up | Char('k') => self.offset = self.offset.saturating_sub(1),
                    Down | Char('j') => self.offset = self.offset.saturating_add(1),
                    Home | Char('g') => self.offset = 0,
                    End | Char('G') => self.offset = usize::MAX,
                    _ => {}
                }
                self.page
            }
        };
        if self.page != page {
            self.offset = 0;
        }
        self.page = page;
        Action::Draw
    }

    fn draw(&mut self, out: &mut impl Write, (cols, rows): (u16, u16)) -> io::Result<()> {
        let width = usize::from(cols.saturating_sub(1)).max(1);
        let framed = width >= 52 && rows >= 10;
        let inner_w = if framed {
            width.saturating_sub(4)
        } else {
            width
        };
        let body_h = if framed {
            usize::from(rows.saturating_sub(6))
        } else {
            usize::from(rows.saturating_sub(3))
        };

        let mut frame = Vec::new();
        queue!(frame, MoveTo(0, 0), Clear(ClearType::All))?;

        if width < 20 || body_h == 0 {
            queue!(
                frame,
                MoveTo(0, 0),
                SetForegroundColor(Color::Yellow),
                Print(split("q 退出 · 请扩大窗口", width).0),
                ResetColor
            )?;
            out.write_all(&frame)?;
            return out.flush();
        }

        let mut content = Vec::new();
        if let Some(error) = self.error {
            wrap(&mut content, error, inner_w);
        }
        let state = if let Some(d) = &self.data {
            for row in &d.pages[self.page] {
                wrap(&mut content, row, inner_w);
            }
            d.state.as_str()
        } else {
            "等待数据"
        };
        let (title, header_color) = match self.error {
            Some(_) if self.data.is_some() => ("读取失败 · 旧快照", Color::Yellow),
            Some(_) => ("读取失败 · 重试中", Color::Red),
            None => (
                self.data.as_ref().map_or("离线只读", |d| d.title),
                Color::Cyan,
            ),
        };
        let labels = self.data.as_ref().map_or(&TABS, |d| &d.tabs);
        self.offset = self.offset.min(content.len().saturating_sub(body_h));
        let end = (self.offset + body_h).min(content.len());

        if framed {
            let box_w = width;
            let bar = "─".repeat(box_w.saturating_sub(2));
            let header_text = format!("◆ Dagtie · {title}  {state}");
            let header_fit = pad(split(&header_text, inner_w).0, inner_w);

            // Top rounded header bar
            queue!(
                frame,
                MoveTo(0, 0),
                SetForegroundColor(Color::Cyan),
                Print(format!("╭{bar}╮")),
                MoveTo(0, 1),
                Print("│ "),
                SetAttribute(Attribute::Bold),
                SetForegroundColor(header_color),
                Print(header_fit),
                SetAttribute(Attribute::Reset),
                SetForegroundColor(Color::Cyan),
                Print(" │"),
                MoveTo(0, 2),
                SetForegroundColor(Color::DarkGrey),
                Print(format!("├{bar}┤")),
            )?;

            // Sleek tab bar
            queue!(
                frame,
                MoveTo(0, 3),
                SetForegroundColor(Color::DarkGrey),
                Print("│ ")
            )?;
            let mut used = 0usize;
            for (i, label) in labels.iter().enumerate() {
                let pill = if self.page == i {
                    format!("▸ {} {label} ", i + 1)
                } else {
                    format!("  {} {label} ", i + 1)
                };
                let pill_w = str_width(&pill);
                if used + pill_w > inner_w {
                    break;
                }
                if self.page == i {
                    queue!(
                        frame,
                        SetAttribute(Attribute::Bold),
                        SetForegroundColor(Color::Cyan),
                        Print(&pill),
                        SetAttribute(Attribute::Reset)
                    )?;
                } else {
                    queue!(frame, SetForegroundColor(Color::DarkGrey), Print(&pill))?;
                }
                used += pill_w;
            }
            if inner_w > used {
                queue!(frame, Print(" ".repeat(inner_w - used)))?;
            }
            queue!(
                frame,
                SetForegroundColor(Color::DarkGrey),
                Print(" │"),
                MoveTo(0, 4),
                Print(format!("├{bar}┤"))
            )?;

            // Content rows inside card
            for i in 0..body_h {
                let y = 5 + i as u16;
                let row = content.get(self.offset + i).copied().unwrap_or("");
                let row_color = row_tone(row, self.error.is_some() && i == 0);
                let padded = pad(row, inner_w);
                queue!(
                    frame,
                    MoveTo(0, y),
                    SetForegroundColor(Color::DarkGrey),
                    Print("│ "),
                    SetForegroundColor(row_color),
                    Print(padded),
                    SetForegroundColor(Color::DarkGrey),
                    Print(" │")
                )?;
            }

            // Bottom rounded footer border with embedded key hints & scroll progress
            let footer_text = format!(
                " q 退出 · r 刷新 · Tab/1-4 切页 · ↑↓/j/k 滚动   {end}/{} ",
                content.len()
            );
            let footer_fit = split(&footer_text, box_w.saturating_sub(4)).0;
            let fill = box_w
                .saturating_sub(3)
                .saturating_sub(str_width(footer_fit));
            queue!(
                frame,
                MoveTo(0, rows - 1),
                SetForegroundColor(Color::DarkGrey),
                Print("╰─"),
                SetForegroundColor(Color::Cyan),
                Print(footer_fit),
                SetForegroundColor(Color::DarkGrey),
                Print(format!("{}╯", "─".repeat(fill)))
            )?;
        } else {
            // Compact layout for narrow/short terminals
            queue!(
                frame,
                MoveTo(0, 0),
                SetForegroundColor(header_color),
                Print(split(&format!("{title}  {state}"), width).0),
                MoveTo(0, 1),
                SetForegroundColor(Color::Green),
                Print(
                    split(
                        &format!("{}/4  {}", self.page + 1, labels[self.page]),
                        width
                    )
                    .0
                )
            )?;
            for (i, row) in content.iter().skip(self.offset).take(body_h).enumerate() {
                queue!(
                    frame,
                    MoveTo(0, i as u16 + 2),
                    SetForegroundColor(row_tone(row, self.error.is_some() && i == 0)),
                    Print(split(row, width).0)
                )?;
            }
            let keys = if width >= 44 {
                "q 退出  r 刷新  1-4 切页  j/k 滚动"
            } else {
                "q r 1-4 j/k"
            };
            queue!(
                frame,
                MoveTo(0, rows - 1),
                SetForegroundColor(Color::Cyan),
                Print(split(&format!("{keys}  {end}/{}", content.len()), width).0)
            )?;
        }

        queue!(frame, ResetColor)?;
        out.write_all(&frame)?;
        out.flush()
    }
}

fn row_tone(row: &str, is_err: bool) -> Color {
    if is_err || row.contains("超限") || row.contains("Failed") || row.contains("Conflict") {
        Color::Red
    } else if row.contains("预算暂停") || row.contains("未知") || row.contains("Pending") {
        Color::Yellow
    } else if row.contains("Succeeded") || row.contains("项目启用") {
        Color::Green
    } else if row.starts_with("  ") {
        Color::DarkGrey
    } else {
        Color::Reset
    }
}

fn str_width(text: &str) -> usize {
    text.chars().map(|c| c.width().unwrap_or(0)).sum()
}

fn pad(text: &str, width: usize) -> String {
    let w = str_width(text);
    if w >= width {
        text.to_owned()
    } else {
        format!("{text}{}", " ".repeat(width - w))
    }
}

fn split(text: &str, width: usize) -> (&str, &str) {
    let mut n = 0;
    for (i, c) in text.char_indices() {
        n += c.width().unwrap_or(0);
        if n > width {
            return text.split_at(i);
        }
    }
    (text, "")
}

fn wrap<'a>(lines: &mut Vec<&'a str>, mut text: &'a str, width: usize) {
    while !text.is_empty() {
        let (row, rest) = split(text, width.max(2));
        lines.push(row);
        text = rest;
    }
}

pub fn watch(files: &[PathBuf], load: impl Fn() -> Result<Dashboard>) -> Result<()> {
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return Err("interactive mode needs a terminal; use --once");
    }
    let stop = Arc::new(AtomicBool::new(false));
    for &signal in TERM_SIGNALS.iter().chain([&libc::SIGHUP]) {
        flag::register(signal, stop.clone()).map_err(|_| "cannot register exit handler")?;
    }
    terminal::enable_raw_mode().map_err(|_| "cannot enter terminal mode")?;
    let _screen = Screen;
    let mut out = io::stdout();
    execute!(out, EnterAlternateScreen, Hide).map_err(|_| "cannot set up screen")?;
    let mut panel = Panel::default();
    // Checkpoints are replaced atomically; a new inode may have the same size and mtime.
    let mut version = None;
    let mut draw = true;
    let mut next = Instant::now();
    while !stop.load(Ordering::Relaxed) {
        if Instant::now() >= next {
            let current = files
                .iter()
                .map(|path| {
                    let m = path.symlink_metadata().ok()?;
                    Some((
                        m.ino(),
                        m.len(),
                        m.modified().ok()?,
                        m.ctime(),
                        m.ctime_nsec(),
                    ))
                })
                .collect::<Vec<_>>();
            if version.as_ref() != Some(&current) || panel.error.is_some() {
                panel.update(load());
                version = Some(current);
                draw = true;
            }
            next = Instant::now() + Duration::from_millis(500);
        }
        if draw {
            terminal::size()
                .and_then(|size| panel.draw(&mut out, size))
                .map_err(|_| "cannot draw screen")?;
            draw = false;
        }
        if event::poll(next.saturating_duration_since(Instant::now()))
            .map_err(|_| "cannot poll keys")?
        {
            match event::read().map_err(|_| "cannot read keys")? {
                Event::Resize(..) => draw = true,
                Event::Key(key) if key.kind != KeyEventKind::Release => match panel.key(key) {
                    Action::Quit => break,
                    Action::Refresh => {
                        version = None;
                        next = Instant::now();
                    }
                    Action::Draw => draw = true,
                },
                _ => {}
            }
        }
    }
    Ok(())
}
