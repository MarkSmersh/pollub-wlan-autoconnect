use ratatui::{
    layout::{Alignment, Constraint, Layout, Margin, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span, Text},
    widgets::{Block, Clear, List, ListItem, ListState, Padding, Paragraph, Wrap},
    Frame,
};

use super::{safe_text, App, Dialog, Page, PickerAction, CONFIG_FIELDS, HOME_ACTIONS, SPOOF_ACTIONS};

#[cfg(not(windows))]
const BACKGROUND: Color = Color::Rgb(13, 19, 30);
#[cfg(windows)]
const BACKGROUND: Color = Color::Reset;
const DARK: Color = Color::Rgb(13, 19, 30);
const PANEL: Color = Color::Rgb(21, 31, 48);
const INK: Color = Color::Rgb(234, 242, 255);
const MUTED: Color = Color::Rgb(157, 177, 205);
const ACCENT: Color = Color::Rgb(104, 239, 211);
const FOCUS: Color = Color::Rgb(34, 65, 78);
const CAUTION: Color = Color::Rgb(255, 166, 145);

pub(super) fn draw(frame: &mut Frame, app: &App<'_>) {
    let area = frame.area();
    frame.render_widget(Block::default().style(Style::new().bg(BACKGROUND).fg(INK)), area);
    if area.width < 42 || area.height < 14 {
        frame.render_widget(
            Paragraph::new("Resize the terminal to at least 42 columns and 14 rows.").wrap(Wrap { trim: true }),
            area,
        );
        return;
    }

    let inner = area.inner(Margin { horizontal: 1, vertical: 0 });
    let [header, tabs, content, status, shortcuts] = Layout::vertical([
        Constraint::Length(3),
        Constraint::Length(2),
        Constraint::Min(4),
        Constraint::Length(2),
        Constraint::Length(1),
    ]).areas(inner);

    draw_header(frame, app, header);
    draw_tabs(frame, app.page, tabs);

    match app.page {
        Page::Start => draw_start(frame, app, content),
        Page::Accounts => draw_accounts(frame, app, content),
        Page::Config => draw_config(frame, app, content),
        Page::Spoof => draw_list(frame, content, "MAC address", SPOOF_ACTIONS.into_iter().map(ListItem::new), Some(app.row())),
    }

    draw_status(frame, app, status);
    draw_shortcuts(frame, app, shortcuts);

    if let Some(dialog) = &app.dialog {
        draw_dialog(frame, app, dialog);
    }
}

fn draw_header(frame: &mut Frame, app: &App<'_>, area: Rect) {
    let [title, status] = Layout::horizontal([Constraint::Fill(1), Constraint::Length(20)]).areas(area);
    let brand = Line::from(vec![
        Span::styled("◈  ", Style::new().fg(ACCENT)),
        Span::styled("POLLUB WLAN", strong(if cfg!(windows) { Color::Reset } else { INK })),
    ]);
    frame.render_widget(Paragraph::new(brand), title);
    let (label, color) = if app.running { ("●  SIGN-IN ACTIVE", ACCENT) } else { ("○  IDLE", MUTED) };
    frame.render_widget(
        Paragraph::new(Span::styled(label, strong(color))).alignment(Alignment::Right),
        status,
    );
}

fn draw_tabs(frame: &mut Frame, page: Page, area: Rect) {
    let mut tabs = Vec::new();
    for tab in Page::ALL {
        let style = if tab == page {
            strong(DARK).bg(ACCENT)
        } else {
            Style::new().fg(MUTED).bg(PANEL)
        };
        tabs.push(Span::styled(format!(" {}  {} ", tab.index() + 1, tab.label()), style));
        tabs.push(Span::raw(" "));
    }
    frame.render_widget(Paragraph::new(Line::from(tabs)), area);
}

