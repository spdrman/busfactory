use busfactory_core::workflow::timeline::{Segment, Timeline};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

use crate::Theme;

pub fn bar(_seg: &Segment, _wall_ms: u64, _width: u16) -> (u16, u16) {
    (0, 0)
}

pub fn draw(_buf: &mut Buffer, _area: Rect, _tl: &Timeline, _th: &Theme) {}
