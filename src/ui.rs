//! Ratatui rendering. Pure presentation: reads App state and records hit
//! areas for mouse handling. No allocation-heavy work beyond the visible rows.

use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph, Wrap};
use ratatui::Frame;

use crate::api::SearchFilter;
use crate::app::{App, Focus, PageKind, PopupKind};
use crate::config::{Theme, THEME_NAMES};
use crate::keymap::{action_label, ALL_ACTIONS};
use crate::lyrics;
use crate::model::{ItemKind, Track};
use crate::util::{clip, truncate};

pub fn draw(f: &mut Frame, app: &mut App) {
    let area = f.area();
    if area.width == 0 || area.height == 0 {
        return;
    }
    let theme = app.theme.clone();
    f.render_widget(
        Block::default().style(Style::default().bg(theme.background).fg(theme.foreground)),
        area,
    );
    let show_info = app.settings.ui.show_selection_info;
    let chunks = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(3),
        Constraint::Length(if show_info { 1 } else { 0 }),
        Constraint::Length(4),
        Constraint::Length(1),
    ])
    .split(area);
    draw_header(f, app, chunks[0], &theme);
    let body_area = chunks[1];
    let sidebar_w = if app.sidebar_visible && body_area.width > 64 {
        app.settings.ui.sidebar_width.clamp(18, 42)
    } else {
        0
    };
    let lyrics_w = if app.lyrics_visible && body_area.width > 78 {
        34
    } else {
        0
    };
    let body = Layout::horizontal([
        Constraint::Length(sidebar_w),
        Constraint::Min(20),
        Constraint::Length(lyrics_w),
    ])
    .split(body_area);
    if sidebar_w > 0 {
        draw_sidebar(f, app, body[0], &theme);
    } else {
        app.hits.sidebar = Rect::default();
    }
    if lyrics_w > 0 {
        draw_lyrics(f, app, body[2], &theme);
    } else {
        app.hits.lyrics = Rect::default();
        app.hits.lys_height = 0;
    }
    draw_main(f, app, body[1], &theme);
    if show_info {
        draw_selection_info(f, app, chunks[2], &theme);
    }
    draw_playback_bar(f, app, chunks[3], &theme);
    draw_footer(f, app, chunks[4], &theme);
    if app.popup.is_some() {
        draw_popup(f, app, area, &theme);
    }
}

fn draw_header(f: &mut Frame, app: &mut App, area: Rect, theme: &Theme) {
    f.render_widget(
        Block::default().style(Style::default().bg(theme.surface)),
        area,
    );
    let mut x = area.x;
    let mut button = |label: &str, active: bool, width: u16| -> Rect {
        let rect = Rect {
            x,
            y: area.y,
            width: width.min(area.width.saturating_sub(x.saturating_sub(area.x))),
            height: 1,
        };
        let style = if active {
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(theme.muted)
        };
        f.render_widget(Paragraph::new(Span::styled(label, style)), rect);
        x = x.saturating_add(width);
        rect
    };
    app.hits.header_sidebar = button(" ☰ Playlists", app.sidebar_visible, 13);
    let back_rect = {
        let rect = Rect {
            x,
            y: area.y,
            width: 8,
            height: 1,
        };
        x = x.saturating_add(8);
        rect
    };
    app.hits.header_back = back_rect;
    let back_style = if app.page_idx > 0 {
        Style::default().fg(theme.secondary)
    } else {
        Style::default().fg(theme.border)
    };
    f.render_widget(
        Paragraph::new(Span::styled(" ← Back", back_style)),
        back_rect,
    );
    let fwd_rect = {
        let rect = Rect {
            x,
            y: area.y,
            width: 11,
            height: 1,
        };
        x = x.saturating_add(11);
        rect
    };
    app.hits.header_forward = fwd_rect;
    let fwd_style = if app.page_idx + 1 < app.pages.len() {
        Style::default().fg(theme.secondary)
    } else {
        Style::default().fg(theme.border)
    };
    f.render_widget(
        Paragraph::new(Span::styled(" Forward →", fwd_style)),
        fwd_rect,
    );

    let right_w = 12.min(area.width);
    let right = Rect {
        x: area.x + area.width.saturating_sub(right_w),
        y: area.y,
        width: right_w,
        height: 1,
    };
    app.hits.header_lyrics = right;
    let lyrics_style = if app.lyrics_visible {
        Style::default()
            .fg(theme.accent)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(theme.muted)
    };
    f.render_widget(
        Paragraph::new(Span::styled("♫ Lyrics ", lyrics_style)).alignment(Alignment::Right),
        right,
    );

    let mid_x = area.x.saturating_add(x.saturating_sub(area.x)).min(right.x);
    let mid = Rect {
        x: mid_x,
        y: area.y,
        width: right.x.saturating_sub(mid_x),
        height: 1,
    };
    let page_title = app
        .pages
        .get(app.page_idx)
        .map(|p| p.title.clone())
        .unwrap_or_else(|| "ytm".into());
    f.render_widget(
        Paragraph::new(Span::styled(
            truncate(&page_title, mid.width as usize),
            Style::default()
                .fg(theme.foreground)
                .add_modifier(Modifier::BOLD),
        ))
        .alignment(Alignment::Center),
        mid,
    );
}

