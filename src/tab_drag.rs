// SPDX-License-Identifier: GPL-3.0-only

use crate::{Message, terminal::TerminalPaneGrid};
use cosmic::{
    Element, Renderer, Theme,
    iced::{
        Color, Event, Length, Point, Rectangle, Size, Vector,
        clipboard::mime::AllowedMimeTypes,
        core::{
            Clipboard, Layout, Shell, layout, overlay, renderer,
            widget::{Tree, Widget, tree},
        },
        mouse, window,
    },
    style, widget,
    widget::{
        pane_grid::Pane,
        segmented_button::{Entity, InsertPosition, SingleSelectModel},
    },
};
use std::borrow::Cow;

pub const THRESHOLD: f32 = 12.;
pub const MIME: &str = "x-cosmic-term/tab";

pub fn native() -> bool {
    use cosmic::app::cosmic::{WindowingSystem, windowing_system};
    matches!(windowing_system(), Some(WindowingSystem::Wayland))
}

// The COSMIC tab bar sends a marker, never terminal data. Only an ongoing
// drag in this process can supply the session to move.
pub struct TabMarker;

impl AllowedMimeTypes for TabMarker {
    fn allowed() -> Cow<'static, [String]> {
        Cow::Owned(vec![MIME.into()])
    }
}

impl TryFrom<(Vec<u8>, String)> for TabMarker {
    type Error = ();
    fn try_from((data, mime): (Vec<u8>, String)) -> Result<Self, ()> {
        (mime == MIME && data == [1]).then_some(Self).ok_or(())
    }
}

#[derive(Clone, Copy, Debug)]
pub enum DragEvent {
    Start(u64),
    Release(Point),
    Drop(window::Id, Pane, Entity),
    Outside,
    Cancel,
    Track,
    Hover(Option<(window::Id, Point)>),
}

#[derive(Default)]
struct State {
    press: Option<(Point, u64)>,
    dragging: bool,
    last: Point,
    preview: Option<Tree>,
}

fn preview(title: &str) -> Element<'static, ()> {
    use cosmic::iced::core::text::{Ellipsize, EllipsizeHeightLimit, Wrapping};
    let label = widget::text(title.to_owned())
        .wrapping(Wrapping::None)
        .ellipsize(Ellipsize::Middle(EllipsizeHeightLimit::Lines(1)));
    widget::container(
        widget::row::with_children(vec![
            crate::icon_cache_get("utilities-terminal-symbolic", 16).into(),
            label.into(),
        ])
        .spacing(8)
        .align_y(cosmic::iced::Alignment::Center),
    )
    .padding([7, 12])
    .max_width(264)
    .class(style::Container::Custom(Box::new(|theme| {
        let cosmic = theme.cosmic();
        let bg = cosmic.background(false);
        cosmic::iced::widget::container::Style {
            background: Some(cosmic::iced::Background::Color(bg.base.into())),
            border: cosmic::iced::Border {
                color: cosmic.accent_color().into(),
                width: 2.,
                radius: 8.into(),
            },
            icon_color: Some(cosmic.accent_color().into()),
            text_color: Some(bg.on.into()),
            ..Default::default()
        }
    })))
    .into()
}

// Render outside the strip's clipping rectangle. Keep the text tree alive
// between frames so the renderer can reuse the shaped title.
struct FloatingTab<'a> {
    point: Point,
    content: Element<'static, ()>,
    tree: &'a mut Tree,
}

// Keep the drop point visible when the pointer approaches a window edge.
fn preview_origin(pointer: Point, size: Size, bounds: Size) -> Point {
    fn offset(cursor: f32, gap: f32, length: f32, available: f32) -> f32 {
        if cursor + gap + length <= available {
            cursor + gap
        } else {
            (cursor - gap - length).max(0.)
        }
    }
    Point::new(
        offset(pointer.x, 14., size.width, bounds.width),
        offset(pointer.y, 16., size.height, bounds.height),
    )
}

impl overlay::Overlay<Message, Theme, Renderer> for FloatingTab<'_> {
    fn layout(&mut self, renderer: &Renderer, bounds: Size) -> layout::Node {
        let node = self.content.as_widget_mut().layout(
            self.tree,
            renderer,
            &layout::Limits::new(Size::ZERO, bounds),
        );
        let size = node.size();
        node.move_to(preview_origin(self.point, size, bounds))
    }

    fn draw(
        &self,
        renderer: &mut Renderer,
        theme: &Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        _: mouse::Cursor,
    ) {
        self.content.as_widget().draw(
            self.tree,
            renderer,
            theme,
            style,
            layout,
            mouse::Cursor::Unavailable,
            &layout.bounds(),
        );
    }
}

pub struct Gestures<'a> {
    pub grid: &'a TerminalPaneGrid,
    pub pane: Pane,
    pub tabs: &'a SingleSelectModel,
    pub dragged: Option<Entity>,
    pub pointer: Option<Point>,
    pub title: Option<&'a str>,
}

