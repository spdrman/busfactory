use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

use super::tabs::Tabs;
use crate::theme::Theme;

pub fn render(tabs: &Tabs, area: Rect, buf: &mut Buffer, theme: &Theme, now_ms: u64) {
    let _ = (tabs, area, buf, theme, now_ms);
    todo!()
}