fn draw_sidebar(f: &mut Frame, app: &mut App, area: Rect, theme: &Theme) {
    f.render_widget(
        Block::default().style(Style::default().bg(theme.background)),
        area,
    );
    let border = Rect {
        x: area.x + area.width.saturating_sub(1),
        y: area.y,
        width: 1,
        height: area.height,
    };
    f.render_widget(
        Block::default().style(Style::default().fg(theme.border)),
        border,
    );
    let title_style = if app.focus == Focus::Sidebar {
        Style::default()
            .fg(theme.accent)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default()
            .fg(theme.foreground)
            .add_modifier(Modifier::BOLD)
    };
    f.render_widget(
        Paragraph::new(Span::styled(" Playlists", title_style)),
        Rect {
            x: area.x,
            y: area.y,
            width: area.width.saturating_sub(1),
            height: 1,
        },
    );
    let list_area = Rect {
        x: area.x,
        y: area.y + 1,
        width: area.width.saturating_sub(1),
        height: area.height.saturating_sub(1),
    };
    app.hits.sidebar = if app.playlists.is_empty() {
        Rect::default()
    } else {
        list_area
    };
    if app.playlists.is_empty() {
        let message = if app.playlist_status.is_empty() {
            "No playlists"
        } else {
            &app.playlist_status
        };
        f.render_widget(
            Paragraph::new(vec![
                Line::from(Span::styled(" ", Style::default())),
                Line::from(Span::styled(
                    format!(" {message}"),
                    Style::default().fg(theme.muted),
                )),
            ])
            .wrap(Wrap { trim: true }),
            list_area,
        );
        return;
    }
    let height = list_area.height.max(1) as usize;
    let offset = app.playlist_sel.saturating_sub(height.saturating_sub(1));
    app.hits.sidebar = list_area;
    app.hits.sidebar_offset = offset;
    let mut lines = Vec::new();
    for (i, playlist) in app.playlists.iter().enumerate().skip(offset).take(height) {
        let selected = i == app.playlist_sel;
        let style = if selected && app.focus == Focus::Sidebar {
            Style::default()
                .bg(theme.selected_item)
                .fg(theme.foreground)
                .add_modifier(Modifier::BOLD)
        } else if selected {
            Style::default()
                .bg(theme.selected_item)
                .fg(theme.foreground)
        } else {
            Style::default().fg(theme.secondary)
        };
        let marker = if selected { "▸" } else { " " };
        let width = list_area.width.saturating_sub(3) as usize;
        lines.push(Line::from(Span::styled(
            format!("{marker} {}", truncate(&playlist.title, width)),
            style,
        )));
    }
    f.render_widget(Paragraph::new(lines), list_area);
}

