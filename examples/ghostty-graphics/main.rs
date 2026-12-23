//! Check libghostty-vt image placements against COSMIC's offscreen GPU output.
use cosmic::iced::core::{
    Color, Font, Pixels, Rectangle, Size,
    image::{FilterMethod, Handle, Image, Renderer as _},
    renderer::{Headless, Renderer as _},
};
use std::io::{self, Read};

fn main() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let mut renderer = runtime
        .block_on(<cosmic::Renderer as Headless>::new(
            Font::default(),
            Pixels(16.0),
            Some("wgpu"),
        ))
        .expect("wgpu unavailable");
    let mut input = io::stdin().lock();
    let viewport = Rectangle {
        x: 0.,
        y: 0.,
        width: 64.,
        height: 64.,
    };
    for row in [2, 1] {
        renderer.reset(viewport);
        // The helper emits a cell position, destination size, then 2x2 RGBA.
        let mut frame = [0; 20];
        input.read_exact(&mut frame).expect("missing Ghostty frame");
        assert_eq!(frame[..4], [3, row, 16, 16]);
        let [col, row, width, height] = frame[..4] else {
            unreachable!()
        };
        let bounds = Rectangle {
            x: f32::from(col) * 8.0,
            y: f32::from(row) * 16.0,
            width: width.into(),
            height: height.into(),
        };
        let handle = Handle::from_rgba(2, 2, frame[4..].to_vec());
        let image = Image::new(handle).filter_method(FilterMethod::Nearest);
        renderer.draw_image(image, bounds, bounds);
        let pixels = renderer.screenshot(Size::new(64, 64), 1.0, Color::BLACK);
        assert_eq!(pixels.len(), 64 * 64 * 4);
        for (i, pixel) in pixels.chunks_exact(4).enumerate() {
            let (x, y) = (i % 64, i / 64);
            let top = usize::from(row) * 16;
            let expected = if (24..40).contains(&x) && (top..top + 16).contains(&y) {
                [
                    [255, 0, 0, 255],
                    [0, 255, 0, 255],
                    [0, 0, 255, 255],
                    [255; 4],
                ][(y - top) / 8 * 2 + (x - 24) / 8]
            } else {
                [0, 0, 0, 255]
            };
            assert_eq!(pixel, expected, "pixel at ({x},{y})");
        }
        println!("{} matched all pixels at row {row}", renderer.name());
    }
    let mut end = [0];
    input.read_exact(&mut end).unwrap();
    assert_eq!(end, [1], "missing deletion confirmation");
    renderer.reset(viewport);
    let blank = renderer.screenshot(Size::new(64, 64), 1.0, Color::BLACK);
    assert_eq!(blank, [0, 0, 0, 255].repeat(64 * 64));
    println!("Ghostty removed the placement");
}
