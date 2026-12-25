//! Ghostty owns the parser, screen, scrollback and images. Only a viewport
//! worth of styled cells is copied for COSMIC's text shaping.
use crate::terminal::{EventProxy, Size, TerminalScroll};
use crate::{
    keyboard::{KeyInput, Stroke},
    pty::WindowSize,
    screen::{Cell, Colors, Column, Flags, Line, Point, Side, TermMode},
    terminal::Event,
};
use cosmic::iced::core::{
    Rectangle,
    image::{Handle, Image, Renderer as _},
    keyboard::key::Physical,
    renderer::Renderer as _,
};
use regex::Regex;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::{
    collections::HashMap, ffi::c_void, io, ops::RangeInclusive, ptr::NonNull, sync::OnceLock,
};
use vte::ansi::{Color, CursorShape, Rgb};

type Raw = *mut c_void;
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct GridCell {
    codepoint: u32,
    fg: [u8; 4],
    bg: [u8; 4],
    underline: [u8; 4],
    flags: u16,
    reserved: u16,
    width: u8,
    extras: u8,
}

// Mirrors Placement in ghostty.c. Pixels never escape the locked frame read.
#[repr(C)]
#[derive(Default)]
struct Placement {
    pixels: *const u8,
    len: usize,
    generation: u64,
    id: u32,
    width: u32,
    height: u32,
    channels: u32,
    layer: u32,
    col: i32,
    row: i32,
    dx: u32,
    dy: u32,
    w: u32,
    h: u32,
    sx: u32,
    sy: u32,
    sw: u32,
    sh: u32,
}

