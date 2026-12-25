//! Owned display data used by COSMIC. No parsing or history lives here.
use bitflags::bitflags;
use std::{
    ops::{Index, IndexMut},
    sync::Arc,
};
use vte::ansi::{Color, NamedColor, Rgb};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Default)]
pub struct Line(pub i32);
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Default)]
pub struct Column(pub usize);
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Default)]
pub struct Point<L = Line> {
    pub line: L,
    pub column: Column,
}
impl<L> Point<L> {
    pub fn new(line: L, column: Column) -> Self {
        Self { line, column }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Side {
    Left,
    Right,
}

#[derive(Clone, Copy, Debug)]
pub enum Scroll {
    Delta(i32),
    PageUp,
    PageDown,
    Top,
    Bottom,
}

bitflags! {
    #[derive(Debug,Clone,Copy,Default,PartialEq,Eq,Hash)]
    pub struct Flags:u16 {
        const BOLD=1;
        const ITALIC=1<<1;
        const DIM=1<<2;
        const INVERSE=1<<4;
        const HIDDEN=1<<5;
        const STRIKEOUT=1<<6;
        const WRAPLINE=1<<7;
        const UNDERLINE=1<<8;
        const DOUBLE_UNDERLINE=1<<9;
        const UNDERCURL=1<<10;
        const DOTTED_UNDERLINE=1<<11;
        const DASHED_UNDERLINE=1<<12;
        const WIDE_CHAR=1<<13;
        const WIDE_CHAR_SPACER=1<<14;
        const LEADING_WIDE_CHAR_SPACER=1<<15;
    }
    pub struct TermMode:u16 {
        const APP_CURSOR=1;
        const MOUSE_REPORT_CLICK=1<<1;
        const MOUSE_DRAG=1<<2;
        const MOUSE_MOTION=1<<3;
        const MOUSE_MODE=Self::MOUSE_REPORT_CLICK.bits()|Self::MOUSE_DRAG.bits()|Self::MOUSE_MOTION.bits();
        const FOCUS_IN_OUT=1<<4;
        const UTF8_MOUSE=1<<5;
        const SGR_MOUSE=1<<6;
        const BRACKETED_PASTE=1<<7;
        const ALT_SCREEN=1<<8;
    }
}

pub const COLOR_COUNT: usize = 269;
#[derive(Clone, Copy)]
pub struct Colors([Option<Rgb>; COLOR_COUNT]);
impl Default for Colors {
    fn default() -> Self {
        Self([None; COLOR_COUNT])
    }
}
impl Index<usize> for Colors {
    type Output = Option<Rgb>;
    fn index(&self, i: usize) -> &Self::Output {
        &self.0[i]
    }
}
impl IndexMut<usize> for Colors {
    fn index_mut(&mut self, i: usize) -> &mut Self::Output {
        &mut self.0[i]
    }
}
impl Index<NamedColor> for Colors {
    type Output = Option<Rgb>;
    fn index(&self, i: NamedColor) -> &Self::Output {
        &self.0[i as usize]
    }
}
impl IndexMut<NamedColor> for Colors {
    fn index_mut(&mut self, i: NamedColor) -> &mut Self::Output {
        &mut self.0[i as usize]
    }
}

#[derive(Clone, PartialEq)]
pub struct Cell {
    pub c: char,
    pub fg: Color,
    pub bg: Color,
    pub flags: Flags,
    pub underline: Option<Color>,
    pub extra: Option<Box<Extra>>,
}

#[derive(Default, Clone, PartialEq)]
pub struct Extra {
    pub combining: Vec<char>,
    pub link: Option<Arc<str>>,
}

impl Cell {
    pub fn zerowidth(&self) -> Option<&[char]> {
        self.extra.as_ref().map(|e| e.combining.as_slice())
    }
    pub fn hyperlink(&self) -> Option<&str> {
        self.extra.as_ref()?.link.as_deref()
    }
}
impl Default for Cell {
    fn default() -> Self {
        Self {
            c: ' ',
            fg: Color::Named(NamedColor::Foreground),
            bg: Color::Named(NamedColor::Background),
            flags: Flags::empty(),
            underline: None,
            extra: None,
        }
    }
}