fn draw_start(frame: &mut Frame, app: &App<'_>, area: Rect) {
    let (actions_area, session_area) = if area.width >= 70 {
        let [actions, _, session] = Layout::horizontal([
            Constraint::Length(31), Constraint::Length(2), Constraint::Fill(1),
        ]).areas(area);
        (actions, Some(session))
    } else {
        (area, None)
    };

    let rows = HOME_ACTIONS.iter().enumerate().map(|(index, action)| {
        let unavailable = (index < 2 && app.running) || (index == 2 && !app.running);
        let style = if unavailable { Style::new().fg(MUTED) } else { Style::new().fg(INK) };
        ListItem::new(Line::styled(*action, style))
    });
    draw_list(frame, actions_area, "Connection", rows, Some(app.row()));

    if let Some(area) = session_area {
        let account = app.settings.accounts.first().map_or_else(
            || "Enter credentials at sign-in".to_owned(),
            |name| safe_text(name),
        );
        let adapter = app.settings.spoof_adapter.as_ref().map_or_else(
            || "Choose in Config".to_owned(),
            |network| network.label(),
        );
        let mut lines = vec![
            Line::styled("DEFAULT ACCOUNT", strong(MUTED)),
            Line::styled(account, strong(INK)),
            Line::default(),
            Line::styled("SPOOF ADAPTER", strong(MUTED)),
            Line::styled(adapter, Style::new().fg(INK)),
            Line::default(),
            setting_line("System tray", enabled(app.settings.tray), area.width),
            setting_line("Auto-spoof", enabled(app.settings.auto_spoof), area.width),
        ];
        if app.settings.auto_spoof {
            lines.push(setting_line("Delay", format!("{} seconds", app.settings.spoof_delay_seconds()), area.width));
        }
        frame.render_widget(
            Paragraph::new(Text::from(lines)).block(panel("Session")).wrap(Wrap { trim: true }),
            area,
        );
    }
}

fn draw_accounts(frame: &mut Frame, app: &App<'_>, area: Rect) {
    if !app.settings.remember_accounts || app.settings.accounts.is_empty() {
        let lines = if app.settings.remember_accounts {
            vec![
                Line::styled("No saved accounts", strong(INK)),
                Line::default(),
                Line::from(vec![Span::styled("a", strong(ACCENT)), Span::raw("  Add an account")]),
            ]
        } else {
            vec![
                Line::styled("Account storage is off", strong(INK)),
                Line::default(),
                Line::from(vec![Span::styled("3", strong(ACCENT)), Span::raw("  Enable Save accounts in Config")]),
            ]
        };
        frame.render_widget(Paragraph::new(lines).block(panel("Saved accounts")), area);
        return;
    }

    let rows = app.settings.accounts.iter().enumerate().map(|(index, name)| {
        let mut line = vec![Span::raw(safe_text(name))];
        if index == 0 {
            line.push(Span::styled("   DEFAULT", strong(ACCENT)));
        }
        ListItem::new(Line::from(line))
    });
    let title = format!("Saved accounts · {}", app.settings.accounts.len());
    draw_list(frame, area, &title, rows, Some(app.row()));
}

fn draw_config(frame: &mut Frame, app: &App<'_>, area: Rect) {
    let values = [
        enabled(app.settings.tray).to_owned(),
        app.autostart.map_or("Unavailable", enabled).to_owned(),
        enabled(app.settings.remember_accounts).to_owned(),
        enabled(app.settings.auto_spoof).to_owned(),
        format!("{} seconds", app.settings.spoof_delay_seconds()),
        app.settings.spoof_adapter.as_ref().map_or_else(|| "Choose adapter".to_owned(), |network| network.label()),
    ];
    let rows = CONFIG_FIELDS.into_iter().zip(values).map(|(label, value)| {
        ListItem::new(setting_line(label, value, area.width))
    });
    draw_list(frame, area, "Preferences", rows, Some(app.row()));
}

fn setting_line(label: &str, value: impl Into<String>, width: u16) -> Line<'static> {
    let value = value.into();
    let value_style = match value.as_str() {
        "On" => strong(ACCENT),
        "Off" | "Unavailable" => Style::new().fg(MUTED),
        _ => Style::new().fg(INK),
    };
    let padding = if width >= 55 { 21 } else { 14 };
    Line::from(vec![
        Span::styled(format!("{label:<padding$} "), Style::new().fg(MUTED)),
        Span::styled(value, value_style),
    ])
}

