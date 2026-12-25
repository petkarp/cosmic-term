use crate::{
    ghostty::{Frame, Match, Screen},
    pty::Notifier,
};
use crate::{
    pty::{self as tty, Options, WindowSize},
    screen::{COLOR_COUNT, Colors, Column, Flags, Line, Point, TermMode},
};
use cosmic::{
    iced::{advanced::graphics::text::font_system, mouse::ScrollDelta},
    widget::{pane_grid, segmented_button},
};
use cosmic_text::{
    Attrs, AttrsList, Buffer, BufferLine, CacheKeyFlags, Family, LineEnding, Shaping, Weight, Wrap,
};
use indexmap::IndexSet;
use parking_lot::FairMutex;
use regex::Regex as RegexSearch;
use std::{
    borrow::Cow,
    cell::OnceCell,
    collections::HashMap,
    fs, io, mem,
    path::PathBuf,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    time::Instant,
};
use tokio::sync::mpsc;
use vte::ansi::{Color, CursorShape, NamedColor, Rgb};

pub use crate::screen::Scroll as TerminalScroll;

#[derive(Clone, Debug)]
pub enum Event {
    Wakeup,
    Exit,
    Bell,
    Title(String),
    ResetTitle,
    PtyWrite(String),
    ClipboardStore(String),
}

use crate::{
    config::{ColorSchemeKind, Config as AppConfig, ProfileId},
    menu::MenuState,
    mouse_reporter::MouseReporter,
};

/// Minimum contrast between a fixed cursor color and the cell's background.
/// Duplicated from alacritty
pub const MIN_CURSOR_CONTRAST: f64 = 1.5;

fn url_regex_search() -> RegexSearch {
    let url_regex = "(ipfs:|ipns:|magnet:|mailto:|gemini://|gopher://|https://|http://|news:|file:|git://|ssh:|ftp://)\
                         [^\u{0000}-\u{001F}\u{007F}-\u{009F}<>\"\\s{-}\\^⟨⟩`]+";
    RegexSearch::new(url_regex).unwrap()
}

#[derive(Clone, Copy, Debug)]
pub struct Size {
    pub width: u32,
    pub height: u32,
    pub cell_width: f32,
    pub cell_height: f32,
}

impl Size {
    pub fn screen_lines(&self) -> usize {
        ((self.height as f32) / self.cell_height).floor() as usize
    }

    pub fn columns(&self) -> usize {
        ((self.width as f32) / self.cell_width).floor() as usize
    }
}

impl From<Size> for WindowSize {
    fn from(size: Size) -> Self {
        Self {
            num_lines: size.screen_lines() as u16,
            num_cols: size.columns() as u16,
            cell_width: size.cell_width as u16,
            cell_height: size.cell_height as u16,
        }
    }
}

#[derive(Clone)]
pub struct EventProxy(u64, mpsc::UnboundedSender<(u64, Event)>, Arc<AtomicBool>);

impl EventProxy {
    pub fn new(
        session: u64,
        tx: mpsc::UnboundedSender<(u64, Event)>,
        wakeup: Arc<AtomicBool>,
    ) -> Self {
        Self(session, tx, wakeup)
    }

    pub fn send_event(&self, event: Event) {
        if matches!(&event, Event::Wakeup) && self.2.swap(true, Ordering::AcqRel) {
            return;
        }
        //TODO: handle error
        let _ = self.1.send((self.0, event));
    }
}

fn as_bright(mut color: Color) -> Color {
    if let Color::Indexed(i @ 0..=7) = color {
        return Color::Indexed(i + 8);
    }
    if let Color::Named(named) = color {
        color = Color::Named(named.to_bright());
    }
    color
}

fn as_dim(mut color: Color) -> Color {
    if let Color::Indexed(i @ 0..=7) = color {
        use NamedColor::*;
        return Color::Named(
            [
                DimBlack, DimRed, DimGreen, DimYellow, DimBlue, DimMagenta, DimCyan, DimWhite,
            ][i as usize],
        );
    }
    if let Color::Named(named) = color {
        color = Color::Named(named.to_dim());
    }
    color
}

pub static WINDOW_BG_COLOR: AtomicU32 = AtomicU32::new(0xFF000000);

fn convert_color(colors: &Colors, color: Color) -> cosmic_text::Color {
    let rgb = match color {
        Color::Named(named_color) => match colors[named_color] {
            Some(rgb) => rgb,
            None => {
                if named_color == NamedColor::Background {
                    // Allow using an unset background
                    return cosmic_text::Color(WINDOW_BG_COLOR.load(Ordering::SeqCst));
                } else {
                    log::warn!("missing named color {:?}", named_color);
                    Rgb::default()
                }
            }
        },
        Color::Spec(rgb) => rgb,
        Color::Indexed(index) => {
            if let Some(rgb) = colors[index as usize] {
                rgb
            } else {
                log::warn!("missing indexed color {}", index);
                Rgb::default()
            }
        }
    };
    cosmic_text::Color::rgb(rgb.r, rgb.g, rgb.b)
}

pub type TerminalHandle = std::rc::Rc<Mutex<Terminal>>;

type TabModel = segmented_button::Model<segmented_button::SingleSelect>;

