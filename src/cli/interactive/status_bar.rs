use ratatui::{
    layout::Rect,
    style::{Color, Style},
    text::{Line, Span},
    widgets::{Paragraph, Wrap},
    Frame,
};
use unicode_width::UnicodeWidthStr;

pub(super) const HEIGHT: u16 = 2;
pub(super) const ACTION: Color = Color::White;
pub(super) const HOTKEY: Color = Color::Indexed(245);

const COLUMN_GAP: &str = "  ";

pub(super) struct StatusItem<'a> {
    top: Vec<Span<'a>>,
    bottom: Option<Span<'a>>,
}

impl<'a> StatusItem<'a> {
    pub(super) fn action(label: &'a str, hotkey: &'a str) -> Self {
        Self::styled_action(
            vec![Span::styled(label, Style::default().fg(ACTION))],
            hotkey,
        )
    }

    pub(super) fn styled_action(top: Vec<Span<'a>>, hotkey: &'a str) -> Self {
        Self {
            top,
            bottom: Some(Span::styled(hotkey, Style::default().fg(HOTKEY))),
        }
    }

    pub(super) fn badge(label: &'a str, color: Color) -> Self {
        Self {
            top: vec![Span::styled(label, Style::default().fg(color))],
            bottom: None,
        }
    }
}

pub(super) fn render_actions(frame: &mut Frame<'_>, area: Rect, items: Vec<StatusItem<'_>>) {
    let [top, bottom] = lines(items);
    frame.render_widget(Paragraph::new(vec![top, bottom]), area);
}

pub(super) fn render_message(frame: &mut Frame<'_>, area: Rect, text: &str, color: Color) {
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(text, Style::default().fg(color))))
            .wrap(Wrap { trim: true }),
        area,
    );
}

fn lines(items: Vec<StatusItem<'_>>) -> [Line<'_>; 2] {
    let mut top = Vec::new();
    let mut bottom = Vec::new();
    let last = items.len().saturating_sub(1);

    for (index, item) in items.into_iter().enumerate() {
        if index > 0 {
            top.push(Span::raw(COLUMN_GAP));
            bottom.push(Span::raw(COLUMN_GAP));
        }

        let top_width: usize = item.top.iter().map(|span| span.content.width()).sum();
        let bottom_width = item
            .bottom
            .as_ref()
            .map(|span| span.content.width())
            .unwrap_or(0);
        let column_width = top_width.max(bottom_width);
        let is_last = index == last;

        top.extend(item.top);
        if !is_last && column_width > top_width {
            top.push(Span::raw(" ".repeat(column_width - top_width)));
        }

        if let Some(hotkey) = item.bottom {
            bottom.push(hotkey);
            if !is_last && column_width > bottom_width {
                bottom.push(Span::raw(" ".repeat(column_width - bottom_width)));
            }
        } else if !is_last && column_width > 0 {
            bottom.push(Span::raw(" ".repeat(column_width)));
        }
    }

    [Line::from(top), Line::from(bottom)]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(line: &Line<'_>) -> String {
        line.spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect()
    }

    #[test]
    fn aligns_badge_actions_and_hotkeys_into_two_rows_with_distinct_colors() {
        let [top, bottom] = lines(vec![
            StatusItem::badge("generic", Color::Indexed(45)),
            StatusItem::action("Launch", "Enter"),
            StatusItem::styled_action(
                vec![
                    Span::styled("Harness: ", Style::default().fg(ACTION)),
                    Span::styled("All", Style::default().fg(Color::Indexed(45))),
                ],
                "ctrl-h",
            ),
            StatusItem::action("Select", "ctrl-space"),
            StatusItem::action("Sessions", "←/→"),
        ]);

        assert_eq!(
            plain(&top),
            "generic  Launch  Harness: All  Select      Sessions"
        );
        assert_eq!(
            plain(&bottom),
            "         Enter   ctrl-h        ctrl-space  ←/→"
        );
        assert_eq!(top.spans[0].style.fg, Some(Color::Indexed(45)));
        assert_eq!(top.spans[2].style.fg, Some(ACTION));
        assert_eq!(bottom.spans[2].style.fg, Some(HOTKEY));
        assert_ne!(ACTION, HOTKEY);
    }
}