pub fn hit(tabs: &SingleSelectModel, bounds: Rectangle, point: Point) -> Option<(Entity, bool)> {
    let count = tabs.len();
    // In overflow mode the bar privately tracks a scrolling offset. Never
    // guess which session a partially visible tab represents.
    if count == 0 || !bounds.contains(point) || bounds.width < count as f32 * 76. {
        return None;
    }
    let slot = (point.x - bounds.x) * count as f32 / bounds.width;
    Some((tabs.iter().nth(slot as usize)?, slot.fract() >= 0.5))
}

pub type Target = (window::Id, Pane, Entity, InsertPosition);

pub fn target_at(grid: &TerminalPaneGrid, point: Point) -> Option<Target> {
    grid.tab_bounds.borrow().iter().find_map(|(&pane, &rect)| {
        if grid
            .panes
            .maximized()
            .is_some_and(|visible| visible != pane)
        {
            return None;
        }
        let (entity, after) = hit(grid.panes.get(pane)?, rect, point)?;
        let side = if after {
            InsertPosition::After
        } else {
            InsertPosition::Before
        };
        Some((grid.id, pane, entity, side))
    })
}

impl Widget<Message, Theme, Renderer> for Gestures<'_> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State>()
    }
    fn state(&self) -> tree::State {
        tree::State::new(State::default())
    }
    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Fill)
    }

    fn layout(&mut self, _: &mut Tree, _: &Renderer, limits: &layout::Limits) -> layout::Node {
        layout::Node::new(limits.max())
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        _: Layout<'b>,
        _: &Renderer,
        _: &Rectangle,
        _: Vector,
    ) -> Option<overlay::Element<'b, Message, Theme, Renderer>> {
        let point = self.pointer?;
        let content = preview(self.title?);
        let tree = tree
            .state
            .downcast_mut::<State>()
            .preview
            .get_or_insert_with(|| Tree::new(&content));
        Some(overlay::Element::new(Box::new(FloatingTab {
            point,
            content,
            tree,
        })))
    }

    fn draw(
        &self,
        _: &Tree,
        renderer: &mut Renderer,
        theme: &Theme,
        _: &renderer::Style,
        layout: Layout<'_>,
        _: mouse::Cursor,
        _: &Rectangle,
    ) {
        use renderer::Renderer as _;
        let bounds = layout.bounds();
        self.grid.tab_bounds.borrow_mut().insert(self.pane, bounds);
        if self.tabs.len() == 0 || bounds.width < self.tabs.len() as f32 * 76. {
            return;
        }
        let accent = Color::from(theme.cosmic().accent_color());
        let width = bounds.width / self.tabs.len() as f32;
        if let Some(position) = self.dragged.and_then(|entity| self.tabs.position(entity)) {
            renderer.fill_quad(
                renderer::Quad {
                    bounds: Rectangle {
                        x: bounds.x + f32::from(position) * width,
                        width,
                        ..bounds
                    },
                    border: cosmic::iced::Border {
                        color: accent,
                        width: 1.5,
                        radius: 6.into(),
                    },
                    ..Default::default()
                },
                Color { a: 0.18, ..accent },
            );
        }
        if let Some(point) = self.pointer.filter(|point| bounds.contains(*point)) {
            let index = ((point.x - bounds.x) / width).round();
            renderer.fill_quad(
                renderer::Quad {
                    bounds: Rectangle {
                        x: (bounds.x + index * width - 2.)
                            .clamp(bounds.x, bounds.x + bounds.width - 4.),
                        width: 4.,
                        ..bounds
                    },
                    ..Default::default()
                },
                accent,
            );
        }
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _: &Renderer,
        _: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        _: &Rectangle,
    ) {
        use mouse::{Button::Left, Event::*};
        let state = tree.state.downcast_mut::<State>();
        let mut start = None;
        match event {
            Event::Mouse(ButtonPressed(Left)) => {
                *state = State::default();
                let bounds = layout.bounds();
                if let Some(point) = cursor.position()
                    && let Some((entity, _)) = hit(self.tabs, bounds, point)
                    && let Some(session) = self.grid.session_at(self.pane, entity)
                {
                    let width = bounds.width / self.tabs.len() as f32;
                    let right = width - (point.x - bounds.x) % width;
                    if !(8.0..24.0).contains(&right) || (point.y - bounds.center_y()).abs() >= 8. {
                        state.press = Some((point, session));
                    }
                }
            }
            Event::Mouse(CursorMoved { position }) => {
                state.last = *position;
                if let Some((origin, session)) = state.press
                    && !state.dragging
                    && origin.distance(*position) >= THRESHOLD
                {
                    state.dragging = true;
                    start = Some(session);
                }
            }
            Event::Mouse(CursorLeft) if !native() && !state.dragging => {
                if let Some((_, session)) = state.press {
                    state.dragging = true;
                    start = Some(session);
                }
            }
            Event::Mouse(ButtonReleased(Left)) => {
                if state.dragging && !native() {
                    shell.publish(Message::TabDrag(DragEvent::Release(state.last)));
                    shell.capture_event();
                }
                *state = State::default();
            }
            Event::Window(window::Event::Unfocused) if !native() => {
                if state.dragging {
                    shell.publish(Message::TabDrag(DragEvent::Cancel));
                }
                *state = State::default();
            }
            _ => {}
        }
        if let Some(session) = start {
            shell.publish(Message::TabDrag(DragEvent::Start(session)));
        }
    }

    fn mouse_interaction(
        &self,
        _: &Tree,
        _: Layout<'_>,
        _: mouse::Cursor,
        _: &Rectangle,
        _: &Renderer,
    ) -> mouse::Interaction {
        if self.dragged.is_some() && !native() {
            mouse::Interaction::Grabbing
        } else {
            mouse::Interaction::None
        }
    }
}

