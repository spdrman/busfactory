use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

use crate::view::Overview;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Theme {
    Dark,
    Light,
}

pub struct Palette {
    pub bg: [u8; 3],
    pub fg: [u8; 3],
    pub muted: [u8; 3],
    pub ok: [u8; 3],
    pub warn: [u8; 3],
    pub bad: [u8; 3],
    pub select_bg: [u8; 3],
    pub select_fg: [u8; 3],
    pub border: [u8; 3],
}

impl Theme {
    pub fn palette(self) -> Palette {
        Palette {
            bg: [0; 3],
            fg: [0; 3],
            muted: [0; 3],
            ok: [0; 3],
            warn: [0; 3],
            bad: [0; 3],
            select_bg: [0; 3],
            select_fg: [0; 3],
            border: [0; 3],
        }
    }
}

pub fn contrast(a: [u8; 3], b: [u8; 3]) -> f64 {
    let _ = (a, b);
    1.0
}

pub fn draw(view: &Overview, theme: Theme, width: u16, height: u16, selected: usize) -> Buffer {
    let _ = (view, theme, selected);
    Buffer::empty(Rect::new(0, 0, width, height))
}

pub fn text(buffer: &Buffer) -> String {
    let _ = buffer;
    String::new()
}