fn draw_lyrics(f: &mut Frame, app: &mut App, area: Rect, theme: &Theme) {
    f.render_widget(
        Block::default().style(Style::default().bg(theme.background)),
        area,
    );
    let border = Rect {
        x: area.x,
        y: area.y,
        width: 1,
        height: area.height,
    };
    f.render_widget(
        Block::default().style(Style::default().fg(theme.border)),
        border,
    );
    let inner = Rect {
        x: area.x + 1,
        y: area.y,
        width: area.width.saturating_sub(1),
        height: area.height,
    };
    app.hits.lyrics = inner;
    app.hits.lys_height = inner.height.saturating_sub(2);
    let title = app
        .current
        .as_ref()
        .map(|t| t.title.clone())
        .unwrap_or_else(|| "Lyrics".into());
    f.render_widget(
        Paragraph::new(Span::styled(
            format!(
                " {}",
                truncate(&title, inner.width.saturating_sub(2) as usize)
            ),
            Style::default()
                .fg(theme.foreground)
                .add_modifier(Modifier::BOLD),
        )),
        Rect {
            x: inner.x,
            y: inner.y,
            width: inner.width,
            height: 1,
        },
    );
    let sub = if app.lyrics_pending {
        " Fetching lyrics…".to_string()
    } else if let Some(err) = &app.lyrics_error {
        format!(" {}", truncate(err, inner.width.saturating_sub(2) as usize))
    } else if app.lyrics.is_empty() {
        " No synced lyrics found".to_string()
    } else {
        format!(" {}", app.lyrics_source)
    };
    f.render_widget(
        Paragraph::new(Span::styled(sub, Style::default().fg(theme.muted))),
        Rect {
            x: inner.x,
            y: inner.y + 1,
            width: inner.width,
            height: 1,
        },
    );
    let list_area = Rect {
        x: inner.x,
        y: inner.y + 2,
        width: inner.width,
        height: inner.height.saturating_sub(2),
    };
    if list_area.height == 0 {
        return;
    }
    let current_index = lyrics::current_line(&app.lyrics, app.position);
    let height = list_area.height as usize;
    let offset = if app.lyrics_follow {
        current_index
            .map(|i| i.saturating_sub(height / 2))
            .unwrap_or(0)
            .min(app.lyrics.len().saturating_sub(height))
    } else {
        app.lyrics_scroll.min(app.lyrics.len().saturating_sub(1))
    };
    if app.lyrics_follow {
        app.lyrics_scroll = offset;
    }
    let mut lines = Vec::new();
    for (i, line) in app.lyrics.iter().enumerate().skip(offset).take(height) {
        let is_current = current_index == Some(i);
        let style = if is_current {
            Style::default()
                .fg(theme.lyrics_current)
                .add_modifier(Modifier::BOLD)
        } else if current_index.map(|c| i < c).unwrap_or(false) {
            Style::default().fg(theme.lyrics_played)
        } else {
            Style::default().fg(theme.lyrics_upcoming)
        };
        lines.push(Line::from(Span::styled(
            format!(
                " {}",
                truncate(&line.text, list_area.width.saturating_sub(2) as usize)
            ),
            style,
        )));
    }
    if lines.is_empty() {
        let hint = if app.current.is_some() {
            " Lyrics appear here when available."
        } else {
            " No track playing"
        };
        lines.push(Line::from(Span::styled(
            hint,
            Style::default().fg(theme.muted),
        )));
    }
    f.render_widget(Paragraph::new(lines), list_area);
}

fn draw_main(f: &mut Frame, app: &mut App, area: Rect, theme: &Theme) {
    if app.pages.is_empty() {
        f.render_widget(
            Paragraph::new("Loading…").alignment(Alignment::Center),
            area,
        );
        return;
    }
    let idx = app.page_idx;
    let is_search = app.pages[idx].kind == PageKind::Search;
    let header_h = if is_search { 3 } else { 2 };
    let parts = Layout::vertical([Constraint::Length(header_h), Constraint::Min(1)]).split(area);
    let header_area = parts[0];
    let content_area = parts[1];

    let (title, subtitle, loading, error, description, page_kind) = {
        let page = &app.pages[idx];
        (
            page.title.clone(),
            page.subtitle.clone(),
            page.loading,
            page.error.clone(),
            page.description.clone(),
            page.kind,
        )
    };
    f.render_widget(
        Paragraph::new(Span::styled(
            truncate(&title, header_area.width as usize),
            Style::default()
                .fg(theme.foreground)
                .add_modifier(Modifier::BOLD),
        )),
        Rect {
            x: header_area.x,
            y: header_area.y,
            width: header_area.width,
            height: 1,
        },
    );
    if is_search {
        draw_search_input(f, app, header_area, theme);
    } else {
        let mut sub = subtitle.clone();
        if !description.is_empty() {
            sub = format!("{} • {}", sub, description);
        }
        if !app.pages[idx].filter.is_empty() {
            sub = format!("{} • filter: {}", sub, app.pages[idx].filter);
        }
        f.render_widget(
            Paragraph::new(Span::styled(
                truncate(&sub, header_area.width as usize),
                Style::default().fg(theme.muted),
            )),
            Rect {
                x: header_area.x,
                y: header_area.y + 1,
                width: header_area.width,
                height: 1,
            },
        );
    }

    if page_kind == PageKind::Help {
        draw_help(f, app, content_area, theme);
        return;
    }
    if loading && app.pages[idx].items.is_empty() {
        f.render_widget(
            Paragraph::new(" Loading…").style(Style::default().fg(theme.muted)),
            content_area,
        );
        return;
    }
    if let Some(err) = error.filter(|_| app.pages[idx].items.is_empty()) {
        f.render_widget(
            Paragraph::new(format!(" {err}"))
                .style(Style::default().fg(theme.error))
                .wrap(Wrap { trim: true }),
            content_area,
        );
        return;
    }
    if app.pages[idx].items.is_empty() {
        f.render_widget(
            Paragraph::new(" Nothing here yet.").style(Style::default().fg(theme.muted)),
            content_area,
        );
        return;
    }

    let track_page = app.pages[idx].track_page();
    if track_page {
        draw_track_table(f, app, content_area, theme);
    } else {
        draw_item_list(f, app, content_area, theme);
    }
}