fn draw_status(frame: &mut Frame, app: &App<'_>, area: Rect) {
    let (label, message, color) = if let Some(task) = &app.task {
        ("WORKING", task.label.to_owned(), ACCENT)
    } else if let Some(notice) = &app.notice {
        (if notice.error { "ERROR" } else { "STATUS" }, safe_text(&notice.message), if notice.error { CAUTION } else { ACCENT })
    } else if !app.status.is_empty() {
        ("STATUS", safe_text(&app.status), MUTED)
    } else {
        ("STATUS", "Ready to sign in".into(), MUTED)
    };
    let line = Line::from(vec![
        Span::styled(format!(" {label} "), strong(DARK).bg(color)),
        Span::styled(format!("  {message}"), Style::new().fg(if cfg!(windows) { Color::Reset } else { INK })),
    ]);
    if let Some(seconds) = app.auto_spoof_seconds {
        let countdown = Line::styled(format!("Next MAC change in {seconds} seconds"), strong(ACCENT));
        frame.render_widget(Paragraph::new(vec![countdown, line]), area);
    } else if app.notice.as_ref().is_some_and(|notice| notice.error) {
        frame.render_widget(Paragraph::new(line).wrap(Wrap { trim: true }), area);
    } else {
        frame.render_widget(Paragraph::new(line).block(Block::default().padding(Padding::top(1))), area);
    }
}

fn draw_shortcuts(frame: &mut Frame, app: &App<'_>, area: Rect) {
    let shortcuts: &[(&str, &str)] = if app.task.is_some() {
        &[]
    } else {
        match (&app.dialog, app.page) {
            (Some(Dialog::Credentials { .. }), _) => &[("Tab", "field"), ("Enter", "continue"), ("Esc", "back")],
            (Some(Dialog::Picker { .. }), _) => &[("↑↓", "move"), ("1…", "choose"), ("Enter", "confirm"), ("0 / Esc", "back")],
            (Some(_), _) => &[("Enter", "confirm"), ("Esc", "cancel")],
            (None, Page::Accounts) if app.settings.remember_accounts => &[
                ("Tab", "tabs"), ("↑↓", "move"), ("Enter", "select"),
                ("a", "add"), ("e", "edit"), ("Del", "remove"), ("q", "quit"),
            ],
            (None, _) => &[("Tab", "tabs"), ("↑↓", "move"), ("Enter", "open"), ("q", "quit")],
        }
    };
    let hints = shortcuts.iter().flat_map(|(key, label)| [
        Span::styled(*key, strong(ACCENT)),
        Span::styled(format!(" {label}    "), Style::new().fg(if cfg!(windows) { Color::Reset } else { MUTED })),
    ]).collect::<Vec<_>>();
    frame.render_widget(Paragraph::new(Line::from(hints)), area);
}

fn draw_dialog(frame: &mut Frame, app: &App<'_>, dialog: &Dialog) {
    let (width, height) = match dialog {
        Dialog::Picker { adapters, .. } => (64, u16::try_from(adapters.len()).unwrap_or(u16::MAX).saturating_add(5).min(16)),
        Dialog::Credentials { .. } => (60, 10),
        _ => (60, 8),
    };
    let area = centered(frame.area(), width, height);
    frame.render_widget(Clear, area);
    match dialog {
        Dialog::Credentials { save, username, password, password_focused } => {
            let masked = "•".repeat(password.chars().count().min(64));
            let (user_mark, password_mark) = if *password_focused { ("  ", "› ") } else { ("› ", "  ") };
            let lines = vec![
                Line::from(vec![
                    Span::styled(format!("{user_mark}Username  "), strong(ACCENT)),
                    Span::raw(safe_text(username)),
                ]),
                Line::default(),
                Line::from(vec![
                    Span::styled(format!("{password_mark}Password  "), strong(ACCENT)),
                    Span::raw(masked),
                ]),
            ];
            let title = if *save { "Add or update account" } else { "One-time sign-in" };
            frame.render_widget(Paragraph::new(lines).block(panel(title)), area);
        }
        Dialog::Delay(value) => {
            let lines = vec![
                Line::styled(format!("Current delay  {} seconds", app.settings.spoof_delay_seconds()), Style::new().fg(MUTED)),
                Line::default(),
                Line::styled(format!("›  {value}"), strong(ACCENT)),
                Line::styled("Enter 0 to restore the default delay.", Style::new().fg(MUTED)),
            ];
            frame.render_widget(Paragraph::new(lines).block(panel("Auto-spoof delay")), area);
        }
        Dialog::Picker { purpose, adapters, row, number } => {
            let title = match purpose {
                PickerAction::Select => "Spoof adapter",
                PickerAction::EnableAuto => "Auto-spoof adapter",
                PickerAction::Rotate => "Choose adapter to spoof",
                PickerAction::Restore => "Choose adapter to restore",
            };
            let border = panel(title);
            let inner = border.inner(area);
            frame.render_widget(border, area);
            let [list_area, input] = Layout::vertical([Constraint::Fill(1), Constraint::Length(1)]).areas(inner);
            let rows = adapters.iter().enumerate().map(|(index, network)| {
                ListItem::new(format!("{}. {}", index + 1, network.label()))
            });
            draw_selectable(frame, list_area, rows, Some(*row));
            frame.render_widget(
                Paragraph::new(Line::styled(format!("Adapter number  {number}"), strong(ACCENT))),
                input,
            );
        }
        Dialog::Confirm { title, message, .. } => frame.render_widget(
            Paragraph::new(message.as_str()).block(panel(title)).wrap(Wrap { trim: true }),
            area,
        ),
    }
}

