//! Event-driven chat UI. Core events add transcript entries and approval prompts.
use anyhow::{Result, anyhow};
use crossterm::{
    cursor::Show,
    event::{
        DisableBracketedPaste, EnableBracketedPaste, Event as Input, EventStream, KeyCode,
        KeyEvent, KeyEventKind, KeyModifiers,
    },
    execute,
    terminal::{EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode},
};
use futures_util::StreamExt;
use loom_core::{Event, loop_state::ApprovalChoice};
use ratatui::{
    Frame, Terminal,
    backend::CrosstermBackend,
    layout::{Constraint, Layout},
    style::{Color, Stylize},
    text::{Line, Text},
    widgets::{Block, Paragraph, Wrap},
};
use ratatui_textarea::TextArea;
use std::io::stdout;
use tokio::sync::{
    mpsc::{UnboundedReceiver, UnboundedSender},
    oneshot,
};

#[derive(Default)]
struct App {
    model: String,
    transcript: Text<'static>,
    input: TextArea<'static>,
    history: Vec<String>,
    browsing: Option<usize>,
    draft: String,
    context: u64,
    budget: u8,
    status: String,
    above_bottom: u16,
    page: u16,
    approval_pending: bool,
}

fn clean(s: &str) -> String {
    s.replace("\r\n", "\n")
        .replace('\r', "\n")
        .chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .collect()
}

impl App {
    fn new(model: String) -> Self {
        Self {
            model: clean(&model),
            status: "ready".into(),
            ..Self::default()
        }
    }

    fn apply_event(&mut self, event: Event) {
        match event {
            Event::User(body) => {
                self.transcript.push_line(Line::from("You".cyan().bold()));
                self.transcript.extend(Text::from(clean(&body)).lines);
            }
            Event::Assistant(body) => {
                self.transcript
                    .push_line(Line::from("Assistant".green().bold()));
                let body = clean(&body);
                for mut line in tui_markdown::from_str(&body).lines {
                    let mut owned = Line::default().style(line.style);
                    for span in line.spans.drain(..) {
                        owned.push_span(ratatui::text::Span::styled(
                            span.content.into_owned(),
                            span.style,
                        ));
                    }
                    self.transcript.push_line(owned);
                }
            }
            Event::Status(status) => self.status = clean(&status),
            Event::ApprovalRequested { summary, .. } => {
                self.approval_pending = true;
                self.transcript
                    .push_line(Line::from("Approval required".yellow().bold()));
                self.transcript.extend(Text::from(clean(&summary)).lines);
                self.status = "approval pending: y once / s standing / n deny".into();
            }
            Event::Usage { context, budget } => {
                self.context = context;
                self.budget = budget;
            }
            Event::Stopped(reason) => self.status = format!("stopped: {}", clean(&reason)),
        }
    }

    fn submit_input(&mut self) -> Option<String> {
        let text = self.input.lines().join("\n").trim().to_owned();
        if text.is_empty() {
            return None;
        }
        self.history.push(text.clone());
        self.input = TextArea::default();
        self.browsing = None;
        self.draft.clear();
        self.above_bottom = 0;
        Some(text)
    }

    fn history_move(&mut self, previous: bool) {
        let len = self.history.len();
        let current = self.browsing.unwrap_or(len);
        let next = if previous {
            current.saturating_sub(1)
        } else {
            (current + 1).min(len)
        };
        if next == current {
            return;
        }
        if current == len {
            self.draft = self.input.lines().join("\n");
        }
        self.browsing = (next < len).then_some(next);
        self.input = TextArea::default();
        self.input
            .insert_str(self.history.get(next).unwrap_or(&self.draft));
    }