fn draw_search_input(f: &mut Frame, app: &mut App, area: Rect, theme: &Theme) {
    let (query, filter_idx, editing) = {
        let page = &app.pages[app.page_idx];
        (page.query.clone(), page.search_filter, page.search_editing)
    };
    let input_rect = Rect {
        x: area.x,
        y: area.y + 1,
        width: area.width,
        height: 1,
    };
    app.hits.search_input = input_rect;
    let prefix = " Search: ";
    let style = if editing {
        Style::default().fg(theme.foreground)
    } else {
        Style::default().fg(theme.secondary)
    };
    f.render_widget(
        Paragraph::new(vec![Line::from(vec![
            Span::styled(prefix, Style::default().fg(theme.accent)),
            Span::styled(query.clone(), style),
            Span::styled(
                if editing { "█" } else { "" },
                Style::default().fg(theme.accent),
            ),
        ])]),
        input_rect,
    );
    if editing {
        let x = input_rect
            .x
            .saturating_add(prefix.chars().count() as u16)
            .saturating_add(query.chars().count() as u16)
            .min(input_rect.x + input_rect.width.saturating_sub(1));
        f.set_cursor_position((x, input_rect.y));
    }
    let tabs_rect = Rect {
        x: area.x,
        y: area.y + 2,
        width: area.width,
        height: 1,
    };
    let mut spans = vec![Span::styled(" ", Style::default())];
    for (i, filter) in SearchFilter::all().iter().enumerate() {
        let active = i == filter_idx;
        let style = if active {
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
        } else {
            Style::default().fg(theme.muted)
        };
        spans.push(Span::styled(format!(" {} ", filter.label()), style));
    }
    spans.push(Span::styled(
        "  tab switches filter",
        Style::default().fg(theme.border),
    ));
    f.render_widget(Paragraph::new(Line::from(spans)), tabs_rect);
}

fn draw_track_table(f: &mut Frame, app: &mut App, area: Rect, theme: &Theme) {
    let idx = app.page_idx;
    let height = area.height.saturating_sub(1) as usize;
    {
        let page = &mut app.pages[idx];
        page.ensure_visible(height);
    }
    let page = &app.pages[idx];
    let visible = page.visible();
    let start = page.offset.min(visible.len());
    let rows_area = Rect {
        x: area.x,
        y: area.y + 1,
        width: area.width,
        height: area.height.saturating_sub(1),
    };
    app.hits.rows = rows_area;
    app.hits.row_offset = start;
    app.hits.row_step = 1;

    let has_album = area.width >= 78;
    let has_artist = area.width >= 60;
    let cols = table_columns(area.width, has_artist, has_album);

    let header_style = Style::default()
        .fg(theme.muted)
        .add_modifier(Modifier::BOLD);
    let header = Line::from(vec![
        cell(" ", cols.0, header_style),
        cell("#", cols.1, header_style),
        cell("Title", cols.2, header_style),
        if has_artist {
            cell("Artist", cols.3, header_style)
        } else {
            Span::raw("")
        },
        if has_album {
            cell("Album", cols.4, header_style)
        } else {
            Span::raw("")
        },
        cell("Duration", cols.5, header_style),
    ]);
    f.render_widget(
        Paragraph::new(header).style(Style::default().bg(theme.surface)),
        Rect {
            x: area.x,
            y: area.y,
            width: area.width,
            height: 1,
        },
    );

    let mut lines = Vec::new();
    for (row, &item_index) in visible.iter().enumerate().skip(start).take(height) {
        let item = &page.items[item_index];
        let Some(track) = &item.track else { continue };
        let selected = row == page.sel;
        let is_playing = app
            .current
            .as_ref()
            .map(|t| t.video_id == track.video_id)
            .unwrap_or(false);
        let bg = if selected {
            theme.selected_item
        } else {
            theme.background
        };
        let title_style = if is_playing {
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD)
        } else if selected {
            Style::default()
                .fg(theme.foreground)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(theme.foreground)
        };
        let dim = Style::default().fg(theme.secondary);
        let mark = if let Some(id) = &item.video_id {
            if app.marks.contains(id) {
                Span::styled("✓", Style::default().fg(theme.accent))
            } else {
                Span::raw(" ")
            }
        } else {
            Span::raw(" ")
        };
        let playing_prefix = if is_playing { "▶ " } else { "" };
        let autoplay_suffix = if item.autoplay { " ↻" } else { "" };
        let title_text = format!("{}{}{}", playing_prefix, track.title, autoplay_suffix);
        let mut spans = vec![
            mark,
            cell(&format!("{}", row + 1), cols.1, dim),
            cell(&title_text, cols.2, title_style),
        ];
        if has_artist {
            spans.push(cell(track.artist_name(), cols.3, dim));
        }
        if has_album {
            spans.push(cell(track.album.as_deref().unwrap_or(""), cols.4, dim));
        }
        spans.push(cell_right(&track.duration_text(), cols.5, dim));
        lines.push(Line::from(spans).style(Style::default().bg(bg)));
    }
    f.render_widget(Paragraph::new(lines), rows_area);
}