unsafe extern "C" {
    fn ct_init() -> bool;
    fn ct_new(ctx: Raw, cols: u16, rows: u16, history: usize) -> Raw;
    fn ct_free(g: Raw);
    fn ct_resize(g: Raw, cols: u16, rows: u16, width: u16, height: u16) -> bool;
    fn ct_write(g: Raw, bytes: *const u8, len: usize);
    fn ct_kitty_keyboard(g: Raw) -> bool;
    fn ct_encode_key(g: Raw, input: *const KeyInput<'_>, buf: *mut u8, len: usize) -> usize;
    fn ct_mode(g: Raw, number: u16) -> bool;
    fn ct_alternate(g: Raw) -> bool;
    fn ct_bar(g: Raw, history: *mut u64, offset: *mut u64);
    fn ct_scroll(g: Raw, row: usize);
    fn ct_clear_history(g: Raw);
    fn ct_colors(g: Raw, colors: *const [u8; 3]);
    fn ct_dirty_rows(g: Raw, dirty: *mut u8, count: usize) -> bool;
    fn ct_clean(g: Raw) -> bool;
    fn ct_frame(g: Raw, x: *mut u16, y: *mut u16, style: *mut u32) -> bool;
    fn ct_next(g: Raw, p: *mut Placement) -> bool;
    fn ct_row(g: Raw, row: u32, cells: *mut GridCell, cols: usize, wrap: *mut bool) -> bool;
    fn ct_uri(g: Raw, row: u32, col: u16, buf: *mut u8, len: usize) -> usize;
    fn ct_graphemes(g: Raw, row: u32, col: u16, buf: *mut u32, len: usize) -> usize;
    fn ct_cursor_color(g: Raw, color: *mut [u8; 3]) -> bool;
}

// All callbacks are synchronous. Rust owns the proxy until ct_free returns.
#[unsafe(no_mangle)]
unsafe extern "C" fn ct_event(ctx: Raw, kind: u32, bytes: *const u8, len: usize) {
    let proxy = unsafe { &*ctx.cast::<EventProxy>() };
    let bytes = if len == 0 {
        &[]
    } else {
        unsafe { std::slice::from_raw_parts(bytes, len) }
    };
    let text = String::from_utf8_lossy(bytes);
    proxy.send_event(match kind {
        0 => Event::PtyWrite(text.into_owned()),
        1 if text.is_empty() => Event::ResetTitle,
        1 => Event::Title(text.into_owned()),
        2 => Event::Bell,
        3 => Event::ClipboardStore(text.into_owned()),
        _ => return,
    });
}

#[derive(Clone, Copy, PartialEq)]
pub struct Cursor {
    pub point: Point,
    pub shape: CursorShape,
    pub color: Option<Rgb>,
}

pub struct Screen {
    raw: NonNull<c_void>,
    mouse_tracking: Arc<AtomicBool>,
    events: Box<EventProxy>,
    cols: usize,
    rows: usize,
    cache: HashMap<(u32, u64), Handle>,
    pressed: std::collections::HashSet<Physical>,
    pub cursor: Cursor,
    pub selection: Option<Selection>,
    cells: Vec<Cell>,
    refreshed_rows: Vec<u8>,
    viewport: Option<(usize, usize, bool)>,
    #[cfg(test)]
    rows_read: usize,
    first: i32,
}

// No thread affinity. All accesses are serialized by the session mutex.
unsafe impl Send for Screen {}
impl Drop for Screen {
    fn drop(&mut self) {
        unsafe { ct_free(self.raw.as_ptr()) };
    }
}

impl Screen {
    pub fn new(
        size: WindowSize,
        events: EventProxy,
        history: usize,
        colors: &Colors,
    ) -> io::Result<Self> {
        static INIT: OnceLock<bool> = OnceLock::new();
        if !*INIT.get_or_init(|| unsafe { ct_init() }) {
            return Err(io::Error::other("Ghostty PNG callback unavailable"));
        }
        let mut events = Box::new(events);
        let raw = NonNull::new(unsafe {
            ct_new(
                (&raw mut *events).cast(),
                size.num_cols,
                size.num_lines,
                history,
            )
        })
        .ok_or_else(|| io::Error::other("cannot initialize Ghostty"))?;
        let mut screen = Self {
            raw,
            events,
            mouse_tracking: Arc::default(),
            pressed: Default::default(),
            cols: 0,
            rows: 0,
            cache: HashMap::new(),
            cursor: Cursor {
                point: Point::new(Line(0), Column(0)),
                shape: CursorShape::Block,
                color: None,
            },
            selection: None,
            cells: vec![],
            refreshed_rows: vec![],
            viewport: None,
            #[cfg(test)]
            rows_read: 0,
            first: 0,
        };
        if !screen.resize(size) {
            return Err(io::Error::other("cannot size Ghostty screen"));
        }
        screen.set_colors(colors);
        Ok(screen)
    }

    pub fn set_colors(&mut self, colors: &Colors) {
        let palette: [[u8; 3]; 258] = std::array::from_fn(|i| {
            let Rgb { r, g, b } = colors[i].unwrap_or_default();
            [r, g, b]
        });
        unsafe { ct_colors(self.raw.as_ptr(), palette.as_ptr()) };
    }

    pub fn resize(&mut self, size: WindowSize) -> bool {
        let cols = size.num_cols.max(1);
        let rows = size.num_lines.max(1);
        if !unsafe {
            ct_resize(
                self.raw.as_ptr(),
                cols,
                rows,
                size.cell_width.max(1),
                size.cell_height.max(1),
            )
        } {
            return false;
        }
        self.viewport = None;
        self.sync_mouse_tracking();
        self.cols = cols.into();
        self.rows = rows.into();
        true
    }

    pub fn write(&mut self, bytes: &[u8]) {
        let before = self
            .selection
            .as_ref()
            .map(|_| (self.bar().0, self.alternate()));
        unsafe { ct_write(self.raw.as_ptr(), bytes.as_ptr(), bytes.len()) };
        self.sync_mouse_tracking();
        if !self.pressed.is_empty() && !unsafe { ct_kitty_keyboard(self.raw.as_ptr()) } {
            self.reset_keys();
        }
        if let Some((old, alt)) = before {
            let history = self.bar().0;
            if self.alternate() != alt || old > history {
                self.selection = None;
            } else if let Some(s) = &mut self.selection {
                s.start.0.line.0 -= (history - old) as i32;
                s.end.0.line.0 -= (history - old) as i32;
            }
        }
    }

    fn alternate(&self) -> bool {
        unsafe { ct_alternate(self.raw.as_ptr()) }
    }
    pub fn reset_keys(&mut self) {
        self.pressed.clear();
    }

    // None selects COSMIC's legacy path. An empty encoded sequence is a
    // deliberate suppression, e.g. a release without event reporting.
    pub fn encode_key(&mut self, stroke: Stroke<'_>) -> Option<Vec<u8>> {
        let raw = self.raw.as_ptr();
        if !unsafe { ct_kitty_keyboard(raw) } {
            self.reset_keys();
            return None;
        }
        if stroke.release && !self.pressed.remove(&stroke.physical) {
            // The press belonged to a shortcut, another tab, or a previous mode.
            return Some(Vec::new());
        }
        let input = stroke.input();
        let mut bytes = vec![0; 64];
        let mut len = unsafe { ct_encode_key(raw, &input, bytes.as_mut_ptr(), bytes.len()) };
        if len > bytes.len() && len <= 65536 {
            bytes.resize(len, 0);
            len = unsafe { ct_encode_key(raw, &input, bytes.as_mut_ptr(), bytes.len()) };
        }
        if len > bytes.len() {
            log::warn!("Ghostty could not encode a key event");
            return None;
        }
        bytes.truncate(len);
        if !stroke.release && !bytes.is_empty() {
            self.pressed.insert(stroke.physical);
        }
        Some(bytes)
    }

    // Pointer motion can arrive faster than the PTY writer releases the
    // fair mutex. Publish tracking changes at the end of each VT write so
    // ordinary hover does not queue behind a whole screen of output.
    pub fn mouse_tracking(&self) -> Arc<AtomicBool> {
        self.mouse_tracking.clone()
    }

    fn sync_mouse_tracking(&self) {
        let enabled = [1000, 1002, 1003]
            .into_iter()
            .any(|mode| unsafe { ct_mode(self.raw.as_ptr(), mode) });
        self.mouse_tracking.store(enabled, Ordering::Release);
    }

    pub fn mode(&self) -> TermMode {
        let mut mode = TermMode::empty();
        for (code, flag) in [
            (1, TermMode::APP_CURSOR),
            (1000, TermMode::MOUSE_REPORT_CLICK),
            (1002, TermMode::MOUSE_DRAG),
            (1003, TermMode::MOUSE_MOTION),
            (1004, TermMode::FOCUS_IN_OUT),
            (1005, TermMode::UTF8_MOUSE),
            (1006, TermMode::SGR_MOUSE),
            (2004, TermMode::BRACKETED_PASTE),
        ] {
            if unsafe { ct_mode(self.raw.as_ptr(), code) } {
                mode |= flag;
            }
        }
        mode.set(TermMode::ALT_SCREEN, self.alternate());
        mode
    }
    pub fn synchronized(&self) -> bool {
        unsafe { ct_mode(self.raw.as_ptr(), 2026) }
    }

    pub fn bar(&self) -> (usize, usize) {
        let (mut history, mut offset) = (0, 0);
        unsafe { ct_bar(self.raw.as_ptr(), &mut history, &mut offset) };
        (history as usize, offset as usize)
    }

    pub fn scroll_display(&mut self, scroll: TerminalScroll) {
        let (history, offset) = self.bar();
        let top = history.saturating_sub(offset);
        let row = match scroll {
            TerminalScroll::Top => 0,
            TerminalScroll::Bottom => history,
            TerminalScroll::Delta(n) => top.saturating_add_signed(-(n as isize)),
            TerminalScroll::PageUp => top.saturating_sub(self.rows),
            TerminalScroll::PageDown => top + self.rows,
        }
        .min(history);
        if row != top {
            unsafe { ct_scroll(self.raw.as_ptr(), row) };
            self.events.send_event(Event::Wakeup);
        }
    }
    pub fn clear_history(&mut self) {
        self.selection = None;
        unsafe { ct_clear_history(self.raw.as_ptr()) };
        self.events.send_event(Event::Wakeup);
    }

    fn extra<T: Default + Copy>(mut read: impl FnMut(&mut [T]) -> usize) -> Vec<T> {
        let mut buf = vec![T::default(); 32];
        let mut len = read(&mut buf);
        if len > buf.len() {
            if len > 65536 {
                return vec![];
            }
            buf.resize(len, T::default());
            len = read(&mut buf);
        }
        buf.truncate(len);
        buf
    }

    fn read_row(&self, row: u32, scratch: &mut [GridCell], cells: &mut Vec<Cell>) -> bool {
        let mut wrap = false;
        if !unsafe {
            ct_row(
                self.raw.as_ptr(),
                row,
                scratch.as_mut_ptr(),
                scratch.len(),
                &mut wrap,
            )
        } {
            cells.resize(cells.len() + self.cols, Cell::default());
            return false;
        }
        for (x, c) in scratch.iter().enumerate() {
            let mut cell = c.to_cell();
            if c.extras & 1 != 0 {
                for ch in Self::extra(|buf| unsafe {
                    ct_graphemes(
                        self.raw.as_ptr(),
                        row,
                        x as u16,
                        buf.as_mut_ptr(),
                        buf.len(),
                    )
                })
                .into_iter()
                .skip(1)
                .filter_map(char::from_u32)
                {
                    cell.extra.get_or_insert_default().combining.push(ch);
                }
            }
            if c.extras & 2 != 0
                && let Ok(uri) = String::from_utf8(Self::extra(|buf| unsafe {
                    ct_uri(
                        self.raw.as_ptr(),
                        row,
                        x as u16,
                        buf.as_mut_ptr(),
                        buf.len(),
                    )
                }))
                && !uri.is_empty()
            {
                cell.extra.get_or_insert_default().link = Some(uri.into());
            }
            cells.push(cell);
        }
        if wrap && let Some(last) = cells.last_mut() {
            last.flags.insert(Flags::WRAPLINE);
        }
        true
    }

    // Report raw cell changes separately from cursor and selection overlays.
    fn refresh_cells(&mut self, history: usize, offset: usize, valid: bool) {
        let raw = self.raw.as_ptr();
        let viewport = (history, offset, self.alternate());
        let mut dirty = std::mem::take(&mut self.refreshed_rows);
        dirty.clear();
        dirty.resize(self.rows, 0);
        let incremental = valid
            && self.viewport == Some(viewport)
            && unsafe { ct_dirty_rows(raw, dirty.as_mut_ptr(), dirty.len()) };
        let mut cells = std::mem::take(&mut self.cells);
        let mut complete = valid;
        #[cfg(test)]
        {
            self.rows_read = 0;
        }
        if !incremental {
            cells.clear();
            dirty.fill(1);
        }
        let mut scratch = vec![GridCell::default(); self.cols];
        let mut row = Vec::new();
        for (i, &flag) in dirty.iter().enumerate() {
            if flag == 0 {
                continue;
            }
            #[cfg(test)]
            {
                self.rows_read += 1;
            }
            let index = (history - offset + i) as u32;
            if incremental {
                row.clear();
                complete &= self.read_row(index, &mut scratch, &mut row);
                cells[i * self.cols..(i + 1) * self.cols].swap_with_slice(&mut row);
            } else {
                complete &= self.read_row(index, &mut scratch, &mut cells);
            }
        }
        self.refreshed_rows = dirty;
        self.cells = cells;
        self.viewport = (complete && unsafe { ct_clean(raw) }).then_some(viewport);
    }

    fn begin_frame(&self) -> (bool, Cursor) {
        let (mut x, mut y, mut style) = (0, 0, 4);
        let raw = self.raw.as_ptr();
        let ok = unsafe { ct_frame(raw, &mut x, &mut y, &mut style) };
        let mut color = [0; 3];
        let override_color = unsafe { ct_cursor_color(raw, &mut color) };
        let [r, g, b] = color;
        let cursor = Cursor {
            color: override_color.then_some(Rgb { r, g, b }),
            point: Point::new(Line(y.into()), Column(x.into())),
            shape: match style {
                0 => CursorShape::Beam,
                1 => CursorShape::Block,
                2 => CursorShape::Underline,
                3 => CursorShape::HollowBlock,
                _ => CursorShape::Hidden,
            },
        };
        (ok, cursor)
    }

    // A repeated PTY chunk may still move the cursor, scroll, or change
    // styles. Only suppress a wakeup after comparing the actual viewport.
    // Leave dirty flags intact on a mismatch for the next GUI refresh.
    pub fn unchanged_text_frame(&mut self) -> bool {
        let (history, offset) = self.bar();
        if self.viewport != Some((history, offset, self.alternate()))
            || self.selection.is_some()
            || !self.cache.is_empty()
        {
            return false;
        }
        let raw = self.raw.as_ptr();
        let (ok, cursor) = self.begin_frame();
        if !ok {
            self.viewport = None;
            return false;
        }
        if cursor != self.cursor || unsafe { ct_next(raw, &mut Placement::default()) } {
            return false;
        }
        let mut dirty = vec![0u8; self.rows];
        if !unsafe { ct_dirty_rows(raw, dirty.as_mut_ptr(), dirty.len()) }
            || dirty.iter().filter(|&&b| b != 0).count() > 4
        {
            return false;
        }
        let mut row = Vec::new();
        let mut scratch = vec![GridCell::default(); self.cols];
        for (i, flag) in dirty.into_iter().enumerate() {
            if flag == 0 {
                continue;
            }
            row.clear();
            if !self.read_row((history - offset + i) as u32, &mut scratch, &mut row)
                || row != self.cells[i * self.cols..(i + 1) * self.cols]
            {
                return false;
            }
        }
        unsafe { ct_clean(raw) }
    }

    pub fn refresh(&mut self, size: Size) -> Frame {
        let (history, offset) = self.bar();
        self.first = -(offset as i32);
        let raw = self.raw.as_ptr();
        let (ok, cursor) = self.begin_frame();
        self.refresh_cells(history, offset, ok);
        self.cursor = cursor;
        if !ok {
            return Frame::default();
        }
        let viewport = Rectangle {
            x: 0.,
            y: 0.,
            width: size.width as f32,
            height: size.height as f32,
        };
        let mut frame = Frame::default();
        let mut visible = HashMap::new();
        let mut p = Placement::default();
        while unsafe { ct_next(raw, &mut p) } {
            if p.sw == 0 || p.sh == 0 || p.w == 0 || p.h == 0 {
                continue;
            }
            let dest = Rectangle {
                x: viewport.x + p.col as f32 * size.cell_width + p.dx as f32,
                y: viewport.y + p.row as f32 * size.cell_height + p.dy as f32,
                width: p.w as f32,
                height: p.h as f32,
            };
            let Some(clip) = dest.intersection(&viewport) else {
                continue;
            };
            // Project the whole texture through the requested source rectangle.
            let scale_x = dest.width / p.sw as f32;
            let scale_y = dest.height / p.sh as f32;
            let bounds = Rectangle {
                x: dest.x - p.sx as f32 * scale_x,
                y: dest.y - p.sy as f32 * scale_y,
                width: p.width as f32 * scale_x,
                height: p.height as f32 * scale_y,
            };
            let key = (p.id, p.generation);
            let Some(handle) = visible
                .get(&key)
                .or_else(|| self.cache.get(&key))
                .cloned()
                .or_else(|| unsafe { p.copy_image() })
            else {
                continue;
            };
            visible.insert(key, handle.clone());
            frame.0.push((p.layer, handle, bounds, clip));
        }
        self.cache = visible;
        frame
    }
}

impl Placement {
    // Requires a live, unmodified Ghostty placement, borrowed under the mutex.
    unsafe fn copy_image(&self) -> Option<Handle> {
        let count = u64::from(self.width) * u64::from(self.height);
        if self.pixels.is_null()
            || count == 0
            || count > 16 * 1024 * 1024
            || !matches!(self.channels, 3 | 4)
            || count * u64::from(self.channels) != self.len as u64
        {
            return None;
        }
        let pixels = unsafe { std::slice::from_raw_parts(self.pixels, self.len) };
        let rgba = if self.channels == 3 {
            pixels
                .chunks_exact(3)
                .flat_map(|rgb| [rgb[0], rgb[1], rgb[2], 255])
                .collect()
        } else {
            pixels.to_vec()
        };
        Some(Handle::from_rgba(self.width, self.height, rgba))
    }
}

#[derive(Default)]
pub struct Frame(Vec<(u32, Handle, Rectangle, Rectangle)>);
impl Frame {
    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    pub fn draw(&self, renderer: &mut cosmic::Renderer, origin: cosmic::iced::Point, layer: u32) {
        for (z, handle, bounds, clip) in &self.0 {
            if *z == layer {
                let shift = cosmic::iced::Vector::new(origin.x, origin.y);
                renderer.with_layer(*clip + shift, |r| {
                    r.draw_image(Image::new(handle.clone()), *bounds + shift, *clip + shift);
                });
            }
        }
    }
}

impl GridCell {
    fn color([tag, r, g, b]: [u8; 4]) -> Option<Color> {
        match tag {
            1 => Some(Color::Indexed(r)),
            2 => Some(Color::Spec(Rgb { r, g, b })),
            _ => None,
        }
    }

    fn to_cell(self) -> Cell {
        let mut cell = Cell::default();
        if self.codepoint != 0 && self.codepoint != 0x10eeee {
            cell.c = char::from_u32(self.codepoint).unwrap_or(char::REPLACEMENT_CHARACTER);
        }
        if let Some(c) = Self::color(self.fg) {
            cell.fg = c;
        }
        if let Some(c) = Self::color(self.bg) {
            cell.bg = c;
        }
        if let Some(c) = Self::color(self.underline) {
            cell.underline = Some(c);
        }
        cell.flags = match self.width {
            1 => Flags::WIDE_CHAR,
            2 => Flags::WIDE_CHAR_SPACER,
            3 => Flags::LEADING_WIDE_CHAR_SPACER,
            _ => Flags::empty(),
        };
        // GhosttyStyleFlags from ghostty/vt/style.h.
        cell.flags |= Flags::from_bits_truncate(self.flags & 0x7f);
        cell.flags |= match (self.flags >> 8) & 7 {
            1 => Flags::UNDERLINE,
            2 => Flags::DOUBLE_UNDERLINE,
            3 => Flags::UNDERCURL,
            4 => Flags::DOTTED_UNDERLINE,
            5 => Flags::DASHED_UNDERLINE,
            _ => Flags::empty(),
        };
        cell
    }
}

pub type Match = RangeInclusive<Point>;
pub enum SelectionType {
    Simple,
    Semantic,
    Lines,
}
pub struct Selection {
    kind: SelectionType,
    start: (Point, Side),
    end: (Point, Side),
}
impl Selection {
    pub fn new(kind: SelectionType, point: Point, side: Side) -> Self {
        Self {
            kind,
            start: (point, side),
            end: (point, side),
        }
    }
    pub fn update(&mut self, point: Point, side: Side) {
        self.end = (point, side);
    }
}

fn append_text(text: &mut String, cell: &Cell) {
    if !cell
        .flags
        .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
    {
        text.push(cell.c);
        if let Some(extra) = cell.zerowidth() {
            text.extend(extra);
        }
    }
}

#[derive(Default)]
struct LogicalLine {
    text: String,
    positions: Vec<Point>,
}
impl LogicalLine {
    fn push(&mut self, line: i32, row: &[Cell]) {
        for (x, cell) in row.iter().enumerate() {
            append_text(&mut self.text, cell);
            self.positions
                .resize(self.text.len(), Point::new(Line(line), Column(x)));
        }
    }

    fn matches<'a>(&'a self, re: &'a Regex, url: bool) -> impl Iterator<Item = Match> + 'a {
        re.find_iter(&self.text).filter_map(move |m| {
            let mut s = m.as_str();
            if url {
                s = s.trim_end_matches(['.', ',', ';', ':', '!', '?', '\'']);
                for (left, right) in [('(', ')'), ('[', ']'), ('{', '}')] {
                    if s.ends_with(right) && s.matches(right).count() > s.matches(left).count() {
                        s = &s[..s.len() - 1];
                    }
                }
            }
            if s.is_empty() {
                return None;
            }
            Some(self.positions[m.start()]..=self.positions[m.start() + s.len() - 1])
        })
    }
}

impl Screen {
    pub fn display_rows(&self) -> impl ExactSizeIterator<Item = (Line, bool, &[Cell])> {
        self.cells
            .chunks_exact(self.cols)
            .enumerate()
            .map(|(i, cells)| {
                (
                    Line(self.first + i as i32),
                    self.refreshed_rows[i] != 0,
                    cells,
                )
            })
    }

    pub fn cell(&self, p: Point) -> Option<&Cell> {
        if p.column.0 >= self.cols || p.line.0 < self.first {
            return None;
        }
        self.cells
            .get((p.line.0 - self.first) as usize * self.cols + p.column.0)
    }

    pub fn urls(&self, re: &Regex) -> Vec<Match> {
        let mut result = vec![];
        let mut logical = LogicalLine::default();
        for (i, row) in self.cells.chunks(self.cols).enumerate() {
            logical.push(self.first + i as i32, row);
            if !row.last().unwrap().flags.contains(Flags::WRAPLINE) || i + 1 == self.rows {
                result.extend(logical.matches(re, true));
                logical.text.clear();
                logical.positions.clear();
            }
        }
        result
    }

    fn row(&self, history: usize, line: i32) -> Vec<Cell> {
        let mut row = Vec::with_capacity(self.cols);
        let mut scratch = vec![GridCell::default(); self.cols];
        self.read_row((history as i32 + line) as u32, &mut scratch, &mut row);
        row
    }

    pub fn selected(&self) -> Option<Match> {
        let s = self.selection.as_ref()?;
        let (mut a, mut b) = (s.start, s.end);
        if a.0 > b.0 || (a.0 == b.0 && a.1 == Side::Right) {
            std::mem::swap(&mut a, &mut b);
        }
        let (mut start, mut end) = (a.0, b.0);
        let history = self.bar().0;
        if end.line.0 < -(history as i32) || start.line.0 >= self.rows as i32 {
            return None;
        }
        start.line.0 = start.line.0.max(-(history as i32));
        end.line.0 = end.line.0.min(self.rows as i32 - 1);
        start.column.0 = start.column.0.min(self.cols - 1);
        end.column.0 = end.column.0.min(self.cols - 1);
        match s.kind {
            SelectionType::Simple => {
                if a == b {
                    return None;
                }
                if a.1 == Side::Right {
                    start.column.0 += 1;
                    if start.column.0 == self.cols {
                        start.column = Column(0);
                        start.line.0 += 1;
                    }
                }
                if b.1 == Side::Left {
                    if end.column.0 == 0 {
                        end.column = Column(self.cols);
                        end.line.0 -= 1;
                    }
                    end.column.0 -= 1;
                }
            }
            SelectionType::Lines => {
                start.column = Column(0);
                end.column = Column(self.cols - 1);
                while start.line.0 > -(history as i32)
                    && self.row(history, start.line.0 - 1)[self.cols - 1]
                        .flags
                        .contains(Flags::WRAPLINE)
                {
                    start.line.0 -= 1;
                }
                while end.line.0 + 1 < self.rows as i32
                    && self.row(history, end.line.0)[self.cols - 1]
                        .flags
                        .contains(Flags::WRAPLINE)
                {
                    end.line.0 += 1;
                }
            }
            SelectionType::Semantic => {
                let word = |c: char| !c.is_whitespace() && !",│`|:\"' ()[]{}<>\t".contains(c);
                let row = self.row(history, start.line.0);
                if word(row[start.column.0].c) {
                    while start.column.0 > 0 && word(row[start.column.0 - 1].c) {
                        start.column.0 -= 1;
                    }
                }
                let row = self.row(history, end.line.0);
                if word(row[end.column.0].c) {
                    while end.column.0 + 1 < self.cols && word(row[end.column.0 + 1].c) {
                        end.column.0 += 1;
                    }
                }
            }
        }
        (start <= end).then_some(start..=end)
    }

    pub fn bounds_to_string(&self, start: Point, end: Point) -> String {
        let history = self.bar().0;
        let mut out = String::new();
        for line in start.line.0.max(-(history as i32))..=end.line.0.min(self.rows as i32 - 1) {
            let row = self.row(history, line);
            let first = if line == start.line.0 {
                start.column.0.min(self.cols - 1)
            } else {
                0
            };
            let last = if line == end.line.0 {
                end.column.0.min(self.cols - 1)
            } else {
                self.cols - 1
            };
            let first = first.saturating_sub(usize::from(
                row[first].flags.contains(Flags::WIDE_CHAR_SPACER),
            ));
            if first > last {
                continue;
            }
            let old = out.len();
            for cell in &row[first..=last] {
                append_text(&mut out, cell);
            }
            if !row[last].flags.contains(Flags::WRAPLINE) {
                out.truncate(old + out[old..].trim_end_matches(' ').len());
                if line < end.line.0 {
                    out.push('\n');
                }
            }
        }
        out
    }

    pub fn selection_to_string(&self) -> Option<String> {
        let range = self.selected()?;
        let mut text = self.bounds_to_string(*range.start(), *range.end());
        if matches!(self.selection.as_ref()?.kind, SelectionType::Lines) {
            text.push('\n');
        }
        Some(text)
    }

    pub fn select_all(&mut self) {
        let history = self.bar().0;
        let mut last = self.rows as i32 - 1;
        while last > 0 && self.row(history, last).iter().all(|c| c.c == ' ') {
            last -= 1;
        }
        self.selection = Some(Selection {
            kind: SelectionType::Lines,
            start: (Point::new(Line(-(history as i32)), Column(0)), Side::Left),
            end: (Point::new(Line(last), Column(self.cols - 1)), Side::Right),
        });
    }

    pub fn search(&mut self, re: &Regex, forward: bool) {
        let origin = self.selected();
        let (history, offset) = self.bar();
        let mut logical = LogicalLine::default();
        let mut scratch = vec![GridCell::default(); self.cols];
        let mut row = Vec::with_capacity(self.cols);
        let (mut wrap, mut found) = (None, None);
        'rows: for i in 0..history + self.rows {
            row.clear();
            self.read_row(i as u32, &mut scratch, &mut row);
            logical.push(i as i32 - history as i32, &row);
            if row[self.cols - 1].flags.contains(Flags::WRAPLINE) && i + 1 < history + self.rows {
                continue;
            }
            for hit in logical.matches(re, false) {
                if forward {
                    if origin.as_ref().is_none_or(|old| hit.start() > old.end()) {
                        found = Some(hit);
                        break 'rows;
                    }
                    wrap.get_or_insert(hit);
                } else if origin.as_ref().is_none_or(|old| hit.end() < old.start()) {
                    found = Some(hit);
                } else {
                    wrap = Some(hit);
                }
            }
            logical.text.clear();
            logical.positions.clear();
        }
        if let Some(hit) = found.or(wrap) {
            let mut s = Selection::new(SelectionType::Simple, *hit.start(), Side::Left);
            s.update(*hit.end(), Side::Right);
            self.selection = Some(s);
            let line = hit.start().line.0 + offset as i32;
            if line < 0 || line >= self.rows as i32 {
                self.scroll_display(TerminalScroll::Delta(self.rows as i32 / 2 - line));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cosmic::iced::keyboard::{
        Event as KeyEvent, Key, Location, Modifiers,
        key::{Code, Named},
    };
    use std::sync::Arc;
    use tokio::sync::mpsc;

    fn press(code: Code, key: Key, modifiers: Modifiers, text: &str) -> KeyEvent {
        KeyEvent::KeyPressed {
            modified_key: key.clone(),
            key,
            physical_key: Physical::Code(code),
            location: Location::Standard,
            modifiers,
            text: Some(text.into()),
            repeat: false,
        }
    }

    #[test]
    fn kitty_keyboard_is_opt_in_per_tab() {
        let (mut tab, _rx) = session();
        let (mut other, _other_rx) = session();
        let enter = press(
            Code::Enter,
            Key::Named(Named::Enter),
            Modifiers::SHIFT,
            "\r",
        );
        let shift_enter = Stroke::from_event(&enter).unwrap();
        assert_eq!(tab.encode_key(shift_enter), None);
        tab.write(b"\x1b[>1u");
        assert_eq!(tab.encode_key(shift_enter).unwrap(), b"\x1b[13;2u");
        assert_eq!(other.encode_key(shift_enter), None);
        for (code, key, text, expected) in [
            (Code::KeyI, "i", "\t", "\x1b[105;5u"),
            (Code::KeyM, "m", "\r", "\x1b[109;5u"),
        ] {
            let event = press(code, Key::Character(key.into()), Modifiers::CTRL, text);
            assert_eq!(
                tab.encode_key(Stroke::from_event(&event).unwrap()).unwrap(),
                expected.as_bytes()
            );
        }
        let mut a = press(
            Code::KeyA,
            Key::Character("a".into()),
            Modifiers::SHIFT,
            "A",
        );
        if let KeyEvent::KeyPressed { modified_key, .. } = &mut a {
            *modified_key = Key::Character("A".into());
        }
        let shifted = Stroke::from_event(&a).unwrap();
        assert_eq!(tab.encode_key(shifted).unwrap(), b"A");
        tab.write(b"\x1b[>31u");
        assert_eq!(tab.encode_key(shifted).unwrap(), b"\x1b[97:65;2;65u");
        tab.write(b"\x1b[<u");
        assert_eq!(tab.encode_key(shifted).unwrap(), b"A");
        tab.write(b"\x1b[<u");
        assert_eq!(tab.encode_key(shift_enter), None);
    }

    #[test]
    fn kitty_reports_repeats_and_only_matching_releases() {
        let (mut tab, _rx) = session();
        let key = Key::Character("a".into());
        let mut event = press(Code::KeyA, key.clone(), Modifiers::empty(), "a");
        let up = KeyEvent::KeyReleased {
            modified_key: key.clone(),
            key,
            physical_key: Physical::Code(Code::KeyA),
            location: Location::Standard,
            modifiers: Modifiers::empty(),
        };
        let release = Stroke::from_event(&up).unwrap();
        tab.write(b"\x1b[>11u");
        assert!(tab.encode_key(release).unwrap().is_empty());
        assert_eq!(
            tab.encode_key(Stroke::from_event(&event).unwrap()).unwrap(),
            b"\x1b[97u"
        );
        if let KeyEvent::KeyPressed { repeat, .. } = &mut event {
            *repeat = true;
        }
        let repeated = Stroke::from_event(&event).unwrap();
        assert_eq!(tab.encode_key(repeated).unwrap(), b"\x1b[97;1:2u");
        assert_eq!(tab.encode_key(release).unwrap(), b"\x1b[97;1:3u");
        tab.encode_key(repeated);
        tab.reset_keys();
        assert!(tab.encode_key(release).unwrap().is_empty());
        tab.encode_key(repeated);
        tab.write(b"\x1b[<u");
        tab.write(b"\x1b[>11u");
        assert!(tab.encode_key(release).unwrap().is_empty());
    }

    const SIZE: Size = Size {
        width: 80,
        height: 64,
        cell_width: 8.,
        cell_height: 16.,
    };

    fn session() -> (Screen, mpsc::UnboundedReceiver<(u64, Event)>) {
        let (tx, rx) = mpsc::unbounded_channel();
        (
            Screen::new(
                SIZE.into(),
                EventProxy::new(1, tx, Arc::default()),
                1000,
                &Colors::default(),
            )
            .unwrap(),
            rx,
        )
    }

    #[test]
    fn published_mouse_modes_follow_split_writes_and_reset() {
        let (mut g, _) = session();
        let tracking = g.mouse_tracking();
        assert!(!tracking.load(Ordering::Acquire));
        for mode in [1000, 1002, 1003] {
            for b in format!("\x1b[?{mode}h").bytes() {
                g.write(&[b]);
                assert_eq!(
                    tracking.load(Ordering::Acquire),
                    g.mode().intersects(TermMode::MOUSE_MODE)
                );
            }
            assert!(tracking.load(Ordering::Acquire));
            g.write(format!("\x1b[?{mode}l").as_bytes());
            assert!(!tracking.load(Ordering::Acquire));
        }
        g.write(b"\x1b[?1003h\x1bc");
        assert!(!tracking.load(Ordering::Acquire));
    }

    #[test]
    fn identical_output_is_checked_against_screen_state() {
        let (mut g, _) = session();
        assert!(!g.unchanged_text_frame());
        g.write(b"\r42");
        g.refresh(SIZE);
        g.write(b"\r42");
        assert!(g.unchanged_text_frame());
        for text in [
            b"\r43".as_slice(),
            b"\r\x1b[31m43",
            b"\r",
            b"\x1b[?25l",
            b"\x1b[?1049h",
        ] {
            g.write(text);
            assert!(!g.unchanged_text_frame());
            verify_refresh(&mut g);
        }
    }

    #[test]
    fn refresh_only_reads_changed_rows() {
        let (mut g, _) = session();
        g.refresh(SIZE);
        assert_eq!(g.rows_read, g.rows);
        g.refresh(SIZE);
        assert_eq!(g.rows_read, 0);
        g.write(b"42");
        g.refresh(SIZE);
        assert_eq!(g.rows_read, 1);
        assert_eq!(g.cells[1].c, '2');
    }

    fn verify_refresh(g: &mut Screen) {
        g.refresh(SIZE);
        let (history, offset) = g.bar();
        for (i, row) in g.cells.chunks(g.cols).enumerate() {
            let reference = g.row(history, i as i32 - offset as i32);
            assert!(row == reference, "cached cells differ on row {i}");
        }
    }

    #[test]
    fn repeated_writes_can_scroll_or_move_the_cursor() {
        let (mut g, _) = session();
        for _ in 0..12 {
            g.write(b"x");
            assert!(!g.unchanged_text_frame());
            verify_refresh(&mut g);
        }
        // Rotate the scrollback pages and continue updating the viewport.
        for i in 0..1500 {
            g.write(format!("\r\n{i}").as_bytes());
            if i % 100 == 0 || i > 1450 {
                verify_refresh(&mut g);
            }
        }
        g.write(b"\r\nend");
        verify_refresh(&mut g);
        g.write(b"\r\nend");
        assert!(!g.unchanged_text_frame());
        verify_refresh(&mut g);
    }

    #[test]
    fn cached_viewport_matches_full_reads() {
        let (mut g, _) = session();
        for text in [
            "first\r\nsecond",
            "\x1b[1;1H\x1b[31m界e\u{301}",
            "\x1b[0m\x1b[2;1H\x1b]8;;https://example.org\x07link\x1b]8;;\x07",
            "\x1b[1;1H\x1b[L",
            "\x1b[2;1H\x1b[M",
            "\x1b[?1049h",
            "other",
            "\x1b[?1049l",
            "\x1b[2J",
            "one\r\ntwo\r\nthree\r\nfour\r\nfive\r\nsix",
        ] {
            g.write(text.as_bytes());
            verify_refresh(&mut g);
        }
        g.scroll_display(TerminalScroll::Top);
        verify_refresh(&mut g);
        g.write(b"\r\nmore");
        verify_refresh(&mut g);
        g.scroll_display(TerminalScroll::Bottom);
        verify_refresh(&mut g);
        g.resize(
            Size {
                width: 64,
                height: 80,
                ..SIZE
            }
            .into(),
        );
        verify_refresh(&mut g);
        g.clear_history();
        verify_refresh(&mut g);
    }

    #[test]
    #[ignore = "local refresh microbenchmark"]
    fn bench_refresh() {
        let size = Size {
            width: 1840,
            height: 1920,
            ..SIZE
        };
        for force in [true, false] {
            let (mut g, _) = session();
            g.resize(size.into());
            g.refresh(size);
            let start = std::time::Instant::now();
            let mut rows = 0;
            for i in 0..400 {
                g.write(if i % 2 == 0 { b"\r12" } else { b"\r34" });
                if force {
                    g.viewport = None;
                }
                std::hint::black_box(g.refresh(size));
                rows += g.rows_read;
            }
            eprintln!("force={force} rows={rows} elapsed={:?}", start.elapsed());
        }
    }

    #[test]
    fn replies_to_split_queries_once() {
        let (mut g, mut rx) = session();
        for byte in b"hello\x1b_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA\x1b\\\x1b[c\x1b[6n" {
            g.write(&[*byte]);
        }
        let mut reply = String::new();
        while let Ok((1, Event::PtyWrite(s))) = rx.try_recv() {
            reply.push_str(&s);
        }
        assert_eq!(reply, "\x1b_Gi=31;OK\x1b\\\x1b[?62;22c\x1b[1;6R");
    }

    #[test]
    fn images_scroll_with_text_and_survive_alternate_screen() {
        let (mut g, _rx) = session();
        g.write(b"\x1b[3;1Habc\x1b_Ga=T,f=24,i=3,s=1,v=1,c=2,r=1;/wAA\x1b\\");
        let initial = g.refresh(SIZE);
        let (_, image, bounds, _) = &initial.0[0];
        assert_eq!(
            (bounds.x, bounds.y, bounds.width, bounds.height),
            (24., 32., 16., 16.)
        );
        assert!(matches!(image, Handle::Rgba {pixels, ..} if pixels.as_ref() == [255,0,0,255]));
        g.write(b"\x1b[4;1H\n");
        assert_eq!(g.refresh(SIZE).0[0].2.y, 16.);
        assert_eq!(g.cells[10].c, 'a');
        g.scroll_display(TerminalScroll::Delta(1));
        assert_eq!(g.refresh(SIZE).0[0].2.y, 32.);
        assert_eq!(g.cells[20].c, 'a');
        g.scroll_display(TerminalScroll::Bottom);
        assert_eq!(g.refresh(SIZE).0[0].1.id(), image.id());
        g.write(b"\x1b[?1049h");
        assert!(g.refresh(SIZE).0.is_empty());
        assert!(g.mode().contains(TermMode::ALT_SCREEN));
        g.write(b"\x1b[?1049l");
        assert_eq!(g.refresh(SIZE).0.len(), 1);
        g.write(b"\x1b_Ga=d,d=I,i=3\x1b\\");
        assert!(g.refresh(SIZE).0.is_empty());
    }

    #[test]
    fn chunked_rgba_advances_cursor_once() {
        let (mut g, _rx) = session();
        g.write(b"\x1b_Ga=T,f=32,i=5,s=1,v=1,c=2,r=2,m=1;/wAA\x1b\\");
        assert!(g.refresh(SIZE).0.is_empty());
        assert_eq!(g.cursor.point, Point::default());
        g.write(b"\x1b_Gm=0;/w==\x1b\\text");
        assert_eq!(g.refresh(SIZE).0.len(), 1);
        assert_eq!(g.cells[12].c, 't');
        assert_eq!(g.cursor.point, Point::new(Line(1), Column(6)));
    }

    #[test]
    fn styled_unicode_and_hyperlinks() {
        let (mut g, _) = session();
        g.write("\x1b[1;3;4;38;2;12;23;34;44m好e\u{301}\x1b[0m\x1b]8;;https://example.org\x1b\\link\x1b]8;;\x1b\\".as_bytes());
        g.refresh(SIZE);
        let first = &g.cells[0];
        assert_eq!(first.c, '好');
        assert_eq!(
            first.fg,
            Color::Spec(Rgb {
                r: 12,
                g: 23,
                b: 34
            })
        );
        assert_eq!(first.bg, Color::Indexed(4));
        assert!(
            first
                .flags
                .contains(Flags::WIDE_CHAR | Flags::BOLD | Flags::ITALIC | Flags::UNDERLINE)
        );
        assert!(g.cells[1].flags.contains(Flags::WIDE_CHAR_SPACER));
        assert_eq!(g.cells[2].zerowidth(), Some(&['\u{301}'][..]));
        assert_eq!(g.cells[3].hyperlink(), Some("https://example.org"));
    }

    #[test]
    fn scrollback_search_selection_and_clear() {
        let (mut g, _) = session();
        g.write(b"abcdefghijkl\r\nline2\r\nline3\r\nline4\r\nline5");
        assert_eq!(g.bar(), (2, 0));
        g.search(&Regex::new("ijkl").unwrap(), true);
        assert_eq!(g.selection_to_string().as_deref(), Some("ijkl"));
        assert_eq!(g.bar().1, 2);
        g.select_all();
        assert_eq!(
            g.selection_to_string().as_deref(),
            Some("abcdefghijkl\nline2\nline3\nline4\nline5\n")
        );
        g.clear_history();
        assert_eq!(g.bar(), (0, 0));
    }

    #[test]
    fn reflow_and_selection_keep_wide_text_and_wrapped_links() {
        let (mut g, _) = session();
        g.write("猫 https://example.org/a".as_bytes());
        let pattern = Regex::new(r"https://\S+").unwrap();
        for width in [80, 160, 64] {
            let size = Size { width, ..SIZE };
            assert!(g.resize(size.into()));
            g.refresh(size);
            let links = g.urls(&pattern);
            assert_eq!(links.len(), 1);
            let url = &links[0];
            assert_eq!(
                g.bounds_to_string(*url.start(), *url.end()),
                "https://example.org/a"
            );
            g.select_all();
            assert_eq!(
                g.selection_to_string().unwrap(),
                "猫 https://example.org/a\n"
            );
        }
    }

    #[test]
    fn word_and_reverse_selections() {
        let (mut g, _) = session();
        g.write(b"one two");
        let p = |col| Point::new(Line(0), Column(col));
        g.selection = Some(Selection::new(SelectionType::Semantic, p(5), Side::Left));
        assert_eq!(g.selection_to_string().as_deref(), Some("two"));
        let mut selection = Selection::new(SelectionType::Simple, p(6), Side::Right);
        selection.update(p(2), Side::Right);
        g.selection = Some(selection);
        assert_eq!(g.selection_to_string().as_deref(), Some(" two"));
    }

    #[test]
    fn terminal_modes_and_tab_titles() {
        let (mut g, mut rx) = session();
        g.write(b"\x1b]2;build logs\x07\x1b[?1h\x1b[?1004h\x1b[?1006h\x1b[?2004h\x1b[?25l");
        assert!(matches!(rx.try_recv(),Ok((1,Event::Title(s))) if s=="build logs"));
        assert!(g.mode().contains(
            TermMode::APP_CURSOR
                | TermMode::FOCUS_IN_OUT
                | TermMode::SGR_MOUSE
                | TermMode::BRACKETED_PASTE
        ));
        g.refresh(SIZE);
        assert_eq!(g.cursor.shape, CursorShape::Hidden);
        g.write(b"\x1b[?25h\x1b[5 q");
        g.refresh(SIZE);
        assert_eq!(g.cursor.shape, CursorShape::Beam);
    }
}