fn draw_list<'a>(
    frame: &mut Frame,
    area: Rect,
    title: &str,
    rows: impl IntoIterator<Item = ListItem<'a>>,
    selected: Option<usize>,
) {
    let block = panel(title);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    draw_selectable(frame, inner, rows, selected);
}

fn draw_selectable<'a>(
    frame: &mut Frame,
    area: Rect,
    rows: impl IntoIterator<Item = ListItem<'a>>,
    selected: Option<usize>,
) {
    let list = List::new(rows)
        .style(Style::new().fg(INK))
        .highlight_symbol("› ")
        .highlight_style(Style::new().bg(FOCUS).fg(ACCENT));
    let mut state = ListState::default().with_selected(selected);
    frame.render_stateful_widget(list, area, &mut state);
}

fn panel(title: &str) -> Block<'_> {
    Block::default()
        .title(Line::styled(format!(" {title} "), strong(INK)))
        .style(Style::new().bg(PANEL).fg(INK))
        .padding(Padding::new(2, 2, 1, 0))
}

fn centered(area: Rect, width: u16, height: u16) -> Rect {
    let width = width.min(area.width.saturating_sub(4));
    let height = height.min(area.height.saturating_sub(4));
    Rect::new(area.x + (area.width - width) / 2, area.y + (area.height - height) / 2, width, height)
}

fn strong(color: Color) -> Style {
    Style::new().fg(color).add_modifier(Modifier::BOLD)
}

fn enabled(enabled: bool) -> &'static str {
    if enabled { "On" } else { "Off" }
}

#[cfg(test)]
mod tests {
    use ratatui::{backend::TestBackend, Terminal};

    use super::*;
    use crate::settings::Store;

    fn screen(app: &App<'_>) -> anyhow::Result<String> {
        let mut terminal = Terminal::new(TestBackend::new(96, 27))?;
        terminal.draw(|frame| draw(frame, app))?;
        let buffer = terminal.backend().buffer();
        let mut screen = String::new();
        for y in 0..27 {
            for x in 0..96 {
                if let Some(cell) = buffer.cell((x, y)) {
                    screen.push_str(cell.symbol());
                }
            }
            screen.push('\n');
        }
        Ok(screen)
    }

    #[test]
    fn renders_each_page_and_masks_the_password() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store { dir: root.path().into() };
        let mut app = App::new(&store)?;
        assert!(screen(&app)?.contains("Start sign-in"));
        assert!(!screen(&app)?.contains("Spoof random"));
        app.page = Page::Spoof;
        assert!(screen(&app)?.contains("Spoof random"));
        assert!(screen(&app)?.contains("Spoof reset"));
        app.auto_spoof_seconds = Some(42);
        assert!(screen(&app)?.contains("Next MAC change in 42 seconds"));
        app.page = Page::Accounts;
        app.settings.accounts.push("student@example.test".into());
        assert!(screen(&app)?.contains("student@example.test"));
        app.page = Page::Config;
        assert!(screen(&app)?.contains("Spoof adapter"));

        app.dialog = Some(Dialog::Credentials {
            save: false,
            username: "student@example.test".into(),
            password: "example-secret".into(),
            password_focused: true,
        });
        let content = screen(&app)?;
        assert!(content.contains("Password"));
        assert!(content.contains("••••"));
        assert!(!content.contains("example-secret"));
        Ok(())
    }
}