pub struct TerminalPaneGrid {
    pub id: cosmic::iced::window::Id,
    pub terminal_ids: HashMap<pane_grid::Pane, cosmic::widget::Id>,
    pub find: bool,
    pub find_search_id: cosmic::widget::Id,
    pub find_search_value: String,
    // PTY events can already be queued when a tab moves. Resolve their stable
    // session IDs to the current pane and tab only when handling the event.
    pub sessions: HashMap<u64, (pane_grid::Pane, segmented_button::Entity)>,
    pub raw_id: Option<u64>,
    pub scale: f32,
    pub tab_bounds: std::cell::RefCell<HashMap<pane_grid::Pane, cosmic::iced::Rectangle>>,
    pub origin: Option<(cosmic::iced::window::Id, pane_grid::Pane)>,
    pub panes: pane_grid::State<TabModel>,
    pub panes_created: usize,
    focus: pane_grid::Pane,
}

impl TerminalPaneGrid {
    pub fn new(id: cosmic::iced::window::Id) -> Self {
        let model = TabModel::default();
        let (panes, pane) = pane_grid::State::new(model);
        let mut terminal_ids = HashMap::new();
        terminal_ids.insert(pane, cosmic::widget::Id::unique());

        Self {
            panes,
            id,
            terminal_ids,
            find: false,
            find_search_id: cosmic::widget::Id::unique(),
            find_search_value: String::new(),
            sessions: HashMap::new(),
            raw_id: None,
            scale: 1.,
            tab_bounds: Default::default(),
            origin: None,
            panes_created: 1,
            focus: pane,
        }
    }

    pub fn can_detach(&self) -> bool {
        self.sessions.len() > 1
    }

    /// Return true when the window has no panes left to display.
    pub fn remove_tab(&mut self, pane: pane_grid::Pane, entity: segmented_button::Entity) -> bool {
        let Some(tabs) = self.panes.get_mut(pane) else {
            return false;
        };
        let Some(position) = tabs.position(entity) else {
            return false;
        };
        self.sessions
            .retain(|_, location| *location != (pane, entity));
        if tabs.active() == entity {
            tabs.activate_position(if position == 0 { 1 } else { position - 1 });
        }
        tabs.remove(entity);
        if tabs.iter().next().is_none() {
            let Some((_, sibling)) = self.panes.close(pane) else {
                return true;
            };
            self.terminal_ids.remove(&pane);
            self.tab_bounds.get_mut().remove(&pane);
            if self.focus == pane {
                self.set_focus(sibling);
            }
        }
        false
    }

    pub fn active_session(&self) -> Option<u64> {
        self.session_at(self.focus, self.active()?.active())
    }

    pub fn session_at(
        &self,
        pane: pane_grid::Pane,
        entity: segmented_button::Entity,
    ) -> Option<u64> {
        self.sessions
            .iter()
            .find_map(|(&id, &location)| (location == (pane, entity)).then_some(id))
    }

    /// Move the existing PTY and scrollback. Return whether the source is empty.
    /// A missing destination grid means another pane in this window.
    pub fn move_active_to(
        &mut self,
        destination: Option<&mut Self>,
        target: pane_grid::Pane,
    ) -> Option<bool> {
        let tabs = self.active()?;
        let entity = tabs.active();
        let session = self.active_session()?;
        let terminal = tabs.data::<TerminalHandle>(entity)?.clone();
        let title = tabs.text(entity)?.to_owned();
        destination.as_deref().unwrap_or(self).panes.get(target)?;
        let empty = self.remove_tab(self.focus, entity);
        let destination = destination.unwrap_or(self);
        let target_tabs = destination.panes.get_mut(target)?;
        let new_entity = target_tabs.insert().text(title).closable().activate().id();
        target_tabs.data_set(new_entity, terminal);
        destination.sessions.insert(session, (target, new_entity));
        destination.set_focus(target);
        Some(empty)
    }

    pub fn active(&self) -> Option<&TabModel> {
        self.panes.get(self.focus)
    }
    pub fn active_mut(&mut self) -> Option<&mut TabModel> {
        self.panes.get_mut(self.focus)
    }
    pub fn set_focus(&mut self, pane: pane_grid::Pane) {
        self.focus = pane;
        self.update_terminal_focus();
    }
    pub fn focused(&self) -> pane_grid::Pane {
        self.focus
    }

    pub fn update_terminal_focus(&self) {
        for (pane, tab_model) in self.panes.panes.iter() {
            let entity = tab_model.active();
            if let Some(terminal) = tab_model.data::<TerminalHandle>(entity) {
                let mut terminal = terminal.lock().unwrap();
                terminal.set_focused(self.focus == *pane);
                terminal.update();
            }
        }
    }
    pub fn unfocus_all_terminals(&self) {
        for tab_model in self.panes.panes.values() {
            let entity = tab_model.active();
            if let Some(terminal) = tab_model.data::<TerminalHandle>(entity) {
                let mut terminal = terminal.lock().unwrap();
                terminal.set_focused(false);
                terminal.update();
            }
        }
    }
}

#[derive(Debug, PartialEq, Eq, Hash, Clone)]
pub struct Metadata {
    pub bg: cosmic_text::Color,
    pub underline_color: cosmic_text::Color,
    pub flags: Flags,
}

impl Metadata {
    fn new(bg: cosmic_text::Color, underline_color: cosmic_text::Color) -> Self {
        let flags = Flags::empty();
        Self {
            bg,
            underline_color,
            flags,
        }
    }

