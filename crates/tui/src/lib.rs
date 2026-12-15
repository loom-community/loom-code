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
use loom_code_core::{Event, loop_state::ApprovalChoice};
use ratatui::{
    Frame, Terminal,
    backend::CrosstermBackend,
    layout::{Constraint, Layout},
    style::{Color, Stylize},
    text::{Line, Span, Text},
    widgets::{Block, Paragraph, Scrollbar, ScrollbarOrientation, ScrollbarState, Wrap},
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
    mode: String,
    above_bottom: u16,
    page: u16,
    approval_pending: bool,
    approval_scroll: u16,
    approval: Option<(String, oneshot::Sender<ApprovalChoice>)>,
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
            mode: "default".into(),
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
            Event::Status(status) => {
                let status = clean(&status);
                if let Some(mode) = status.strip_prefix("mode: ") {
                    self.mode = mode.to_owned();
                } else if let Some(diff) = status.strip_prefix("diff:\n") {
                    self.append_diff_summary(diff);
                } else {
                    self.status = status;
                }
            }
            Event::ApprovalRequested { summary, .. } => {
                self.transcript
                    .push_line(Line::from("Approval required".yellow().bold()));
                self.append_diff_summary(&summary);
            }
            Event::Usage { context, budget } => {
                self.context = context;
                self.budget = budget;
            }
            Event::Stopped(reason) => {
                self.approval_pending = false;
                self.approval = None;
                self.approval_scroll = 0;
                self.status = format!("stopped: {}", clean(&reason));
            }
        }
    }

    fn diff_text(summary: &str) -> Text<'static> {
        let mut text = Text::default();
        for line in clean(summary).lines() {
            let color = if line.starts_with('+') && !line.starts_with("+++") {
                Color::Green
            } else if line.starts_with('-') && !line.starts_with("---") {
                Color::Red
            } else if line.starts_with("@@") {
                Color::Cyan
            } else {
                Color::Reset
            };
            text.push_line(Line::from(Span::styled(line.to_owned(), color)));
        }
        text
    }

    fn append_diff_summary(&mut self, summary: &str) {
        self.transcript.extend(Self::diff_text(summary).lines);
    }

    fn approval_choice(key: KeyEvent) -> Option<ApprovalChoice> {
        if key.kind == KeyEventKind::Release {
            return None;
        }
        match (key.code, key.modifiers) {
            (KeyCode::Char('y'), KeyModifiers::NONE) => Some(ApprovalChoice::Once),
            (KeyCode::Char('s'), KeyModifiers::NONE) => Some(ApprovalChoice::Standing),
            (KeyCode::Char('n'), KeyModifiers::NONE) | (KeyCode::Esc, _) => {
                Some(ApprovalChoice::Deny)
            }
            _ => None,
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
        if self.approval_pending {
            self.approval_key(key);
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

    fn approval_key(&mut self, key: KeyEvent) -> bool {
        if let Some(choice) = Self::approval_choice(key) {
            if let Some((_, answer)) = self.approval.take() {
                let _ = answer.send(choice);
                self.approval_pending = false;
                self.approval_scroll = 0;
                self.status = format!("approval: {choice:?}");
            }
            return true;
        }
        if key.kind != KeyEventKind::Release {
            match key.code {
                KeyCode::PageUp => {
                    self.approval_scroll = self.approval_scroll.saturating_add(self.page)
                }
                KeyCode::PageDown => {
                    self.approval_scroll = self.approval_scroll.saturating_sub(self.page)
                }
                KeyCode::Up => self.approval_scroll = self.approval_scroll.saturating_add(1),
                KeyCode::Down => self.approval_scroll = self.approval_scroll.saturating_sub(1),
                _ => {}
            }
        }
        false
    }

    fn expire_closed_approval(&mut self) {
        if self
            .approval
            .as_ref()
            .is_some_and(|(_, answer)| answer.is_closed())
        {
            self.approval = None;
            self.approval_pending = false;
            self.approval_scroll = 0;
            self.status = "approval expired".into();
        }
    }

    fn paste(&mut self, text: &str) {
        if !self.approval_pending {
            self.input.insert_str(clean(text));
        }
    }

    fn draw(&mut self, frame: &mut Frame) {
        let height = if self.approval_pending {
            0
        } else {
            u16::try_from(self.input.lines().len().min(6)).unwrap_or(6) + 2
        };
        let [messages, editor, status] = Layout::vertical([
            Constraint::Min(0),
            Constraint::Length(height),
            Constraint::Length(1),
        ])
        .areas(frame.area());
        let prompt = if self.approval_pending {
            let [body, choices] =
                Layout::vertical([Constraint::Min(0), Constraint::Length(1)]).areas(messages);
            let text = self
                .approval
                .as_ref()
                .map_or_else(Text::default, |(summary, _)| Self::diff_text(summary));
            let content = Paragraph::new(text).wrap(Wrap { trim: false });
            let overflow = content
                .line_count(body.width)
                .saturating_sub(usize::from(body.height));
            let max = u16::try_from(overflow).unwrap_or(u16::MAX);
            self.page = body.height.saturating_sub(1).max(1);
            self.approval_scroll = self.approval_scroll.min(max);
            frame.render_widget(content.scroll((max - self.approval_scroll, 0)), body);
            let mut bar =
                ScrollbarState::new(overflow).position(usize::from(max - self.approval_scroll));
            frame.render_stateful_widget(
                Scrollbar::new(ScrollbarOrientation::VerticalRight),
                body,
                &mut bar,
            );
            frame.render_widget(
                Line::from("y once · s standing · n deny · ↑↓ / PgUp / PgDn scroll")
                    .yellow()
                    .bold(),
                choices,
            );
            editor
        } else {
            let chat = Paragraph::new(self.transcript.clone()).wrap(Wrap { trim: false });
            let overflow = chat
                .line_count(messages.width)
                .saturating_sub(usize::from(messages.height));
            let max = u16::try_from(overflow).unwrap_or(u16::MAX);
            self.page = messages.height.saturating_sub(1).max(1);
            self.above_bottom = self.above_bottom.min(max);
            frame.render_widget(chat.scroll((max - self.above_bottom, 0)), messages);
            editor
        };
        let block = Block::bordered()
            .title(" Enter send · Ctrl+J newline · ↑↓ history · PgUp/PgDn scroll · Esc quit ");
        let inner = block.inner(prompt);
        frame.render_widget(block, prompt);
        if !inner.is_empty() && !self.approval_pending {
            frame.render_widget(&self.input, inner);
        }
        let summary = format!(
            "{} | mode: {} | context {} | budget {}% | {}",
            self.model, self.mode, self.context, self.budget, self.status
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
    let mut approvals_open = true;
    loop {
        terminal.draw(|frame| app.draw(frame))?;
        tokio::select! {
            biased;
            request = approvals.recv(), if approvals_open && app.approval.is_none() => {
                if let Some(request) = request {
                    app.approval_pending = true;
                    app.status = "approval pending: y once / s standing / n deny".into();
                    app.approval_scroll = 0;
                    app.approval = Some(request);
                } else {
                    approvals_open = false;
                }
            },
            _ = async { app.approval.as_mut().unwrap().1.closed().await }, if app.approval.is_some() => {
                app.expire_closed_approval();
            },
            event = events.recv() => match event {
                Some(event) => app.apply_event(event),
                None => break,
            },
            event = input.next() => match event.transpose()? {
                Some(Input::Key(key)) if app.key(key,&prompts)? => break,
                Some(Input::Paste(text)) => app.paste(&text),
                None => break,
                _ => {}
            }
        }
        app.expire_closed_approval();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{backend::TestBackend, style::Modifier};
    use tokio::sync::mpsc::unbounded_channel;

    fn request(summary: &str) -> Event {
        Event::ApprovalRequested {
            id: "id".into(),
            name: "apply_patch".into(),
            args_hash: "hash".into(),
            summary: summary.into(),
        }
    }

    fn pending(app: &mut App, summary: &str) -> oneshot::Receiver<ApprovalChoice> {
        let (answer, response) = oneshot::channel();
        app.approval = Some((summary.into(), answer));
        app.approval_pending = true;
        app.apply_event(request(summary));
        response
    }

    #[test]
    fn approval_displays_multiline_diff_without_losing_input() {
        let mut app = App::default();
        app.input.insert_str("private draft");
        let _response = pending(&mut app, "@@ -1 +1 @@\n-old value\n+new value\ncontext");
        let text = screen(&mut app);
        assert!(text.contains("@@ -1 +1 @@"));
        assert!(text.contains("-old value"));
        assert!(text.contains("+new value"));
        assert!(text.contains("y once"));
        assert!(text.contains("s standing"));
        assert!(text.contains("n deny"));
        assert!(!text.contains("private draft"));
    }

    #[test]
    fn long_approval_diff_scrolls_to_beginning_and_back() {
        let mut app = App::default();
        let mut summary = String::from("first diff line\n");
        for i in 0..80 {
            summary.push_str(&format!("+line {i}\n"));
        }
        summary.push_str("last diff line");
        let _response = pending(&mut app, &summary);
        assert!(screen(&mut app).contains("last diff line"));
        for _ in 0..30 {
            app.key(KeyCode::PageUp.into(), &unbounded_channel().0)
                .unwrap();
        }
        assert!(screen(&mut app).contains("first diff line"));
        for _ in 0..30 {
            app.key(KeyCode::PageDown.into(), &unbounded_channel().0)
                .unwrap();
        }
        assert!(screen(&mut app).contains("last diff line"));
    }

    #[test]
    fn approval_choices_never_reach_prompt_channel() {
        for (key, expected) in [
            ('y', ApprovalChoice::Once),
            ('s', ApprovalChoice::Standing),
            ('n', ApprovalChoice::Deny),
        ] {
            let mut app = App::default();
            let mut response = pending(&mut app, "diff");
            let (tx, mut rx) = unbounded_channel();
            app.key(KeyCode::Char(key).into(), &tx).unwrap();
            assert!(rx.try_recv().is_err());
            assert_eq!(response.try_recv().unwrap(), expected);
            assert!(!app.approval_pending);
            assert_eq!(app.status, format!("approval: {expected:?}"));
        }
    }

    #[test]
    fn unrelated_approval_keys_and_paste_are_not_echoed() {
        let mut app = App::default();
        let _response = pending(&mut app, "diff");
        let (tx, mut rx) = unbounded_channel();
        app.key(KeyCode::Char('x').into(), &tx).unwrap();
        app.paste("private pasted text");
        app.key(KeyCode::Enter.into(), &tx).unwrap();
        assert_eq!(app.input.lines(), &[""]);
        assert!(rx.try_recv().is_err());
        assert!(app.approval_pending);
    }

    #[test]
    fn stopped_clears_expired_approval_and_restores_mode() {
        let mut app = App::default();
        let _response = pending(&mut app, "diff");
        app.apply_event(Event::Stopped("approval timeout".into()));
        assert!(!app.approval_pending);
        app.apply_event(Event::Status("mode: plan".into()));
        assert!(screen(&mut app).contains("mode: plan"));
        let (tx, mut rx) = unbounded_channel();
        app.input.insert_str("next prompt");
        app.key(KeyCode::Enter.into(), &tx).unwrap();
        assert_eq!(rx.try_recv().unwrap(), "next prompt");
    }

    #[test]
    fn diff_lines_are_colored_by_change_kind() {
        let mut app = App::default();
        let _response = pending(&mut app, "@@ -1 +1 @@\n-old\n+new");
        let mut term = Terminal::new(TestBackend::new(90, 12)).unwrap();
        term.draw(|f| app.draw(f)).unwrap();
        let cells = &term.backend().buffer().content;
        assert!(
            cells
                .iter()
                .any(|c| c.symbol() == "@" && c.fg == Color::Cyan)
        );
        assert!(
            cells
                .iter()
                .any(|c| c.symbol() == "-" && c.fg == Color::Red)
        );
        assert!(
            cells
                .iter()
                .any(|c| c.symbol() == "+" && c.fg == Color::Green)
        );
    }

    #[test]
    fn mode_survives_stopped_and_undo_events() {
        let mut app = App::default();
        app.apply_event(Event::Status("mode: plan".into()));
        app.apply_event(Event::Stopped("undo complete".into()));
        let text = screen(&mut app);
        assert!(text.contains("mode: plan"));
        assert!(text.contains("stopped: undo complete"));
    }

    #[test]
    fn automatic_approval_preview_renders_without_entering_approval() {
        let mut app = App::new("model".into());
        app.apply_event(Event::Status("mode: acceptEdits".into()));
        app.apply_event(Event::Status(
            "diff:\n--- a/file\n+++ b/file\n-old\n+new".into(),
        ));
        let text = screen(&mut app);
        assert!(text.contains("-old"));
        assert!(text.contains("+new"));
        assert!(text.contains("mode: acceptEdits"));
        assert!(!app.approval_pending);
    }

    #[test]
    fn dropped_approval_receiver_unblocks_input() {
        let mut app = App::default();
        let response = pending(&mut app, "diff");
        drop(response);
        app.expire_closed_approval();
        assert!(!app.approval_pending);
        assert!(app.approval.is_none());
        assert!(screen(&mut app).contains("approval expired"));
        let (tx, mut rx) = unbounded_channel();
        app.input.insert_str("after timeout");
        app.key(KeyCode::Enter.into(), &tx).unwrap();
        assert_eq!(rx.try_recv().unwrap(), "after timeout");
    }

    #[test]
    fn escape_deny_does_not_quit_while_approval_pending() {
        let mut app = App::default();
        let mut response = pending(&mut app, "diff");
        let (tx, _rx) = unbounded_channel();
        assert!(!app.key(KeyCode::Esc.into(), &tx).unwrap());
        assert_eq!(response.try_recv().unwrap(), ApprovalChoice::Deny);
        assert!(!app.approval_pending);
    }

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
        assert!(
            screen(&mut app)
                .contains("model-x | mode: default | context 42 | budget 80% | thinking")
        );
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
