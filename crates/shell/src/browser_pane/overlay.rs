//! The sidebar floats over the page, below the browser controls. GPUI has
//! no backdrop filter, so soften just the covered part of each CEF frame.
use super::*;
use crate::{BUMPER_WIDTH, SidebarSide};
use image::{GenericImageView, ImageBuffer, Rgba, imageops};

// Source coordinates are in device pixels. The destination is relative
// to the overlay, including its handle, in logical pixels.
#[derive(Debug, PartialEq)]
struct Crop {
    start: u32,
    width: u32,
    x: f32,
    extent: f32,
}

fn crop(side: SidebarSide, width: f32, page_width: f32, frame_x: f32, pixels: u32, scale: f32) -> Option<Crop> {
    let covered = width - BUMPER_WIDTH;
    let (left, right) = match side {
        SidebarSide::Left => (0., covered.min(page_width)),
        SidebarSide::Right => ((page_width - covered).max(0.), page_width),
    };
    let from = frame_x.max(left);
    let to = (frame_x + pixels as f32 / scale).min(right);
    if from >= to {
        return None;
    }
    let start = ((from - frame_x) * scale).floor() as u32;
    let end = (((to - frame_x) * scale).ceil() as u32).min(pixels);

    // Stretch only the outermost strip across the collapsed handle's gutter.
    let (x, far) = match side {
        SidebarSide::Left => (if from == 0. { 0. } else { from + BUMPER_WIDTH }, to + BUMPER_WIDTH),
        SidebarSide::Right => {
            let origin = page_width - width;
            let far = if page_width - to < 2. {
                width + BUMPER_WIDTH
            } else {
                to - origin
            };
            (from - origin, far)
        }
    };
    Some(Crop {
        start,
        width: end - start,
        x,
        extent: far - x,
    })
}

pub(super) struct Strip {
    source: gpui::ImageId,
    start: u32,
    width: u32,
    scale: f32,
    pub(super) image: Arc<RenderImage>,
}

impl Strip {
    fn new(frame: &RenderImage, start: u32, width: u32, scale: f32) -> Option<Self> {
        let size = frame.size(0);
        let height = size.height.0 as u32;
        let src = ImageBuffer::<Rgba<u8>, _>::from_raw(size.width.0 as u32, height, frame.as_bytes(0)?)?;
        // Average small blocks first. The blur runs on a tiny texture,
        // then the renderer interpolates it back to the page's scale.
        let small = |n: u32| (n as f32 / (5. * scale)).ceil() as u32;
        let thumb = imageops::thumbnail(&*src.view(start, 0, width, height), small(width), small(height));
        let blurred = imageops::fast_blur(&thumb, 1.2);
        Some(Self {
            source: frame.id,
            start,
            width,
            scale,
            image: Arc::new(RenderImage::new(vec![image::Frame::new(blurred)])),
        })
    }
}

impl BrowserPane {
    // Cache by frame and crop. Typing or scrolling within the sidebar
    // shouldn't filter the same browser pixels again.
    fn backdrop(&mut self, overlay: &SidebarOverlay, window: &mut Window) -> impl IntoElement + use<> {
        let scale = window.scale_factor();
        let page_width = f32::from(window.viewport_size().width) - BUMPER_WIDTH;
        let mut old = std::mem::take(&mut self.backdrops);
        let mut layers = Vec::new();
        let cells = self.split_cells();
        let single = cells.is_empty().then_some((self.active, 0., 0.));
        for (i, x, y) in cells.into_iter().map(|(i, c)| (i, c.x, c.y)).chain(single) {
            let Some(tab) = self.tabs.get(i) else { continue };
            if !tab.painted && rail_browser::app_pages::is_app_page(&tab.chrome.url) {
                continue;
            }
            let Some(frame) = &tab.image else { continue };
            let fs = frame.size(0);
            let Some(crop) = crop(overlay.side, overlay.width, page_width, x, fs.width.0 as u32, scale) else {
                continue;
            };
            let cached = old.iter().position(|s| {
                s.source == frame.id && s.start == crop.start && s.width == crop.width && s.scale == scale
            });
            let strip = cached
                .map(|index| old.swap_remove(index))
                .or_else(|| Strip::new(frame, crop.start, crop.width, scale));
            let Some(strip) = strip else { continue };

            let offset = point(px(crop.x), px(y));
            let extent = size(px(crop.extent), px(fs.height.0 as f32 / scale));
            layers.push((offset, extent, strip.image.clone()));
            self.backdrops.push(strip);
        }
        for strip in old {
            let _ = window.drop_image(strip.image);
        }
        canvas(
            |_, _, _| {},
            move |bounds, _, window, _| {
                for (offset, extent, image) in layers {
                    let rect = Bounds::new(bounds.origin + offset, extent);
                    let _ = window.paint_image(rect, Corners::default(), image, 0, false);
                }
            },
        )
        .absolute()
        .inset_0()
    }