    fn with_underline_color(self, underline_color: cosmic_text::Color) -> Self {
        Self {
            underline_color,
            ..self
        }
    }

    fn with_flags(self, flags: Flags) -> Self {
        Self { flags, ..self }
    }
}

pub struct Terminal {
    pub graphics: Frame,
    pub context_menu: Option<MenuState>,
    pub metadata_set: IndexSet<Metadata>,
    pub needs_update: bool,
    pub profile_id_opt: Option<ProfileId>,
    pub tab_title_override: Option<String>,
    pub term: Arc<FairMutex<Screen>>,
    url_regex_search: RegexSearch,
    regex_matches: OnceCell<Vec<Match>>,
    pub active_regex_match: Option<Match>,
    pub active_hyperlink_id: Option<String>,
    bold_font_weight: Weight,
    buffer: Arc<Buffer>,
    cached_cursor_line: Option<Line>,
    is_focused: bool,
    colors: Colors,
    default_attrs: Attrs<'static>,
    dim_font_weight: Weight,
    mouse_reporter: MouseReporter,
    notifier: Notifier,
    wakeup_pending: Arc<AtomicBool>,
    mouse_tracking: Arc<AtomicBool>,
    search_regex_opt: Option<RegexSearch>,
    search_value: String,
    shell_pid: Option<u32>,
    size: Size,
    use_bright_bold: bool,
    zoom_adj: i8,
}