#[derive(Default)]
pub struct PointerTracker {
    #[cfg(target_os = "linux")]
    connection: Option<(x11rb::rust_connection::RustConnection, usize)>,
}

impl PointerTracker {
    pub fn connect(&mut self) {
        #[cfg(target_os = "linux")]
        if self.connection.is_none() {
            self.connection = x11rb::connect(None).ok();
        }
    }

    // X11's implicit grab stops delivering cursor positions outside the source
    // surface. Resolve the visible window during the drag and at release, including
    // reparenting window managers, so an obscured tab bar cannot receive a drop.
    #[cfg(target_os = "linux")]
    pub fn pointer_window<'a>(
        &self,
        windows: impl Iterator<Item = &'a TerminalPaneGrid> + Clone,
        source: &'a TerminalPaneGrid,
        point: Point,
    ) -> Option<(&'a TerminalPaneGrid, Point)> {
        use x11rb::{connection::Connection, protocol::xproto::ConnectionExt};
        let Some((connection, screen)) = &self.connection else {
            return Some((source, point));
        };
        let mut xid = connection.setup().roots.get(*screen)?.root;
        for _ in 0..16 {
            let reply = connection.query_pointer(xid).ok()?.reply().ok()?;
            if let Some(grid) = windows
                .clone()
                .find(|grid| grid.raw_id == Some(u64::from(xid)))
            {
                return Some((
                    grid,
                    Point::new(
                        f32::from(reply.win_x) / grid.scale,
                        f32::from(reply.win_y) / grid.scale,
                    ),
                ));
            }
            if reply.child == x11rb::NONE {
                break;
            }
            xid = reply.child;
        }
        None
    }

    #[cfg(not(target_os = "linux"))]
    pub fn pointer_window<'a>(
        &self,
        _: impl Iterator<Item = &'a TerminalPaneGrid>,
        source: &'a TerminalPaneGrid,
        point: Point,
    ) -> Option<(&'a TerminalPaneGrid, Point)> {
        Some((source, point))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drag_hit_uses_pane_offset_and_tab_midpoint() {
        let mut tabs = SingleSelectModel::default();
        let a = tabs.insert().id();
        let b = tabs.insert().id();
        let bounds = Rectangle {
            x: 120.,
            y: 58.,
            width: 400.,
            height: 32.,
        };
        let at = |x| hit(&tabs, bounds, Point::new(x, 65.));
        assert_eq!(at(119.), None);
        assert_eq!(at(120.), Some((a, false)));
        assert_eq!(at(223.), Some((a, true)));
        assert_eq!(at(320.), Some((b, false)));
        assert_eq!(at(517.), Some((b, true)));
        assert_eq!(at(521.), None);
        assert_eq!(hit(&tabs, bounds, Point::new(230., 93.)), None);
    }

    #[test]
    fn preview_flips_at_the_window_edges() {
        let size = Size::new(220., 34.);
        let window = Size::new(800., 600.);
        assert_eq!(
            preview_origin(Point::new(50., 64.), size, window),
            Point::new(64., 80.)
        );
        assert_eq!(
            preview_origin(Point::new(788., 591.), size, window),
            Point::new(554., 541.)
        );
    }

    #[test]
    fn drop_tracks_the_visible_insertion_edge() {
        let mut grid = TerminalPaneGrid::new(window::Id::unique());
        let pane = grid.focused();
        let entity = grid.active_mut().unwrap().insert().id();
        grid.tab_bounds.get_mut().insert(
            pane,
            Rectangle {
                x: 0.,
                y: 48.,
                width: 400.,
                height: 32.,
            },
        );
        assert_eq!(
            target_at(&grid, Point::new(199., 64.)),
            Some((grid.id, pane, entity, InsertPosition::Before))
        );
        assert_eq!(
            target_at(&grid, Point::new(200., 64.)),
            Some((grid.id, pane, entity, InsertPosition::After))
        );
        assert_eq!(target_at(&grid, Point::new(250., 110.)), None);
    }

    #[test]
    fn drag_marker_requires_the_tab_mime_and_payload() {
        assert!(TabMarker::try_from((vec![1], MIME.into())).is_ok());
        assert!(TabMarker::try_from((vec![1], "text/uri-list".into())).is_err());
        assert!(TabMarker::try_from((vec![], MIME.into())).is_err());
    }
}
