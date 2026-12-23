//! Per-session Kitty graphics. Ghostty mirrors the PTY so it can resolve
//! placements against the terminal grid, including alternate screens.
use crate::terminal::{EventProxy, Size};
use alacritty_terminal::{
    event::{Event, EventListener, OnResize, WindowSize},
    tty::{ChildEvent, EventedPty, EventedReadWrite, Pty},
};
use cosmic::iced::core::{
    Rectangle,
    image::{Handle, Image, Renderer as _},
    renderer::Renderer as _,
};
use polling::{PollMode, Poller};
use std::{
    collections::HashMap,
    ffi::c_void,
    io::{self, Read},
    ptr::NonNull,
    sync::{Arc, Mutex, OnceLock},
};

#[repr(C)]
#[derive(Default, Clone, Copy, PartialEq, Eq)]
struct Cursor {
    history: u64,
    x: u16,
    y: u16,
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

type Raw = *mut c_void;
unsafe extern "C" {
    fn ct_init() -> bool;
    fn ct_new(ctx: Raw, cols: u16, rows: u16) -> Raw;
    fn ct_free(g: Raw);
    fn ct_resize(g: Raw, cols: u16, rows: u16, width: u16, height: u16);
    fn ct_write(g: Raw, bytes: *const u8, len: usize);
    fn ct_cursor(g: Raw) -> Cursor;
    fn ct_frame(g: Raw, offset: usize) -> bool;
    fn ct_next(g: Raw, p: *mut Placement) -> bool;
}

// Called synchronously by Ghostty. The boxed event proxy outlives the terminal.
#[unsafe(no_mangle)]
unsafe extern "C" fn ct_reply(ctx: Raw, bytes: *const u8, len: usize) {
    let proxy = unsafe { &*ctx.cast::<EventProxy>() };
    let bytes = unsafe { std::slice::from_raw_parts(bytes, len) };
    if let Ok(reply) = std::str::from_utf8(bytes) {
        proxy.send_event(Event::PtyWrite(reply.to_owned()));
    }
}

struct State {
    raw: NonNull<c_void>,
    _events: Box<EventProxy>,
    seen_graphics: bool,
    cache: HashMap<(u32, u64), Handle>,
}

// The terminal has no thread affinity. All accesses, including destruction,
// are exclusive and the renderer only receives owned handles.
unsafe impl Send for State {}
impl Drop for State {
    fn drop(&mut self) {
        unsafe { ct_free(self.raw.as_ptr()) };
    }
}

#[derive(Clone)]
pub struct Graphics(Arc<Mutex<State>>);

impl Graphics {
    pub fn new(size: WindowSize, events: EventProxy) -> io::Result<Self> {
        static INIT: OnceLock<bool> = OnceLock::new();
        if !*INIT.get_or_init(|| unsafe { ct_init() }) {
            return Err(io::Error::other("Ghostty PNG callback unavailable"));
        }
        let mut events = Box::new(events);
        let raw = NonNull::new(unsafe {
            ct_new((&raw mut *events).cast(), size.num_cols, size.num_lines)
        })
        .ok_or_else(|| io::Error::other("cannot initialize Ghostty graphics"))?;
        let graphics = Self(Arc::new(Mutex::new(State {
            raw,
            _events: events,
            seen_graphics: false,
            cache: HashMap::new(),
        })));
        graphics.resize(size);
        Ok(graphics)
    }

    fn resize(&self, size: WindowSize) {
        let state = self.0.lock().unwrap();
        unsafe {
            ct_resize(
                state.raw.as_ptr(),
                size.num_cols.max(1),
                size.num_lines.max(1),
                size.cell_width.max(1),
                size.cell_height.max(1),
            );
        }
    }