    pub(super) fn with_sidebar(&mut self, page: impl IntoElement, window: &mut Window) -> gpui::AnyElement {
        let Some(overlay) = self.sidebar_overlay.clone() else {
            return page.into_any_element();
        };
        // Reserve the collapsed handle's gutter even when open. Neither
        // opening nor dragging the sidebar changes the page viewport.
        div()
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.))
            .w_full()
            .when(overlay.side == SidebarSide::Left, |d| d.pl(px(BUMPER_WIDTH)))
            .when(overlay.side == SidebarSide::Right, |d| d.pr(px(BUMPER_WIDTH)))
            .child(page)
            .child(
                div()
                    .absolute()
                    .when(overlay.side == SidebarSide::Left, |d| d.left_0())
                    .when(overlay.side == SidebarSide::Right, |d| d.right_0())
                    .top_0()
                    .h_full()
                    .w(px(overlay.width + BUMPER_WIDTH))
                    .occlude()
                    .when(overlay.width > 0., |d| {
                        d.shadow_lg().child(self.backdrop(&overlay, window))
                    })
                    .child(overlay.view),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn right_overlay_samples_only_the_covered_parts_of_split_pages() {
        let right = |x, pixels| crop(SidebarSide::Right, 420., 1000., x, pixels, 2.);
        assert_eq!(right(0., 990), None);
        assert_eq!(
            right(500., 1000),
            Some(Crop {
                start: 188,
                width: 812,
                x: 14.,
                extent: 420.
            })
        );
        assert_eq!(
            right(500., 400),
            Some(Crop {
                start: 188,
                width: 212,
                x: 14.,
                extent: 106.
            })
        );
        assert_eq!(
            right(702., 596),
            Some(Crop {
                start: 0,
                width: 596,
                x: 122.,
                extent: 312.
            })
        );
    }

    #[test]
    fn blur_softens_edges_and_samples_only_the_covered_strip() {
        let source = image::RgbaImage::from_fn(120, 60, |x, _| match x {
            0..30 => Rgba([0, 0, 0, 255]),
            30..60 => Rgba([255, 0, 0, 255]),
            _ => Rgba([0, 255, 0, 255]),
        });
        let frame = RenderImage::new(vec![image::Frame::new(source)]);
        let strip = Strip::new(&frame, 0, 60, 1.).unwrap();
        let mut pixels = strip.image.as_bytes(0).unwrap().chunks_exact(4);
        assert!(pixels.clone().any(|p| p[0] > 0 && p[0] < 255));
        assert!(pixels.all(|p| p[1] == 0 && p[3] == 255));
        let hidpi = Strip::new(&frame, 60, 60, 2.).unwrap();
        assert!(
            hidpi
                .image
                .as_bytes(0)
                .unwrap()
                .chunks_exact(4)
                .all(|p| p == [0, 255, 0, 255])
        );
        assert_eq!(hidpi.image.size(0).width.0, 6);
    }
}