fn draw_item_list(f: &mut Frame, app: &mut App, area: Rect, theme: &Theme) {
    let idx = app.page_idx;
    let height = area.height as usize;
    {
        let page = &mut app.pages[idx];
        page.ensure_visible(height);
    }
    let page = &app.pages[idx];
    let visible = page.visible();
    let start = page.offset.min(visible.len());
    app.hits.rows = area;
    app.hits.row_offset = start;
    app.hits.row_step = 1;
    let mut lines = Vec::new();
    for (row, &item_index) in visible.iter().enumerate().skip(start).take(height) {
        let item = &page.items[item_index];
        let selected = row == page.sel;
        let bg = if selected {
            theme.selected_item
        } else {
            theme.background
        };
        let is_playing = item
            .track
            .as_ref()
            .map(|t| {
                app.current
                    .as_ref()
                    .map(|c| c.video_id == t.video_id)
                    .unwrap_or(false)
            })
            .unwrap_or(false);
        let icon = match item.kind {
            Some(ItemKind::Album) => "◉",
            Some(ItemKind::Artist) => "◈",
            Some(ItemKind::Playlist) => "≡",
            Some(ItemKind::Video) => "▷",
            Some(ItemKind::Song) | None => "♪",
        };
        let style = if is_playing {
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD)
        } else if selected {
            Style::default()
                .fg(theme.foreground)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(theme.foreground)
        };
        let mut suffix = String::new();
        if let Some(section) = &item.section {
            suffix.push_str(section);
            suffix.push_str(" • ");
        }
        suffix.push_str(&item.subtitle);
        let duration = item
            .duration
            .map(|d| crate::model::format_duration(d as f64))
            .unwrap_or_default();
        let right_width = 8usize;
        let left_width = area.width.saturating_sub(right_width as u16) as usize;
        let prefix = format!("{icon} ");
        let text_width = left_width.saturating_sub(prefix.len());
        let mut spans = vec![
            Span::styled(prefix, Style::default().fg(theme.muted)),
            Span::styled(truncate(&item.title, text_width), style),
        ];
        if !suffix.is_empty() {
            let used = unicode_len(&item.title).min(text_width) + 3;
            let remaining = left_width.saturating_sub(used);
            if remaining > 8 {
                spans.push(Span::styled(
                    format!(" — {}", truncate(&suffix, remaining - 2)),
                    Style::default().fg(theme.muted),
                ));
            }
        }
        spans.push(Span::styled(
            format!("{:>width$}", duration, width = right_width),
            Style::default().fg(theme.muted),
        ));
        lines.push(Line::from(spans).style(Style::default().bg(bg)));
    }
    f.render_widget(Paragraph::new(lines), area);
}

fn draw_help(f: &mut Frame, app: &mut App, area: Rect, theme: &Theme) {
    let mut rows: Vec<(String, String, String)> = Vec::new();
    for action in ALL_ACTIONS {
        let keys = app.keymap.display_keys(*action);
        if keys.is_empty() {
            continue;
        }
        rows.push((
            action_label(*action).to_string(),
            keys,
            crate::keymap::action_category(*action).to_string(),
        ));
    }
    rows.sort_by(|a, b| a.2.cmp(&b.2).then(a.0.cmp(&b.0)));
    let height = area.height as usize;
    let offset = app.pages[app.page_idx]
        .offset
        .min(rows.len().saturating_sub(1));
    app.hits.rows = area;
    app.hits.row_offset = offset;
    app.hits.row_step = 1;
    let mut lines = Vec::new();
    let mut category = String::new();
    for (label, keys, cat) in rows.iter().skip(offset).take(height) {
        if *cat != category {
            category = cat.clone();
            lines.push(Line::from(Span::styled(
                format!(" {cat}"),
                Style::default()
                    .fg(theme.accent)
                    .add_modifier(Modifier::BOLD),
            )));
        }
        let key_style = Style::default().fg(theme.warning);
        lines.push(Line::from(vec![
            Span::styled(
                format!("  {}", pad(label, 26)),
                Style::default().fg(theme.foreground),
            ),
            Span::styled(pad(&keys, 22), key_style),
        ]));
    }
    lines.push(Line::from(Span::styled(
        "  ? close help • / filter • q quit",
        Style::default().fg(theme.muted),
    )));
    f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), area);
}

