//! The sidebar floats over the page, below the browser controls. GPUI has
//! no backdrop filter, so soften just the covered part of each CEF frame.
use super::*;
use crate::BUMPER_WIDTH;
use image::{GenericImageView, ImageBuffer, Rgba, imageops};

pub(super) struct Strip {
    source: gpui::ImageId,
    width: u32,
    scale: f32,
    pub(super) image: Arc<RenderImage>,
}

impl Strip {
    fn new(frame: &RenderImage, width: u32, scale: f32) -> Option<Self> {
        let size = frame.size(0);
        let height = size.height.0 as u32;
        let src = ImageBuffer::<Rgba<u8>, _>::from_raw(size.width.0 as u32, height, frame.as_bytes(0)?)?;
        // Average small blocks first. The blur runs on a tiny texture,
        // then the renderer interpolates it back to the page's scale.
        let small = |n: u32| (n as f32 / (5. * scale)).ceil() as u32;
        let thumb = imageops::thumbnail(&*src.view(0, 0, width, height), small(width), small(height));
        let blurred = imageops::fast_blur(&thumb, 1.2);
        Some(Self {
            source: frame.id,
            width,
            scale,
            image: Arc::new(RenderImage::new(vec![image::Frame::new(blurred)])),
        })
    }
}

impl BrowserPane {
    // Cache by frame and crop. Typing or scrolling within the sidebar
    // shouldn't filter the same browser pixels again.
    fn backdrop(&mut self, width: f32, window: &mut Window) -> impl IntoElement + use<> {
        let scale = window.scale_factor();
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
            let covered = ((width - BUMPER_WIDTH - x) * scale).ceil() as u32;
            let pixels = covered.min(fs.width.0 as u32);
            if pixels == 0 {
                continue;
            }
            let cached = old
                .iter()
                .position(|s| s.source == frame.id && s.width == pixels && s.scale == scale);
            let strip = cached
                .map(|index| old.swap_remove(index))
                .or_else(|| Strip::new(frame, pixels, scale));
            let Some(strip) = strip else { continue };

            // Extend the leftmost texture into the handle's empty gutter.
            let extra = if x == 0. { BUMPER_WIDTH } else { 0. };
            let offset = point(px(BUMPER_WIDTH + x - extra), px(y));
            let extent = size(px(pixels as f32 / scale + extra), px(fs.height.0 as f32 / scale));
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
        let Some((sidebar, width)) = self.sidebar_overlay.clone() else {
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
            .pl(px(BUMPER_WIDTH))
            .child(page)
            .child(
                div()
                    .absolute()
                    .left_0()
                    .top_0()
                    .h_full()
                    .w(px(width + BUMPER_WIDTH))
                    .occlude()
                    .when(width > 0., |d| d.shadow_lg().child(self.backdrop(width, window)))
                    .child(sidebar),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blur_softens_edges_and_samples_only_the_covered_strip() {
        let source = image::RgbaImage::from_fn(120, 60, |x, _| match x {
            0..30 => Rgba([0, 0, 0, 255]),
            30..60 => Rgba([255, 0, 0, 255]),
            _ => Rgba([0, 255, 0, 255]),
        });
        let frame = RenderImage::new(vec![image::Frame::new(source)]);
        let strip = Strip::new(&frame, 60, 1.).unwrap();
        let mut pixels = strip.image.as_bytes(0).unwrap().chunks_exact(4);
        assert!(pixels.clone().any(|p| p[0] > 0 && p[0] < 255));
        assert!(pixels.all(|p| p[1] == 0 && p[3] == 255));
        let hidpi = Strip::new(&frame, 60, 2.).unwrap();
        assert_eq!(hidpi.image.size(0).width.0, 6);
    }
}