    fn key(&mut self, key: KeyEvent, prompts: &UnboundedSender<String>) -> Result<bool> {
        if key.kind == KeyEventKind::Release {
            return Ok(false);
        }
        match (key.code, key.modifiers) {
            (KeyCode::Esc, _) | (KeyCode::Char('c'), KeyModifiers::CONTROL) => return Ok(true),
            (KeyCode::Enter, KeyModifiers::NONE) => {
                if let Some(prompt) = self.submit_input() {
                    prompts
                        .send(prompt)
                        .map_err(|_| anyhow!("core prompt channel closed"))?;
                }
            }
            (KeyCode::Char('j'), KeyModifiers::CONTROL) | (KeyCode::Enter, _) => {
                self.input.insert_newline();
            }
            (KeyCode::Up, KeyModifiers::NONE) if self.input.cursor().0 == 0 => {
                self.history_move(true)
            }
            (KeyCode::Down, KeyModifiers::NONE)
                if self.input.cursor().0 + 1 == self.input.lines().len() =>
            {
                self.history_move(false)
            }
            (KeyCode::PageUp, _) => self.above_bottom = self.above_bottom.saturating_add(self.page),
            (KeyCode::PageDown, _) => {
                self.above_bottom = self.above_bottom.saturating_sub(self.page)
            }
            _ => {
                self.input.input(key);
            }
        }
        Ok(false)
    }

    fn draw(&mut self, frame: &mut Frame) {
        let height = u16::try_from(self.input.lines().len().min(6)).unwrap_or(6) + 2;
        let [messages, prompt, status] = Layout::vertical([
            Constraint::Min(0),
            Constraint::Length(height),
            Constraint::Length(1),
        ])
        .areas(frame.area());
        let chat = Paragraph::new(self.transcript.clone()).wrap(Wrap { trim: false });
        let overflow = chat
            .line_count(messages.width)
            .saturating_sub(usize::from(messages.height));
        let max = u16::try_from(overflow).unwrap_or(u16::MAX);
        self.page = messages.height.saturating_sub(1).max(1);
        self.above_bottom = self.above_bottom.min(max);
        frame.render_widget(chat.scroll((max - self.above_bottom, 0)), messages);
        let block = Block::bordered()
            .title(" Enter send · Ctrl+J newline · ↑↓ history · PgUp/PgDn scroll · Esc quit ");
        let inner = block.inner(prompt);
        frame.render_widget(block, prompt);
        if !inner.is_empty() {
            frame.render_widget(&self.input, inner);
        }
        let summary = format!(
            "{} | context {} | budget {}% | {}",
            self.model, self.context, self.budget, self.status
        );
        frame.render_widget(
            Line::from(summary).fg(if self.budget >= 80 {
                Color::Yellow
            } else {
                Color::Cyan
            }),
            status,
        );
    }
}

struct Restore;
impl Drop for Restore {
    fn drop(&mut self) {
        let _ = execute!(stdout(), DisableBracketedPaste, LeaveAlternateScreen, Show);
        let _ = disable_raw_mode();
    }
}

