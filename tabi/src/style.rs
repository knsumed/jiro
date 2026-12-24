//! A node's computed style: what [`crate::css`] decides and
//! [`crate::layout`] uses. Lengths are resolved to pixels where they can be;
//! percentages and `auto` stay until layout knows the containing width.
//!
//! tabi 1 draws every page in arcane's monospace font (8x16 cells): `font_size`
//! picks the scale (1 below 24 px, 2 from 24 px up, as for `h1`), `bold` is
//! drawn twice one pixel apart.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Display {
    Block,
    Inline,
    InlineBlock,
    ListItem,
    Table,
    TableRow,
    TableCell,
    None,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Length {
    Auto,
    Px(i32),
    /// Hundredths of a percent: 5000 is 50 %.
    Percent(i32),
}

impl Length {
    /// Pixels inside a box `of` pixels wide; `auto` gives `auto_px`.
    pub fn resolve(self, of: i32, auto_px: i32) -> i32 {
        match self {
            Length::Auto => auto_px,
            Length::Px(p) => p,
            Length::Percent(h) => (of as i64 * h as i64 / 10000) as i32,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align {
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WhiteSpace {
    Normal,
    /// pre, pre-wrap: spaces and line breaks kept.
    Pre,
    NoWrap,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListStyle {
    Disc,
    Circle,
    Square,
    Decimal,
    None,
}

/// Sides in CSS order: top, right, bottom, left.
pub const TOP: usize = 0;
pub const RIGHT: usize = 1;
pub const BOTTOM: usize = 2;
pub const LEFT: usize = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Style {
    pub display: Display,
    /// Text colour, 0xRRGGBB.
    pub color: u32,
    /// None: transparent.
    pub background: Option<u32>,
    /// Pixels; inherited.
    pub font_size: i32,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
    pub text_align: Align,
    pub white_space: WhiteSpace,
    pub margin: [Length; 4],
    pub padding: [i32; 4],
    /// 0 when the border style is none or hidden.
    pub border_width: [i32; 4],
    pub border_color: [u32; 4],
    pub width: Length,
    pub max_width: Length,
    pub min_width: Length,
    pub height: Length,
    pub list_style: ListStyle,
    /// visibility: hidden (the box takes room but draws nothing).
    pub hidden: bool,
}

impl Style {
    /// The initial values, for the root before any rule (black on white,
    /// 16 px, display inline as in CSS).
    pub const INITIAL: Style = Style {
        display: Display::Inline,
        color: 0x000000,
        background: None,
        font_size: 16,
        bold: false,
        italic: false,
        underline: false,
        strike: false,
        text_align: Align::Left,
        white_space: WhiteSpace::Normal,
        margin: [Length::Px(0); 4],
        padding: [0; 4],
        border_width: [0; 4],
        border_color: [0; 4],
        width: Length::Auto,
        max_width: Length::Auto,
        min_width: Length::Auto,
        height: Length::Auto,
        list_style: ListStyle::Disc,
        hidden: false,
    };

    /// The style a child starts from: inherited properties kept, the
    /// others back to their initial values.
    pub fn inherit(&self) -> Style {
        Style {
            color: self.color,
            font_size: self.font_size,
            bold: self.bold,
            italic: self.italic,
            text_align: self.text_align,
            white_space: self.white_space,
            list_style: self.list_style,
            hidden: self.hidden,
            ..Style::INITIAL
        }
    }

    /// 1 for normal text, 2 for big headings.
    pub fn scale(&self) -> i32 {
        if self.font_size >= 24 { 2 } else { 1 }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inheritance_keeps_text_properties_only() {
        let mut p = Style::INITIAL;
        p.color = 0x112233;
        p.bold = true;
        p.background = Some(0xffffff);
        p.padding = [4; 4];
        let c = p.inherit();
        assert_eq!(c.color, 0x112233);
        assert!(c.bold);
        assert_eq!(c.background, None);
        assert_eq!(c.padding, [0; 4]);
    }

    #[test]
    fn lengths() {
        assert_eq!(Length::Percent(5000).resolve(640, 0), 320);
        assert_eq!(Length::Auto.resolve(640, 7), 7);
        assert_eq!(Length::Px(12).resolve(640, 0), 12);
    }
}