impl Terminal {
    //TODO: error handling
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        session: u64,
        event_tx: mpsc::UnboundedSender<(u64, Event)>,
        options: Options,
        app_config: &AppConfig,
        colors: Colors,
        profile_id_opt: Option<ProfileId>,
        tab_title_override: Option<String>,
    ) -> Result<Self, io::Error> {
        let font_stretch = app_config.typed_font_stretch();
        let font_weight = app_config.font_weight;
        let dim_font_weight = app_config.dim_font_weight;
        let bold_font_weight = app_config.bold_font_weight;
        let use_bright_bold = app_config.use_bright_bold;

        let metrics = app_config.metrics(0);

        let default_bg = convert_color(&colors, Color::Named(NamedColor::Background));
        let default_fg = convert_color(&colors, Color::Named(NamedColor::Foreground));

        let mut metadata_set = IndexSet::new();
        let default_metada = Metadata::new(default_bg, default_fg);
        let (default_metada_idx, _) = metadata_set.insert_full(default_metada);

        //TODO: set color to default fg
        let default_attrs = Attrs::new()
            .family(Family::Monospace)
            .weight(Weight(font_weight))
            .stretch(font_stretch)
            .color(default_fg)
            .metadata(default_metada_idx);

        let mut buffer = Buffer::new_empty(metrics);

        let (cell_width, cell_height) = {
            let mut font_system = font_system().write().unwrap();
            let font_system = font_system.raw();
            buffer.set_wrap(Wrap::None);

            // Use size of space to determine cell size
            buffer.set_text(" ", &default_attrs, Shaping::Advanced, None);
            let layout = buffer.line_layout(font_system, 0).unwrap();
            let w = layout[0].w;
            buffer.set_monospace_width(Some(w));
            (w, metrics.line_height)
        };

        let size = Size {
            width: (80.0 * cell_width).ceil() as u32,
            height: (24.0 * cell_height).ceil() as u32,
            cell_width,
            cell_height,
        };
        let wakeup_pending = Arc::new(AtomicBool::new(false));
        let event_proxy = EventProxy::new(session, event_tx, wakeup_pending.clone());
        let term = Arc::new(FairMutex::new(Screen::new(
            size.into(),
            event_proxy.clone(),
            100_000,
            &colors,
        )?));
        let pty = tty::open(&options, size.into())?;
        let shell_pid = Some(pty.child.id());
        let mouse_tracking = term.lock().mouse_tracking();
        let notifier = crate::pty::spawn(pty, term.clone(), event_proxy, options.drain_on_exit)?;
        Ok(Self {
            graphics: Frame::default(),
            active_regex_match: None,
            active_hyperlink_id: None,
            url_regex_search: url_regex_search(),
            regex_matches: OnceCell::new(),
            bold_font_weight: Weight(bold_font_weight),
            buffer: Arc::new(buffer),
            cached_cursor_line: None,
            colors,
            context_menu: None,
            default_attrs,
            dim_font_weight: Weight(dim_font_weight),
            metadata_set,
            mouse_reporter: Default::default(),
            needs_update: true,
            notifier,
            wakeup_pending,
            mouse_tracking,
            profile_id_opt,
            search_regex_opt: None,
            search_value: String::new(),
            shell_pid,
            size,
            tab_title_override,
            term,
            use_bright_bold,
            zoom_adj: Default::default(),
            is_focused: true,
        })
    }

    pub fn buffer_weak(&self) -> Weak<Buffer> {
        Arc::downgrade(&self.buffer)
    }

    /// Get the internal [`Buffer`]
    pub fn with_buffer<F: FnOnce(&Buffer) -> T, T>(&self, f: F) -> T {
        f(&self.buffer)
    }

    /// Get the internal [`Buffer`], mutably
    pub fn with_buffer_mut<F: FnOnce(&mut Buffer) -> T, T>(&mut self, f: F) -> T {
        f(Arc::make_mut(&mut self.buffer))
    }

    pub fn colors(&self) -> &Colors {
        &self.colors
    }

    pub fn default_attrs(&self) -> &Attrs<'static> {
        &self.default_attrs
    }

    pub fn size(&self) -> Size {
        self.size
    }

    pub fn zoom_adj(&self) -> i8 {
        self.zoom_adj
    }

    pub fn set_zoom_adj(&mut self, value: i8) {
        self.zoom_adj = value;
    }

    fn set_focused(&mut self, is_focused: bool) {
        let focus_changed = self.is_focused != is_focused;
        self.is_focused = is_focused;

        if focus_changed {
            if !is_focused {
                self.term.lock().reset_keys();
            }
            let report_focus = self.term.lock().mode().contains(TermMode::FOCUS_IN_OUT);
            if report_focus {
                const FOCUS_IN: &[u8] = b"\x1b[I";
                const FOCUS_OUT: &[u8] = b"\x1b[O";

                let input = if is_focused { FOCUS_IN } else { FOCUS_OUT };
                self.input_no_scroll(input);
            }
        }
    }

    pub fn redraw(&self) -> bool {
        self.buffer.redraw()
    }

    pub fn set_redraw(&mut self, redraw: bool) {
        self.with_buffer_mut(|buffer| buffer.set_redraw(redraw));
    }

    pub fn mouse_tracking(&self) -> bool {
        self.mouse_tracking.load(Ordering::Acquire)
    }

    pub fn ack_wakeup(&self) {
        self.wakeup_pending.store(false, Ordering::Release)
    }

    pub fn input_no_scroll<I: Into<Cow<'static, [u8]>>>(&self, input: I) {
        self.notifier.notify(input);
    }

    pub fn working_directory(&self) -> Option<PathBuf> {
        #[cfg(target_os = "linux")]
        {
            let shell_pid = self.shell_pid?;
            fs::read_link(format!("/proc/{shell_pid}/cwd")).ok()
        }

        #[cfg(not(target_os = "linux"))]
        {
            None
        }
    }

    pub fn input_scroll<I: Into<Cow<'static, [u8]>>>(&self, input: I) {
        self.input_no_scroll(input);
        self.scroll(TerminalScroll::Bottom);
    }

    pub fn paste(&self, value: String) {
        // This code is ported from alacritty
        let bracketed_paste = {
            let term = self.term.lock();
            term.mode().contains(TermMode::BRACKETED_PASTE)
        };
        if bracketed_paste {
            self.input_no_scroll(&b"\x1b[200~"[..]);
            self.input_no_scroll(value.replace('\x1b', "").into_bytes());
            self.input_scroll(&b"\x1b[201~"[..]);
        } else {
            // In non-bracketed (ie: normal) mode, terminal applications cannot distinguish
            // pasted data from keystrokes.
            // In theory, we should construct the keystrokes needed to produce the data we are
            // pasting... since that's neither practical nor sensible (and probably an impossible
            // task to solve in a general way), we'll just replace line breaks (windows and unix
            // style) with a single carriage return (\r, which is what the Enter key produces).
            self.input_scroll(value.replace("\r\n", "\r").replace('\n', "\r").into_bytes());
        }
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        if width != self.size.width || height != self.size.height {
            let instant = Instant::now();

            // Clamp dimensions to ensure at least 1 row and 1 column,
            // Ghostty requires nonzero dimensions.
            let min_width = self.size.cell_width.ceil() as u32;
            let min_height = self.size.cell_height.ceil() as u32;
            self.size.width = width.max(min_width);
            self.size.height = height.max(min_height);

            if self.term.lock().resize(self.size.into()) {
                self.notifier.on_resize(self.size.into());
            } else {
                log::warn!("Ghostty could not resize the terminal");
            }

            self.with_buffer_mut(|buffer| {
                buffer.set_size(Some(width as f32), Some(height as f32));
            });

            self.needs_update = true;

            log::debug!("resize {:?}", instant.elapsed());
        }
    }

    pub fn scroll(&self, scroll: TerminalScroll) {
        self.term.lock().scroll_display(scroll);
    }

    pub fn scroll_to(&self, ratio: f32) {
        let mut term = self.term.lock();
        let (history, offset) = term.bar();
        let rows = self.size.screen_lines();
        let target = (((history + rows) as f32 * (1. - ratio)) as usize).saturating_sub(rows);
        term.scroll_display(TerminalScroll::Delta(target as i32 - offset as i32));
    }

    pub fn scrollbar(&self) -> Option<(f32, f32)> {
        let (history, offset) = self.term.lock().bar();
        let rows = self.size.screen_lines();
        let total = (history + rows) as f32;
        let start = history - offset;
        (history > 0).then(|| (start as f32 / total, (start + rows) as f32 / total))
    }

    pub fn search(&mut self, value: &str, forwards: bool) {
        if self.search_value != value {
            let Ok(re) = regex::RegexBuilder::new(value)
                .case_insensitive(!value.chars().any(char::is_uppercase))
                .build()
            else {
                return;
            };
            self.search_value = value.to_owned();
            self.search_regex_opt = Some(re);
            self.term.lock().selection = None;
        }
        if let Some(re) = &self.search_regex_opt {
            self.term.lock().search(re, forwards);
        }
        self.update();
    }

    pub fn select_all(&mut self) {
        self.term.lock().select_all();
        self.update();
    }

    pub fn set_config(
        &mut self,
        config: &AppConfig,
        color_scheme_kind: ColorSchemeKind,
        themes: &HashMap<(String, ColorSchemeKind), Colors>,
    ) {
        let mut update_cell_size = false;
        let mut update = false;
        let zoom_adj = self.zoom_adj;
        if self.default_attrs.stretch != config.typed_font_stretch() {
            self.default_attrs = self
                .default_attrs
                .clone()
                .stretch(config.typed_font_stretch());
            update_cell_size = true;
        }

        if self.default_attrs.weight.0 != config.font_weight {
            self.default_attrs = self
                .default_attrs
                .clone()
                .weight(Weight(config.font_weight));
            update_cell_size = true;
        }

        if self.dim_font_weight.0 != config.dim_font_weight {
            self.dim_font_weight = Weight(config.dim_font_weight);
            update_cell_size = true;
        }

        if self.bold_font_weight.0 != config.bold_font_weight {
            self.bold_font_weight = Weight(config.bold_font_weight);
            update_cell_size = true;
        }

        if self.use_bright_bold != config.use_bright_bold {
            self.use_bright_bold = config.use_bright_bold;
            update_cell_size = true;
        }

        let metrics = config.metrics(zoom_adj);
        if metrics != self.buffer.metrics() {
            self.with_buffer_mut(|buffer| buffer.set_metrics(metrics));
            update_cell_size = true;
        }

        if let Some(colors) =
            themes.get(&config.syntax_theme(color_scheme_kind, self.profile_id_opt))
        {
            let mut changed = false;
            for i in 0..COLOR_COUNT {
                if self.colors[i] != colors[i] {
                    self.colors[i] = colors[i];
                    changed = true;
                }
            }
            if changed {
                self.term.lock().set_colors(&self.colors);
                update = true;
            }
        }

        // NOTE: this is done on every set_config because the changed boolean above does not capture
        // WINDOW_BG changes
        let default_colors_updated = self.update_default_colors(config);

        if update || default_colors_updated {
            self.cached_cursor_line = None;
        }
        if update_cell_size {
            self.update_cell_size();
        } else if update || default_colors_updated {
            self.update();
        }
    }

    pub fn update_default_colors(&mut self, config: &AppConfig) -> bool {
        let default_bg = convert_color(&self.colors, Color::Named(NamedColor::Background));
        let default_fg = convert_color(&self.colors, Color::Named(NamedColor::Foreground));

        let new_default_metadata = Metadata::new(default_bg, default_fg);
        let curr_metada_idx = self.default_attrs().metadata;

        let updated = new_default_metadata != self.metadata_set[curr_metada_idx];

        if updated {
            self.cached_cursor_line = None;
            self.metadata_set.clear();
            let (default_metadata_idx, _) = self.metadata_set.insert_full(new_default_metadata);

            self.default_attrs = Attrs::new()
                .family(Family::Monospace)
                .weight(Weight(config.font_weight))
                .stretch(config.typed_font_stretch())
                .color(default_fg)
                .metadata(default_metadata_idx);
        }

        updated
    }

    pub fn update_cell_size(&mut self) {
        self.cached_cursor_line = None;
        let default_attrs = self.default_attrs.clone();
        let (cell_width, cell_height) = {
            let mut font_system = font_system().write().unwrap();
            self.with_buffer_mut(|buffer| {
                buffer.set_wrap(Wrap::None);

                // Use size of space to determine cell size
                buffer.set_text(" ", &default_attrs, Shaping::Advanced, None);
                let layout = buffer.line_layout(font_system.raw(), 0).unwrap();
                let w = layout[0].w;
                buffer.set_monospace_width(Some(w));
                (w, buffer.metrics().line_height)
            })
        };

        let old_size = self.size;
        self.size = Size {
            width: 0,
            height: 0,
            cell_width,
            cell_height,
        };
        self.resize(old_size.width, old_size.height);

        self.update();
    }

    pub fn update_if_needed(&mut self) {
        if self.needs_update {
            self.update();
            self.needs_update = false;
        }
    }

    pub fn update(&mut self) -> bool {
        self.ack_wakeup();
        // LEFT‑TO‑RIGHT ISOLATE character.
        // This will be added to the beginning of lines to force the shaper to treat detected RTL
        // lines as LTR. RTL text would still be rendered correctly. But this fixes the wrong
        // behavior of it being aligned to the right.
        const LRI: char = '\u{2066}';

        let instant = Instant::now();

        {
            let buffer = Arc::make_mut(&mut self.buffer);
            let mut term = self.term.lock();
            self.graphics = term.refresh(self.size);
            self.regex_matches.take();
            let selection = term.selected();
            let overlays = selection.is_some()
                || self.active_regex_match.is_some()
                || self.active_hyperlink_id.is_some();
            let rows = term.display_rows().len();
            // Reused lines reference metadata by index. Compact only when rebuilding
            // all lines, including after a true-color workload grows the palette.
            let previous = self.cached_cursor_line;
            let rebuild = previous.is_none()
                || overlays
                || buffer.lines.len() != rows
                || self.metadata_set.len() > 4096;
            if rebuild {
                self.metadata_set.truncate(1);
            }
            self.cached_cursor_line = (!overlays).then_some(term.cursor.point.line);
            let mut text = String::new();
            let mut attrs_list = AttrsList::new(&self.default_attrs);
            for (line_i, (line, dirty, cells)) in term.display_rows().enumerate() {
                if !rebuild && !dirty && Some(line) != previous && line != term.cursor.point.line {
                    continue;
                }
                text.clear();
                text.push(LRI);
                attrs_list.clear_spans();
                // Default padding is already painted by the widget background.
                // Keep the grid intact for mouse hit testing, copying and search.
                let cells = if overlays {
                    cells
                } else {
                    let end = cells
                        .iter()
                        .rposition(|c| *c != crate::screen::Cell::default())
                        .map_or(0, |i| i + 1);
                    let cursor_end = if line == term.cursor.point.line
                        && self.is_focused
                        && term.cursor.shape == CursorShape::Block
                    {
                        term.cursor.point.column.0 + 1
                    } else {
                        0
                    };
                    &cells[..end.max(cursor_end).min(cells.len())]
                };
                for (column, cell) in cells.iter().enumerate() {
                    let point = Point::new(line, Column(column));
                    //TODO: skip leading spacer?
                    if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                        // Skip wide spacers (cells after wide characters)
                        continue;
                    }

                    let start = text.len();
                    text.push(match cell.c {
                        '\t' => ' ',
                        c => c,
                    });
                    if let Some(zerowidth) = cell.zerowidth() {
                        for &c in zerowidth {
                            text.push(c);
                        }
                    }
                    // Plain text already inherits these attributes from the line.
                    // Avoid resolving colors and interning identical metadata per cell.
                    if !overlays
                        && point != term.cursor.point
                        && cell.flags.is_empty()
                        && cell.fg == Color::Named(NamedColor::Foreground)
                        && cell.bg == Color::Named(NamedColor::Background)
                        && cell.underline.is_none()
                    {
                        continue;
                    }
                    let mut attrs = self.default_attrs.clone();

                    let cell_fg = if cell.flags.contains(Flags::DIM) {
                        as_dim(cell.fg)
                    } else if self.use_bright_bold && cell.flags.contains(Flags::BOLD) {
                        as_bright(cell.fg)
                    } else {
                        cell.fg
                    };

                    let (mut fg, mut bg) = if cell.flags.contains(Flags::INVERSE) {
                        (
                            convert_color(&self.colors, cell.bg),
                            convert_color(&self.colors, cell_fg),
                        )
                    } else {
                        (
                            convert_color(&self.colors, cell_fg),
                            convert_color(&self.colors, cell.bg),
                        )
                    };

                    if cell.flags.contains(Flags::HIDDEN) {
                        fg = bg;
                    }

                    // Change color if cursor
                    if point == term.cursor.point
                        && term.cursor.shape == CursorShape::Block
                        && self.is_focused
                    {
                        //Use specific cursor color if requested
                        if let Some(cursor) = term.cursor.color.or(self.colors[NamedColor::Cursor])
                        {
                            fg = bg;
                            bg = convert_color(&self.colors, Color::Spec(cursor));
                        } else {
                            mem::swap(&mut fg, &mut bg);
                        }
                        let fg_rgb = Rgb {
                            r: fg.r(),
                            g: fg.g(),
                            b: fg.b(),
                        };
                        let bg_rgb = Rgb {
                            r: bg.r(),
                            g: bg.g(),
                            b: bg.b(),
                        };
                        let contrast = fg_rgb.contrast(bg_rgb);
                        if contrast < MIN_CURSOR_CONTRAST {
                            fg = convert_color(&self.colors, Color::Named(NamedColor::Background));
                            bg = convert_color(&self.colors, Color::Named(NamedColor::Foreground));
                        }
                    }

                    // Change color if selected
                    if selection
                        .as_ref()
                        .is_some_and(|range| range.contains(&point))
                    {
                        mem::swap(&mut fg, &mut bg);
                    }

                    // Convert foreground to linear
                    attrs = attrs.color(fg);

                    let underline_color = cell
                        .underline
                        .map(|c| convert_color(&self.colors, c))
                        .unwrap_or(fg);

                    let mut flags = cell.flags;

                    if let Some(active_match) = &self.active_regex_match
                        && active_match.contains(&point)
                    {
                        flags |= Flags::UNDERLINE;
                    }
                    if let Some(active_id) = &self.active_hyperlink_id {
                        let mut matches_active =
                            cell.hyperlink().is_some_and(|link| link == active_id);
                        if !matches_active
                            && cell.flags.intersects(
                                Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER,
                            )
                            && point.column.0 > 0
                        {
                            matches_active = term
                                .cell(Point::new(point.line, Column(point.column.0 - 1)))
                                .and_then(|cell| cell.hyperlink())
                                .is_some_and(|link| link == active_id);
                        }
                        if matches_active {
                            flags |= Flags::UNDERLINE;
                        }
                    }

                    let metadata = Metadata::new(bg, fg)
                        .with_flags(flags)
                        .with_underline_color(underline_color);
                    let (meta_idx, _) = self.metadata_set.insert_full(metadata);
                    attrs = attrs.metadata(meta_idx);

                    //TODO: more flags
                    if cell.flags.contains(Flags::BOLD) {
                        attrs = attrs.weight(self.bold_font_weight);
                    } else if cell.flags.contains(Flags::DIM) {
                        // if DIM and !BOLD
                        attrs = attrs.weight(self.dim_font_weight);
                    }
                    if cell.flags.contains(Flags::ITALIC) {
                        //TODO: automatically use fake italic
                        attrs = attrs.cache_key_flags(CacheKeyFlags::FAKE_ITALIC);
                    }
                    if attrs != attrs_list.defaults() {
                        attrs_list.add_span(start..text.len(), &attrs);
                    }
                }
                if line_i == buffer.lines.len() {
                    buffer.lines.push(BufferLine::new(
                        "",
                        LineEnding::default(),
                        AttrsList::new(&self.default_attrs),
                        Shaping::Advanced,
                    ));
                    buffer.set_redraw(true);
                }
                if buffer.lines[line_i].set_text(&text, LineEnding::default(), attrs_list.clone()) {
                    buffer.set_redraw(true);
                }
            }
            drop(term);
            if buffer.lines.len() > rows {
                buffer.lines.truncate(rows);
                buffer.set_redraw(true);
            }

            // Shape and trim shape run cache
            {
                let mut font_system = font_system().write().unwrap();
                buffer.shape_until_scroll(font_system.raw(), true);
                font_system.raw().shape_run_cache.trim(1024);
            }
        }

        log::debug!("buffer update {:?}", instant.elapsed());

        self.buffer.redraw()
    }

    // Most frames have no link interaction. Resolve URLs on the first hit
    // test for this viewport and share the result across mouse events.
    pub fn url_at(&self, location: Point) -> Option<Match> {
        self.regex_matches
            .get_or_init(|| self.term.lock().urls(&self.url_regex_search))
            .iter()
            .find(|bounds| bounds.contains(&location))
            .cloned()
    }

    pub fn viewport_to_point(&self, point: Point<usize>) -> Point {
        let term = self.term.lock();
        Point::new(Line(point.line as i32 - term.bar().1 as i32), point.column)
    }

    pub fn report_mouse(
        &mut self,
        event: cosmic::iced::Event,
        modifiers: &cosmic::iced::keyboard::Modifiers,
        x: u32,
        y: u32,
    ) {
        let term_lock = self.term.lock();
        let mode = term_lock.mode();

        #[allow(clippy::collapsible_else_if)]
        if mode.contains(TermMode::SGR_MOUSE) {
            if let Some(code) = self.mouse_reporter.sgr_mouse_code(event, modifiers, x, y) {
                self.input_no_scroll(code)
            }
        } else {
            if let Some(code) = self.mouse_reporter.normal_mouse_code(
                event,
                modifiers,
                mode.contains(TermMode::UTF8_MOUSE),
                x,
                y,
            ) {
                self.input_no_scroll(code)
            }
        }
    }

    pub fn scroll_mouse(
        &mut self,
        delta: ScrollDelta,
        modifiers: &cosmic::iced::keyboard::Modifiers,
        x: u32,
        y: u32,
    ) {
        let is_sgr = self.term.lock().mode().contains(TermMode::SGR_MOUSE);

        if is_sgr {
            let codes = self.mouse_reporter.sgr_mouse_wheel_scroll(
                self.size().cell_width,
                self.size().cell_height,
                delta,
                modifiers,
                x,
                y,
            );

            for code in codes {
                self.notifier.notify(code);
            }
        } else {
            self.scroll_as_arrows(delta);
        }
    }

    pub fn scroll_as_arrows(&mut self, delta: ScrollDelta) {
        let cell_width = self.size().cell_width;
        let cell_height = self.size().cell_height;
        let (_, lines_y) = self
            .mouse_reporter
            .accumulate_scroll(delta, cell_width, cell_height);
        let is_app_cursor = self.term.lock().mode().contains(TermMode::APP_CURSOR);
        let (up, down) = if is_app_cursor {
            (&b"\x1BOA"[..], &b"\x1BOB"[..])
        } else {
            (&b"\x1B[A"[..], &b"\x1B[B"[..])
        };
        const SCROLL_SPEED: u32 = 3;
        for _ in 0..(lines_y.unsigned_abs() * SCROLL_SPEED) {
            if lines_y > 0 {
                self.input_no_scroll(up)
            } else if lines_y < 0 {
                self.input_no_scroll(down)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cosmic::iced::window;

    #[test]
    fn incremental_lines_match_a_full_rebuild() {
        let (tx, _rx) = mpsc::unbounded_channel();
        let mut t = Terminal::new(
            1,
            tx,
            Options {
                shell: Some(tty::Shell::new(
                    "/bin/sh".into(),
                    vec!["-c".into(), "read -r line".into()],
                )),
                ..Default::default()
            },
            &AppConfig::default(),
            Colors::default(),
            None,
            None,
        )
        .unwrap();
        t.resize(400, 180);
        let snapshot = |t: &Terminal| {
            t.buffer
                .lines
                .iter()
                .map(|line| {
                    line.text()
                        .char_indices()
                        .map(|(i, c)| {
                            let a = line.attrs_list().get_span(i);
                            (c, a.color_opt, t.metadata_set[a.metadata].clone())
                        })
                        .collect::<Vec<_>>()
                })
                .collect::<Vec<_>>()
        };
        for input in [
            "\x1b[H\x1b[41mred   \x1b[0m\x1b[3;9H",
            "\x1b[2;3H猫e\u{301}",
            "\x1b[4;1H\x1b[44mblue\x1b[0m",
            "\x1b[1;1H\x1b[2K",
            "\x1b[4;11H",
            "\x1b[?25l",
            "\x1b[2J",
        ] {
            t.term.lock().write(input.as_bytes());
            t.update();
            let partial = snapshot(&t);
            if input.starts_with("\x1b[H") {
                assert!(t.buffer.lines[0].text().ends_with("red   "));
                assert!(t.buffer.lines[2].text().ends_with("         "));
            }
            t.cached_cursor_line = None;
            t.update();
            assert_eq!(snapshot(&t), partial, "{input:?}");
        }
        let start = Point::new(Line(0), Column(0));
        t.term.lock().write(b"\x1b[Hhttps://example.org");
        t.update();
        assert!(t.regex_matches.get().is_none());
        assert!(t.url_at(start).is_some());
        t.select_all();
        t.term.lock().selection = None;
        t.update();
        let cleared = snapshot(&t);
        t.cached_cursor_line = None;
        t.update();
        assert_eq!(snapshot(&t), cleared);
        t.term.lock().write(b"\x1b[2J");
        t.update();
        assert!(t.url_at(start).is_none());
    }

    #[test]
    fn closing_a_background_pane_keeps_the_focused_session() {
        let mut grid = TerminalPaneGrid::new(window::Id::unique());
        let first = grid.focused();
        let a = grid.active_mut().unwrap().insert().activate().id();
        let (second, _) = grid
            .panes
            .split(pane_grid::Axis::Vertical, first, TabModel::default())
            .unwrap();
        let b = grid.panes.get_mut(second).unwrap().insert().activate().id();
        // Entity IDs are local to each tab model.
        grid.sessions.insert(1, (first, a));
        grid.sessions.insert(2, (second, b));
        assert!(grid.can_detach());
        assert!(!grid.remove_tab(second, b));
        assert_eq!(grid.focused(), first);
        assert_eq!(grid.sessions.get(&1), Some(&(first, a)));
        assert!(!grid.can_detach());
    }

    #[cfg(unix)]
    #[test]
    fn round_trip_preserves_terminal_and_routes_events_to_new_tab() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let terminal = Terminal::new(
            2,
            tx,
            Options {
                shell: Some(tty::Shell::new("/bin/sh".into(), vec!["-c".into(),
                    r#"read -r word; printf '\033]2;detached\007\033_Ga=T,f=24,i=3,s=1,v=1,c=2,r=1,q=2;/wAA\033\\'; read -r done"#.into()
                ])),
                ..Default::default()
            },
            &AppConfig::default(),
            Colors::default(),
            None,
            None,
        )
        .unwrap();
        let handle = TerminalHandle::new(Mutex::new(terminal));
        let mut main = TerminalPaneGrid::new(window::Id::unique());
        let mut detached = TerminalPaneGrid::new(window::Id::unique());
        let origin = main.focused();
        let target = detached.focused();
        let tabs = main.active_mut().unwrap();
        let a = tabs.insert().activate().id();
        let b = tabs.insert().text("running").activate().id();
        tabs.data_set(b, handle.clone());
        main.sessions.insert(1, (origin, a));
        main.sessions.insert(2, (origin, b));

        assert_eq!(
            main.move_active_to(Some(&mut detached), target),
            Some(false)
        );
        assert_eq!(main.active().unwrap().active(), a);
        assert!(!main.sessions.contains_key(&2));
        assert_eq!(
            detached.sessions[&2],
            (target, detached.active().unwrap().active())
        );

        // Exercise the real transport after moving the running session.
        handle.lock().unwrap().input_no_scroll(b"hello\n".to_vec());
        let until = Instant::now() + std::time::Duration::from_secs(5);
        let mut got_title = false;
        loop {
            while let Ok((session, event)) = rx.try_recv() {
                assert_eq!(session, 2);
                if matches!(event,Event::Title(ref title) if title=="detached") {
                    got_title = true;
                }
            }
            let ready = {
                let mut terminal = handle.lock().unwrap();
                terminal.update();
                got_title && !terminal.graphics.is_empty()
            };
            if ready {
                break;
            }
            assert!(
                Instant::now() < until,
                "missing title or image in detached tab"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(detached.move_active_to(Some(&mut main), origin), Some(true));
        assert!(detached.sessions.is_empty());
        let tabs = main.active().unwrap();
        let moved = tabs.active();
        assert_ne!(moved, b);
        assert_eq!(main.sessions[&2], (origin, moved));
        assert_eq!(tabs.text(moved), Some("running"));
        assert!(TerminalHandle::ptr_eq(
            tabs.data::<TerminalHandle>(moved).unwrap(),
            &handle
        ));
        let mut terminal = handle.lock().unwrap();
        terminal.update();
        assert!(!terminal.graphics.is_empty());
        terminal.input_no_scroll(b"done\n".to_vec());
        let until = Instant::now() + std::time::Duration::from_secs(5);
        loop {
            if let Ok((2, Event::Exit)) = rx.try_recv() {
                break;
            }
            assert!(
                Instant::now() < until,
                "missing shell exit after reattaching"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
}