    pub fn frame(&self, size: Size, offset: usize, viewport: Rectangle) -> Frame {
        let mut state = self.0.lock().unwrap();
        let raw = state.raw.as_ptr();
        let mut frame = Frame::default();
        if !state.seen_graphics || !unsafe { ct_frame(raw, offset) } {
            return frame;
        }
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
                .or_else(|| state.cache.get(&key))
                .cloned()
                .or_else(|| unsafe { p.copy_image() })
            else {
                continue;
            };
            visible.insert(key, handle.clone());
            frame.0.push((p.layer, handle, bounds, clip));
        }
        state.cache = visible;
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
    pub fn draw(&self, renderer: &mut cosmic::Renderer, layer: u32) {
        for (z, handle, bounds, clip) in &self.0 {
            if *z == layer {
                renderer.with_layer(*clip, |r| {
                    r.draw_image(Image::new(handle.clone()), *bounds, *clip);
                });
            }
        }
    }
}

// Alacritty ignores APC strings. Mirror only the cursor movement caused
// by Kitty commands, leaving all other escape handling to Alacritty.
#[derive(Default)]
struct Stream {
    prefix: u8,
    start: Option<Cursor>,
    pending: Vec<u8>,
}

impl Stream {
    fn feed(&mut self, state: &mut State, bytes: &[u8]) {
        let raw = state.raw.as_ptr();
        let mut start = 0;
        for (i, &byte) in bytes.iter().enumerate() {
            if self.prefix == 2 && byte == b'G' && self.start.is_none() {
                let part = &bytes[start..=i];
                unsafe { ct_write(raw, part.as_ptr(), part.len()) };
                self.start = Some(unsafe { ct_cursor(raw) });
                state.seen_graphics = true;
                self.pending.extend_from_slice(part);
                start = i + 1;
            } else if self.prefix == 1
                && byte == b'\\'
                && let Some(before) = self.start.take()
            {
                let part = &bytes[start..=i];
                unsafe { ct_write(raw, part.as_ptr(), part.len()) };
                self.pending.extend_from_slice(part);
                start = i + 1;
                let after = unsafe { ct_cursor(raw) };
                if after != before {
                    use std::io::Write;
                    let scroll = after.history.saturating_sub(before.history);
                    if scroll > 0 {
                        write!(self.pending, "\x1b[{scroll}S").unwrap();
                    }
                    write!(
                        self.pending,
                        "\x1b[{};{}H",
                        u32::from(after.y) + 1,
                        u32::from(after.x) + 1
                    )
                    .unwrap();
                }
            } else if matches!(byte, 0x18 | 0x1a) || (self.prefix == 1 && byte != b'\\') {
                self.start = None;
            }
            self.prefix = match (self.prefix, byte) {
                (_, 0x1b) => 1,
                (1, b'_') => 2,
                _ => 0,
            };
        }
        let tail = &bytes[start..];
        if !tail.is_empty() {
            unsafe { ct_write(raw, tail.as_ptr(), tail.len()) };
            self.pending.extend_from_slice(tail);
        }
    }
}

pub struct GraphicsPty {
    inner: Pty,
    graphics: Graphics,
    stream: Stream,
}

impl GraphicsPty {
    pub fn new(inner: Pty, graphics: Graphics) -> Self {
        Self {
            inner,
            graphics,
            stream: Stream::default(),
        }
    }
}

impl Read for GraphicsPty {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.stream.pending.is_empty() {
            let count = self.inner.reader().read(buf)?;
            let mut state = self.graphics.0.lock().unwrap();
            if self.stream.prefix == 0
                && self.stream.start.is_none()
                && !buf[..count].contains(&0x1b)
            {
                // Keep ordinary text on the original read buffer.
                unsafe { ct_write(state.raw.as_ptr(), buf.as_ptr(), count) };
                return Ok(count);
            }
            self.stream.feed(&mut state, &buf[..count]);
        }
        let count = self.stream.pending.len().min(buf.len());
        buf[..count].copy_from_slice(&self.stream.pending[..count]);
        self.stream.pending.drain(..count);
        Ok(count)
    }
}

impl OnResize for GraphicsPty {
    fn on_resize(&mut self, size: WindowSize) {
        self.graphics.resize(size);
        self.inner.on_resize(size);
    }
}

impl EventedPty for GraphicsPty {
    fn next_child_event(&mut self) -> Option<ChildEvent> {
        self.inner.next_child_event()
    }
}

