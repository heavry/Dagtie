use crate::dashboard::{Dashboard, TABS};
use crossterm::{
    cursor::{Hide, MoveTo, Show},
    event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers},
    execute, queue,
    style::{Color, Print, ResetColor, SetForegroundColor},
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
        let height = rows.saturating_sub(3) as usize;
        let mut frame = Vec::new();
        queue!(frame, MoveTo(0, 0), Clear(ClearType::All))?;
        let mut line = |y, text: &str, color| {
            queue!(
                frame,
                MoveTo(0, y),
                SetForegroundColor(color),
                Print(split(text, width).0)
            )
        };
        if width < 20 || height == 0 {
            line(0, "q 退出 · 请扩大窗口", Color::Yellow)?;
        } else {
            let mut content = Vec::new();
            if let Some(error) = self.error {
                wrap(&mut content, error, width);
            }
            let state = if let Some(d) = &self.data {
                for row in &d.pages[self.page] {
                    wrap(&mut content, row, width);
                }
                d.state.as_str()
            } else {
                "等待数据"
            };
            let (title, color) = match self.error {
                Some(_) if self.data.is_some() => ("读取失败 · 旧快照", Color::Yellow),
                Some(_) => ("读取失败 · 重试中", Color::Red),
                None => (
                    self.data.as_ref().map_or("离线只读", |d| d.title),
                    Color::Cyan,
                ),
            };
            line(0, &format!("{title}  {state}"), color)?;
            let labels = self.data.as_ref().map_or(&TABS, |d| &d.tabs);
            let tabs = if width >= 49 {
                labels
                    .iter()
                    .enumerate()
                    .map(|(i, t)| {
                        if self.page == i {
                            format!("[{} {t}]", i + 1)
                        } else {
                            format!(" {} {t} ", i + 1)
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(" ")
            } else {
                format!("{}/4  {}", self.page + 1, labels[self.page])
            };
            line(1, &tabs, Color::Green)?;
            self.offset = self.offset.min(content.len().saturating_sub(height));
            for (i, row) in content.iter().skip(self.offset).take(height).enumerate() {
                line(i as u16 + 2, row, Color::Reset)?;
            }
            let keys = if width >= 60 {
                "q 退出   r 刷新   Tab/1-4 切页   j/k 滚动"
            } else {
                "q r 1-4 j/k"
            };
            let end = (self.offset + height).min(content.len());
            line(
                rows - 1,
                &format!("{keys}  {end}/{}", content.len()),
                Color::Cyan,
            )?;
        }
        queue!(frame, ResetColor)?;
        out.write_all(&frame)?;
        out.flush()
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