fn draw_selection_info(f: &mut Frame, app: &App, area: Rect, theme: &Theme) {
    if area.height == 0 {
        return;
    }
    let text = if let Some(page) = app.pages.get(app.page_idx) {
        if let Some(item) = page.selected_item() {
            let mut text = item.title.clone();
            if !item.subtitle.is_empty() {
                text.push_str(" — ");
                text.push_str(&item.subtitle);
            }
            text
        } else {
            String::new()
        }
    } else {
        String::new()
    };
    f.render_widget(
        Paragraph::new(Span::styled(
            format!(
                " {}",
                truncate(&text, area.width.saturating_sub(2) as usize)
            ),
            Style::default().fg(theme.muted),
        )),
        area,
    );
}

fn draw_playback_bar(f: &mut Frame, app: &mut App, area: Rect, theme: &Theme) {
    f.render_widget(
        Block::default().style(Style::default().bg(theme.playback_bar_bg)),
        area,
    );
    let top_border = Rect {
        x: area.x,
        y: area.y,
        width: area.width,
        height: 1,
    };
    f.render_widget(
        Block::default().style(Style::default().fg(theme.border)),
        top_border,
    );
    let inner = Rect {
        x: area.x + 1,
        y: area.y + 1,
        width: area.width.saturating_sub(2),
        height: area.height.saturating_sub(1),
    };
    let art_w = if app.show_album_art && app.art.is_some() && inner.width > 50 {
        9
    } else {
        0
    };
    let (art_area, rest) = if art_w > 0 {
        let chunks =
            Layout::horizontal([Constraint::Length(art_w), Constraint::Min(10)]).split(inner);
        (Some(chunks[0]), chunks[1])
    } else {
        (None, inner)
    };
    if let Some(art_area) = art_area {
        if let Some(art) = &app.art {
            let mut lines = Vec::new();
            for row in art.cells.iter().take(art_area.height as usize) {
                let mut spans = Vec::new();
                for (top, bottom) in row {
                    spans.push(Span::styled("▀", Style::default().fg(*top).bg(*bottom)));
                }
                lines.push(Line::from(spans));
            }
            f.render_widget(Paragraph::new(lines), art_area);
        }
    }
    let lines = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .split(rest);
    let info_area = lines[0];
    let progress_area = lines[1];
    let status_area = lines[2];

    // Info line: state icon + title / artist / album, controls on the right.
    let controls_w = 30.min(info_area.width / 2);
    let info_split =
        Layout::horizontal([Constraint::Min(10), Constraint::Length(controls_w)]).split(info_area);
    let mut info = Vec::new();
    let (state_icon, state_style) = if app.loaded && !app.paused {
        (
            "▶",
            Style::default()
                .fg(theme.primary)
                .add_modifier(Modifier::BOLD),
        )
    } else if app.paused {
        ("⏸", Style::default().fg(theme.warning))
    } else {
        ("■", Style::default().fg(theme.muted))
    };
    info.push(Span::styled(format!(" {state_icon} "), state_style));
    if let Some(track) = &app.current {
        info.push(Span::styled(
            truncate(&track.title, info_split[0].width.saturating_sub(6) as usize),
            Style::default()
                .fg(theme.foreground)
                .add_modifier(Modifier::BOLD),
        ));
        let mut rest_text = String::new();
        if !track.artist_name().is_empty() {
            rest_text.push_str(" — ");
            rest_text.push_str(track.artist_name());
        }
        if let Some(album) = &track.album {
            rest_text.push_str(" — ");
            rest_text.push_str(album);
        }
        if !rest_text.is_empty() {
            let room = (info_split[0].width as usize)
                .saturating_sub(6)
                .saturating_sub(unicode_len(&track.title));
            if room > 4 {
                info.push(Span::styled(
                    truncate(&rest_text, room),
                    Style::default().fg(theme.muted),
                ));
            }
        }
    } else {
        info.push(Span::styled(
            "No track playing",
            Style::default().fg(theme.muted),
        ));
    }
    f.render_widget(Paragraph::new(Line::from(info)), info_split[0]);

    let ctrl = Layout::horizontal([
        Constraint::Length(3),
        Constraint::Length(8),
        Constraint::Length(3),
        Constraint::Length(11),
    ])
    .split(info_split[1]);
    app.hits.shuffle = ctrl[0];
    app.hits.repeat = ctrl[1];
    app.hits.heart = ctrl[2];
    app.hits.volume = ctrl[3];
    let shuffle_style = if app.queue.shuffle {
        Style::default()
            .fg(theme.accent)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(theme.muted)
    };
    f.render_widget(
        Paragraph::new(Span::styled("🔀", shuffle_style)).alignment(Alignment::Center),
        ctrl[0],
    );
    let repeat_style = if app.queue.repeat == crate::queue::RepeatMode::Off {
        Style::default().fg(theme.muted)
    } else {
        Style::default().fg(theme.accent)
    };
    let repeat_text = match app.queue.repeat {
        crate::queue::RepeatMode::Off => "🔁 off",
        crate::queue::RepeatMode::All => "🔁 all",
        crate::queue::RepeatMode::One => "🔁 one",
    };
    f.render_widget(
        Paragraph::new(Span::styled(repeat_text, repeat_style)),
        ctrl[1],
    );
    let heart_style = if app.rating.as_deref() == Some("LIKE") {
        Style::default().fg(theme.primary)
    } else {
        Style::default().fg(theme.muted)
    };
    f.render_widget(
        Paragraph::new(Span::styled("♥", heart_style)).alignment(Alignment::Center),
        ctrl[2],
    );
    f.render_widget(
        Paragraph::new(Span::styled(
            format!("🔊 {:>3}%", app.volume),
            Style::default().fg(theme.secondary),
        )),
        ctrl[3],
    );

    // Progress line.
    let prog = Layout::horizontal([
        Constraint::Length(6),
        Constraint::Min(5),
        Constraint::Length(6),
    ])
    .split(progress_area);
    f.render_widget(
        Paragraph::new(Span::styled(
            format!("{:>5}", crate::model::format_duration(app.position)),
            Style::default().fg(theme.secondary),
        )),
        prog[0],
    );
    app.hits.progress = prog[1];
    let ratio = if app.duration > 0.0 {
        (app.position / app.duration).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let width = prog[1].width as usize;
    let filled = (ratio * width as f64).round() as usize;
    let bar = format!(
        "{}{}",
        "━".repeat(filled.min(width)),
        "─".repeat(width.saturating_sub(filled))
    );
    let bar_line = Line::from(vec![
        Span::styled(
            bar.chars().take(filled).collect::<String>(),
            Style::default().fg(theme.progress_filled),
        ),
        Span::styled(
            bar.chars().skip(filled).collect::<String>(),
            Style::default().fg(theme.progress_empty),
        ),
    ]);
    f.render_widget(Paragraph::new(bar_line), prog[1]);
    f.render_widget(
        Paragraph::new(Span::styled(
            crate::model::format_duration(app.duration),
            Style::default().fg(theme.secondary),
        ))
        .alignment(Alignment::Right),
        prog[2],
    );

    // Status / toast line.
    let (status_text, status_style) = if let Some((message, until)) = &app.toast {
        let _ = until;
        (
            message.clone(),
            Style::default()
                .fg(theme.warning)
                .add_modifier(Modifier::BOLD),
        )
    } else if let Some(message) = &app.status_message {
        (message.clone(), Style::default().fg(theme.muted))
    } else if app.loading {
        ("Loading…".to_string(), Style::default().fg(theme.muted))
    } else {
        (String::new(), Style::default().fg(theme.muted))
    };
    let status_split =
        Layout::horizontal([Constraint::Min(10), Constraint::Length(28)]).split(status_area);
    f.render_widget(
        Paragraph::new(Span::styled(
            format!(
                " {}",
                truncate(
                    &status_text,
                    status_split[0].width.saturating_sub(2) as usize
                )
            ),
            status_style,
        )),
        status_split[0],
    );
    let queue_info = format!("Queue {} • {} ", app.queue.len(), theme_name(&app.theme));
    f.render_widget(
        Paragraph::new(Span::styled(queue_info, Style::default().fg(theme.muted)))
            .alignment(Alignment::Right),
        status_split[1],
    );
}

fn theme_name(theme: &Theme) -> &'static str {
    theme.name
}