/// Run until the user quits or core disconnects.
///
/// # Errors
/// Returns terminal I/O errors and failures sending a prompt to core.
pub async fn run(
    model: String,
    prompts: UnboundedSender<String>,
    mut events: UnboundedReceiver<Event>,
    mut approvals: UnboundedReceiver<(String, oneshot::Sender<ApprovalChoice>)>,
) -> Result<()> {
    enable_raw_mode()?;
    let _restore = Restore;
    execute!(stdout(), EnterAlternateScreen, EnableBracketedPaste)?;
    let mut terminal = Terminal::new(CrosstermBackend::new(stdout()))?;
    let mut input = EventStream::new();
    let mut app = App::new(model);
    let mut pending: Option<oneshot::Sender<ApprovalChoice>> = None;
    loop {
        terminal.draw(|frame| app.draw(frame))?;
        tokio::select! {
            request = approvals.recv(), if pending.is_none() => {
                if let Some((_summary,answer)) = request { pending = Some(answer); }
            },
            event = events.recv() => match event {
                Some(event) => app.apply_event(event),
                None => break,
            },
            event = input.next() => match event.transpose()? {
                Some(Input::Key(key)) if pending.is_some() => {
                    if key.kind != KeyEventKind::Release {
                        let choice = match (key.code,key.modifiers) {
                            (KeyCode::Char('y'),KeyModifiers::NONE) => Some(ApprovalChoice::Once),
                            (KeyCode::Char('s'),KeyModifiers::NONE) => Some(ApprovalChoice::Standing),
                            (KeyCode::Char('n'),KeyModifiers::NONE) | (KeyCode::Esc,_) => Some(ApprovalChoice::Deny),
                            _ => None,
                        };
                        if let Some(choice) = choice {
                            let _ = pending.take().unwrap().send(choice);
                            app.approval_pending = false;
                            app.status = format!("approval: {choice:?}");
                        }
                    }
                },
                Some(Input::Key(key)) if app.key(key,&prompts)? => break,
                Some(Input::Paste(text)) if pending.is_none() => {app.input.insert_str(clean(&text));},
                None => break,
                _ => {}
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{backend::TestBackend, style::Modifier};
    use tokio::sync::mpsc::unbounded_channel;

    fn screen(app: &mut App) -> String {
        let mut term = Terminal::new(TestBackend::new(90, 12)).unwrap();
        term.draw(|f| app.draw(f)).unwrap();
        term.backend()
            .buffer()
            .content
            .iter()
            .map(|c| c.symbol())
            .collect()
    }

    #[test]
    fn history_restores_unsent_draft() {
        let mut app = App::default();
        app.input.insert_str("first");
        app.submit_input();
        app.input.insert_str("draft");
        app.history_move(true);
        assert_eq!(app.input.lines(), &["first"]);
        app.history_move(false);
        assert_eq!(app.input.lines(), &["draft"]);
    }
    #[test]
    fn user_only_echoes_on_core_event() {
        let mut app = App::default();
        app.input.insert_str("hello");
        app.submit_input();
        assert!(!screen(&mut app).contains("hello"));
        app.apply_event(Event::User("hello".into()));
        app.apply_event(Event::Assistant("there".into()));
        let text = screen(&mut app);
        assert!(text.find("hello").unwrap() < text.find("there").unwrap());
    }
    #[test]
    fn screen_renders_markdown_and_mode() {
        let mut app = App::default();
        app.apply_event(Event::Assistant("**answer**".into()));
        let mut term = Terminal::new(TestBackend::new(90, 20)).unwrap();
        term.draw(|f| app.draw(f)).unwrap();
        let cells = &term.backend().buffer().content;
        assert!(
            cells
                .iter()
                .any(|c| c.symbol() == "a" && c.modifier.contains(Modifier::BOLD))
        );
        assert!(screen(&mut app).contains("context"));
    }
    #[test]
    fn submitting_multiline_input_records_history_and_clears_editor() {
        let mut app = App::default();
        let (tx, mut rx) = unbounded_channel();
        app.input.insert_str("  read file");
        app.key(
            KeyEvent::new(KeyCode::Char('j'), KeyModifiers::CONTROL),
            &tx,
        )
        .unwrap();
        app.input.insert_str("中文  ");
        app.key(KeyCode::Enter.into(), &tx).unwrap();
        assert_eq!(rx.try_recv().unwrap(), "read file\n中文");
        assert_eq!(app.input.lines(), &[""]);
        assert_eq!(app.history, &["read file\n中文"]);
    }
    #[test]
    fn blank_input_is_not_submitted() {
        let mut app = App::default();
        app.input.insert_str(" \n\t ");
        assert_eq!(app.submit_input(), None);
        assert!(app.history.is_empty());
    }
    #[test]
    fn usage_and_status_are_reflected_in_status_line() {
        let mut app = App::new("model-x".into());
        app.apply_event(Event::Usage {
            context: 42,
            budget: 80,
        });
        app.apply_event(Event::Status("thinking".into()));
        assert!(screen(&mut app).contains("model-x | context 42 | budget 80% | thinking"));
        app.apply_event(Event::Stopped("done".into()));
        assert!(screen(&mut app).contains("stopped: done"));
    }
    #[test]
    fn long_transcript_follows_tail_and_scrolls_back() {
        let mut app = App::default();
        let (tx, _) = unbounded_channel();
        app.apply_event(Event::User("first\n1\n2\n3\n4\n5\n6\n7\n8\nlast".into()));
        assert!(screen(&mut app).contains("last"));
        app.key(KeyCode::PageUp.into(), &tx).unwrap();
        assert!(screen(&mut app).contains("first"));
        app.key(KeyCode::PageDown.into(), &tx).unwrap();
        assert!(screen(&mut app).contains("last"));
    }
    #[test]
    fn quit_and_closed_channel_do_not_disclose_input() {
        let mut app = App::default();
        let (tx, rx) = unbounded_channel();
        drop(rx);
        assert!(app.key(KeyCode::Esc.into(), &tx).unwrap());
        app.input.insert_str("private");
        let err = app.key(KeyCode::Enter.into(), &tx).unwrap_err();
        assert!(!err.to_string().contains("private"));
    }
}