impl EventedReadWrite for GraphicsPty {
    type Reader = Self;
    type Writer = <Pty as EventedReadWrite>::Writer;
    fn reader(&mut self) -> &mut Self {
        self
    }
    fn writer(&mut self) -> &mut Self::Writer {
        self.inner.writer()
    }
    unsafe fn register(
        &mut self,
        poll: &Arc<Poller>,
        event: polling::Event,
        mode: PollMode,
    ) -> io::Result<()> {
        unsafe { self.inner.register(poll, event, mode) }
    }
    fn reregister(
        &mut self,
        poll: &Arc<Poller>,
        event: polling::Event,
        mode: PollMode,
    ) -> io::Result<()> {
        self.inner.reregister(poll, event, mode)
    }
    fn deregister(&mut self, poll: &Arc<Poller>) -> io::Result<()> {
        self.inner.deregister(poll)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::mpsc;

    const SIZE: Size = Size {
        width: 80,
        height: 64,
        cell_width: 8.,
        cell_height: 16.,
    };
    const VIEW: Rectangle = Rectangle {
        x: 0.,
        y: 0.,
        width: 80.,
        height: 64.,
    };

    fn session() -> (Graphics, mpsc::UnboundedReceiver<(u64, Event)>) {
        let (tx, rx) = mpsc::unbounded_channel();
        (
            Graphics::new(SIZE.into(), EventProxy::new(1, tx, Arc::default())).unwrap(),
            rx,
        )
    }

    #[test]
    fn replies_to_split_queries_without_echoing_other_terminal_responses() {
        let (g, mut rx) = session();
        let mut stream = Stream::default();
        let input = b"hello\x1b_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA\x1b\\\x1b[c";
        for byte in input {
            stream.feed(&mut g.0.lock().unwrap(), &[*byte]);
        }
        assert_eq!(stream.pending, input);
        assert!(matches!(rx.try_recv(), Ok((1, Event::PtyWrite(s))) if s == "\x1b_Gi=31;OK\x1b\\"));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn image_tracks_scrollback_and_survives_alternate_screen() {
        let (g, _rx) = session();
        let mut stream = Stream::default();
        let mut write = |bytes: &[u8]| stream.feed(&mut g.0.lock().unwrap(), bytes);
        let frame = |offset| g.frame(SIZE, offset, VIEW);
        write(b"\x1b[3;4H\x1b_Ga=T,f=24,i=3,s=1,v=1,c=2,r=1;/wAA\x1b\\");
        let initial = frame(0);
        let (_, image, bounds, _) = &initial.0[0];
        assert_eq!(
            (bounds.x, bounds.y, bounds.width, bounds.height),
            (24., 32., 16., 16.)
        );
        assert!(matches!(image, Handle::Rgba {pixels, ..} if pixels.as_ref() == [255,0,0,255]));
        write(b"\x1b[4;1H\n");
        assert_eq!(frame(0).0[0].2.y, 16.);
        assert_eq!(frame(1).0[0].2.y, 32.);
        assert_eq!(frame(0).0[0].1.id(), image.id());
        write(b"\x1b[?1049h");
        assert!(frame(0).0.is_empty());
        write(b"\x1b[?1049l");
        assert_eq!(frame(0).0.len(), 1);
        write(b"\x1b_Ga=d,d=I,i=3\x1b\\");
        assert!(frame(0).0.is_empty());
    }

    #[test]
    fn chunked_rgba_moves_text_cursor_only_after_final_chunk() {
        let (g, _rx) = session();
        let mut stream = Stream::default();
        let first = b"\x1b_Ga=T,f=32,i=5,s=1,v=1,c=2,r=2,m=1;/wAA\x1b\\";
        stream.feed(&mut g.0.lock().unwrap(), first);
        assert_eq!(stream.pending, first);
        assert!(g.frame(SIZE, 0, VIEW).0.is_empty());
        stream.feed(&mut g.0.lock().unwrap(), b"\x1b_Gm=0;/w==\x1b\\text");
        assert_eq!(g.frame(SIZE, 0, VIEW).0.len(), 1);
        assert!(
            stream.pending.ends_with(b"\x1b[2;3Htext"),
            "{:?}",
            stream.pending
        );
    }
}