fn draw_footer(f: &mut Frame, app: &App, area: Rect, theme: &Theme) {
    let hints = match app.focus {
        Focus::SearchInput => "type query  enter search  tab filter  esc cancel",
        Focus::FilterInput => "type to filter  enter apply  esc cancel",
        Focus::Sidebar => "j/k select  enter open  ctrl+w l content  ? help",
        Focus::Lyrics => "j/k scroll  ctrl+f/b page  g g/G top/bottom  g L close",
        Focus::Main => match app.pages.get(app.page_idx).map(|p| p.kind) {
            Some(PageKind::Queue) => {
                "enter play  J/K move  delete remove  / filter  ctrl+r repeat  ctrl+s shuffle"
            }
            Some(PageKind::Search) => "enter play/open  tab filter  / edit query  j/k move  ? help",
            Some(PageKind::Help) => "j/k scroll  ? close  q quit",
            _ => "space play  n/p track  / filter  X next  Z queue  a actions  ? help  q quit",
        },
    };
    let pending = if !app.pending_keys.is_empty() {
        let keys: Vec<String> = app.pending_keys.iter().map(|k| k.format()).collect();
        format!(" [{}]…", keys.join(" "))
    } else if app.count > 0 {
        format!(" [{}]", app.count)
    } else {
        String::new()
    };
    let marks = if app.marks.is_empty() {
        String::new()
    } else {
        format!("  ✓ {} marked  A add to playlist", app.marks.len())
    };
    let text = format!("{hints}{pending}{marks}");
    f.render_widget(
        Paragraph::new(Span::styled(
            format!(
                " {}",
                truncate(&text, area.width.saturating_sub(2) as usize)
            ),
            Style::default().fg(theme.muted).bg(theme.surface),
        )),
        area,
    );
}

