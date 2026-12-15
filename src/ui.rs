use ratatui::crossterm::event::{KeyCode, KeyEvent};
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Line;
use ratatui::widgets::{Block, BorderType, Borders, List, ListItem, ListState};
use ratatui::Frame;

pub fn block(title: &str) -> Block<'static> {
    block_c(title, Color::DarkGray)
}

/// Block with border and title in the module's identity color.
pub fn block_c(title: &str, color: Color) -> Block<'static> {
    Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(color))
        .title_style(Style::default().fg(color).add_modifier(Modifier::BOLD))
        .title(format!(" {title} "))
}

/// Rect centered at pct% of the given area (overlays).
pub fn centered(area: Rect, pct_x: u16, pct_y: u16) -> Rect {
    let w = area.width * pct_x / 100;
    let h = area.height * pct_y / 100;
    Rect::new(
        area.x + (area.width - w) / 2,
        area.y + (area.height - h) / 2,
        w,
        h,
    )
}

/// List row: renderable line (with colored spans), plain text
/// for filtering/copying and an id for the actions.
struct Row {
    line: Line<'static>,
    text: String,
    text_lower: String,
    id: String,
}

/// List with selection (W/S) and filter (/ or F) shared by every module.
pub struct ListView {
    items: Vec<Row>,
    pub state: ListState,
    pub filter: String,
    pub filtering: bool,
    /// Where it was last drawn, to map a click to a row.
    area: Rect,
}

impl ListView {
    pub fn new() -> Self {
        Self {
            items: Vec::new(),
            state: ListState::default(),
            filter: String::new(),
            filtering: false,
            area: Rect::default(),
        }
    }

    pub fn set_items(&mut self, items: Vec<(String, String)>) {
        self.items = items
            .into_iter()
            .map(|(t, id)| {
                let text_lower = t.to_lowercase();
                Row { line: Line::raw(t.clone()), text: t, text_lower, id }
            })
            .collect();
        self.clamp();
    }

    /// Like `set_items`, but each row may set its own color (state: running, error...).
    pub fn set_items_styled(&mut self, items: Vec<(String, String, Option<Color>)>) {
        self.items = items
            .into_iter()
            .map(|(t, id, color)| {
                let line = match color {
                    Some(c) => Line::styled(t.clone(), Style::default().fg(c)),
                    None => Line::raw(t.clone()),
                };
                let text_lower = t.to_lowercase();
                Row { line, text: t, text_lower, id }
            })
            .collect();
        self.clamp();
    }

    /// Rows with multi-colored spans (title/value composition, URLs...).
    pub fn set_items_rich(&mut self, items: Vec<(Line<'static>, String)>) {
        self.items = items
            .into_iter()
            .map(|(line, id)| {
                let text: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
                let text_lower = text.to_lowercase();
                Row { line, text, text_lower, id }
            })
            .collect();
        self.clamp();
    }

    fn visible(&self) -> Vec<&Row> {
        let f = self.filter.to_lowercase();
        self.items
            .iter()
            .filter(|r| f.is_empty() || r.text_lower.contains(&f))
            .collect()
    }

    pub fn selected_id(&self) -> Option<String> {
        let vis = self.visible();
        self.state.selected().and_then(|i| vis.get(i)).map(|r| r.id.clone())
    }

    /// Text copied by `y`: the id if there is one (pid, hash, path...), else the visible line.
    pub fn clip(&self) -> Option<String> {
        let vis = self.visible();
        let row = self.state.selected().and_then(|i| vis.get(i))?;
        let out = if row.id.is_empty() { row.text.trim() } else { &row.id };
        (!out.is_empty()).then(|| out.to_string())
    }

    fn clamp(&mut self) {
        let len = self.visible().len();
        if len == 0 {
            self.state.select(None);
        } else {
            let i = self.state.selected().unwrap_or(0).min(len - 1);
            self.state.select(Some(i));
        }
    }

    /// Returns true if the key was consumed by the list.
    pub fn key(&mut self, key: KeyEvent) -> bool {
        if self.filtering {
            match key.code {
                KeyCode::Esc => {
                    self.filtering = false;
                    self.filter.clear();
                }
                KeyCode::Enter => self.filtering = false,
                KeyCode::Backspace => {
                    self.filter.pop();
                }
                KeyCode::Char(c) => self.filter.push(c),
                _ => {}
            }
            self.clamp();
            return true;
        }
        match key.code {
            KeyCode::Char('w') | KeyCode::Char('W') | KeyCode::Up => {
                let len = self.visible().len();
                if len > 0 {
                    let i = self.state.selected().unwrap_or(0);
                    self.state.select(Some(i.saturating_sub(1)));
                }
                true
            }
            KeyCode::Char('s') | KeyCode::Char('S') | KeyCode::Down => {
                let len = self.visible().len();
                if len > 0 {
                    let i = self.state.selected().unwrap_or(0);
                    self.state.select(Some((i + 1).min(len - 1)));
                }
                true
            }
            KeyCode::Char('/') | KeyCode::Char('f') | KeyCode::Char('F') => {
                self.filtering = true;
                true
            }
            _ => false,
        }
    }

    /// Selects the clicked row; true if it hit one.
    pub fn click(&mut self, x: u16, y: u16) -> bool {
        let a = self.area;
        if x <= a.x || x + 1 >= a.x + a.width {
            return false;
        }
        match row_at(a, self.state.offset(), self.visible().len(), y) {
            Some(i) => {
                self.state.select(Some(i));
                true
            }
            None => false,
        }
    }

    pub fn draw(&mut self, f: &mut Frame, area: Rect, title: &str, color: Color) {
        self.area = area;
        let title = if self.filter.is_empty() && !self.filtering {
            title.to_string()
        } else {
            format!(
                "{title} — {}: {}▏",
                crate::i18n::text("filter", "filtro"),
                self.filter
            )
        };
        let items: Vec<ListItem> = self
            .visible()
            .into_iter()
            .map(|r| ListItem::new(r.line.clone()))
            .collect();
        let list = List::new(items)
            .block(block_c(&title, color))
            .style(Style::default().fg(color))
            .highlight_style(
                Style::default()
                    .bg(crate::theme::p().sel_bg)
                    .add_modifier(Modifier::BOLD),
            )
            .highlight_symbol("▶ ");
        f.render_stateful_widget(list, area, &mut self.state);
    }
}

/// Row index under `y` in a bordered list drawn at `area`, scrolled by `offset`.
fn row_at(area: Rect, offset: usize, len: usize, y: u16) -> Option<usize> {
    if y <= area.y || y + 1 >= area.y + area.height {
        return None;
    }
    let i = offset + (y - area.y - 1) as usize;
    (i < len).then_some(i)
}

#[cfg(test)]
mod tests {
    use ratatui::layout::Rect;

    #[test]
    fn click_to_row() {
        let a = Rect::new(0, 3, 80, 10); // visible rows at y = 4..=11
        assert_eq!(super::row_at(a, 0, 50, 3), None); // top border
        assert_eq!(super::row_at(a, 0, 50, 4), Some(0));
        assert_eq!(super::row_at(a, 0, 50, 11), Some(7));
        assert_eq!(super::row_at(a, 0, 50, 12), None); // bottom border
        assert_eq!(super::row_at(a, 20, 50, 5), Some(21)); // scrolled
        assert_eq!(super::row_at(a, 0, 2, 6), None); // below the last row
    }
}