fn draw_popup(f: &mut Frame, app: &mut App, area: Rect, theme: &Theme) {
    let Some(popup) = &app.popup else {
        return;
    };
    let entries: Vec<(String, String)> = match popup.kind {
        PopupKind::Actions => crate::app::ACTIONS
            .iter()
            .map(|(label, desc)| (label.to_string(), desc.to_string()))
            .collect(),
        PopupKind::Playlists => app
            .playlists
            .iter()
            .map(|p| (p.title.clone(), p.subtitle()))
            .collect(),
    };
    let width = 66.min(area.width.saturating_sub(4));
    let height = (entries.len() as u16 + 4).min(area.height.saturating_sub(2));
    let rect = Rect {
        x: area.x + (area.width.saturating_sub(width)) / 2,
        y: area.y + (area.height.saturating_sub(height)) / 2,
        width,
        height,
    };
    app.hits.popup = rect;
    f.render_widget(Clear, rect);
    let title = match popup.kind {
        PopupKind::Actions => " Track actions ",
        PopupKind::Playlists => " Add to playlist ",
    };
    f.render_widget(
        Block::default()
            .borders(Borders::ALL)
            .title(title)
            .border_style(Style::default().fg(theme.accent))
            .style(Style::default().bg(theme.surface).fg(theme.foreground)),
        rect,
    );
    let inner = Rect {
        x: rect.x + 2,
        y: rect.y + 1,
        width: rect.width.saturating_sub(4),
        height: rect.height.saturating_sub(2),
    };
    let mut lines = Vec::new();
    for (i, (label, _desc)) in entries.iter().enumerate() {
        let selected = i == app.popup.as_ref().map(|p| p.sel).unwrap_or(0);
        let style = if selected {
            Style::default()
                .bg(theme.selected_item)
                .fg(theme.foreground)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(theme.foreground)
        };
        let width = inner.width.saturating_sub(2) as usize;
        lines.push(Line::from(Span::styled(
            format!(
                " {} {}",
                if selected { "▸" } else { " " },
                truncate(label, width)
            ),
            style,
        )));
    }
    if let Some((_, desc)) = entries.get(popup.sel) {
        if !desc.is_empty() {
            let width = inner.width.saturating_sub(2) as usize;
            lines.push(Line::from(Span::styled(
                format!("   {}", truncate(desc, width)),
                Style::default().fg(theme.muted),
            )));
        }
    }
    lines.push(Line::from(Span::styled(
        " enter select • esc close",
        Style::default().fg(theme.muted),
    )));
    f.render_widget(Paragraph::new(lines), inner);
}

// ── Small layout helpers ───────────────────────────────────────────────

fn table_columns(width: u16, has_artist: bool, has_album: bool) -> (u16, u16, u16, u16, u16, u16) {
    let mark = 1;
    let index = 4;
    let duration = 9;
    let mut remaining = width.saturating_sub(mark + index + duration);
    let artist = if has_artist {
        (remaining / 5).max(8)
    } else {
        0
    };
    remaining = remaining.saturating_sub(artist);
    let album = if has_album { (remaining / 4).max(8) } else { 0 };
    remaining = remaining.saturating_sub(album);
    let title = remaining.max(8);
    (mark, index, title, artist, album, duration)
}

fn cell(text: &str, width: u16, style: Style) -> Span<'static> {
    let width = width as usize;
    // Keep one blank cell between adjacent columns; a clipped value then
    // never runs straight into the next column.
    let clipped = clip(text, width.saturating_sub(1));
    let used = unicode_len(&clipped);
    Span::styled(
        format!("{clipped}{}", " ".repeat(width.saturating_sub(used))),
        style,
    )
}

fn cell_right(text: &str, width: u16, style: Style) -> Span<'static> {
    let width = width as usize;
    let clipped = clip(text, width);
    let used = unicode_len(&clipped);
    Span::styled(
        format!("{}{}", " ".repeat(width.saturating_sub(used)), clipped),
        style,
    )
}

fn unicode_len(text: &str) -> usize {
    use unicode_width::UnicodeWidthStr;
    text.width()
}

fn pad(text: &str, width: usize) -> String {
    let clipped = clip(text, width);
    let used = unicode_len(&clipped);
    format!("{clipped}{}", " ".repeat(width.saturating_sub(used)))
}

#[allow(dead_code)]
fn _theme_names() -> &'static [&'static str] {
    THEME_NAMES
}

#[allow(dead_code)]
fn _unused_track(_t: &Track) {}
