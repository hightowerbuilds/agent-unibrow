//! The tab bar's small pictures, drawn as shapes so that they look the same
//! with any font and take a fixed, small space.
use super::*;
use gpui::PathBuilder;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum TabIcon {
    /// Waves: the tab is making sound.
    Sound,
    /// No waves: the tab can make sound but is quiet now.
    Quiet,
    /// Crossed out.
    Muted,
    Play,
    Pause,
    /// Opens a collapsed frame out into its tabs.
    Expand,
    /// Folds a frame into its label.
    Collapse,
}

impl TabIcon {
    pub(super) fn sound(audible: bool, muted: bool) -> Self {
        match (muted, audible) {
            (true, _) => Self::Muted,
            (_, true) => Self::Sound,
            _ => Self::Quiet,
        }
    }

    pub(super) fn color(self) -> u32 {
        if self == Self::Sound { theme::ACCENT } else { theme::MUTED }
    }
}

const SIZE: f32 = 14.;

/// Shapes are placed on a 14 by 14 grid.
pub(super) fn tab_icon(icon: TabIcon) -> impl IntoElement {
    let color = rgb(icon.color());
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let at = |(x, y): (f32, f32)| bounds.origin + point(px(x), px(y));
            let mut fill = |points: &[(f32, f32)]| {
                let mut path = PathBuilder::fill();
                path.add_polygon(&points.iter().copied().map(at).collect::<Vec<_>>(), true);
                if let Ok(path) = path.build() {
                    window.paint_path(path, color);
                }
            };
            match icon {
                TabIcon::Play => fill(&[(4., 2.5), (11.5, 7.), (4., 11.5)]),
                TabIcon::Pause => {
                    fill(&[(3.5, 2.5), (6., 2.5), (6., 11.5), (3.5, 11.5)]);
                    fill(&[(8., 2.5), (10.5, 2.5), (10.5, 11.5), (8., 11.5)]);
                }
                TabIcon::Expand | TabIcon::Collapse => {}
                _ => fill(&[(1., 5.), (3.5, 5.), (7., 2.), (7., 12.), (3.5, 9.), (1., 9.)]),
            }
            // Each line: from, to, and the point it bends towards.
            let lines: &[[(f32, f32); 3]] = match icon {
                TabIcon::Sound => &[
                    [(9., 5.), (9., 9.), (10.6, 7.)],
                    [(10.8, 3.2), (10.8, 10.8), (14.2, 7.)],
                ],
                TabIcon::Muted => &[
                    [(8.7, 4.6), (13.5, 9.4), (11.1, 7.)],
                    [(13.5, 4.6), (8.7, 9.4), (11.1, 7.)],
                ],
                TabIcon::Expand => &[
                    [(5., 3.), (9., 7.), (7., 5.)],
                    [(9., 7.), (5., 11.), (7., 9.)],
                ],
                TabIcon::Collapse => &[
                    [(9., 3.), (5., 7.), (7., 5.)],
                    [(5., 7.), (9., 11.), (7., 9.)],
                ],
                _ => &[],
            };
            for &[from, to, bend] in lines {
                let mut path = PathBuilder::stroke(px(1.3));
                path.move_to(at(from));
                path.curve_to(at(to), at(bend));
                if let Ok(path) = path.build() {
                    window.paint_path(path, color);
                }
            }
        },
    )
    .size(px(SIZE))
    .flex_none()
}

/// A bell: Alert me.
pub(super) fn bell(enabled: bool) -> impl IntoElement {
    let color = rgb(if enabled { theme::MUTED } else { theme::DISABLED });
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let at = |x: f32, y: f32| bounds.origin + point(px(x), px(y));
            // The bell with its rim, then the clapper.
            let mut path = PathBuilder::stroke(px(1.3));
            path.move_to(at(2., 11.5));
            path.cubic_bezier_to(at(4., 7.), at(3.4, 10.4), at(4., 9.4));
            path.cubic_bezier_to(at(12., 7.), at(4., 1.), at(12., 1.));
            path.cubic_bezier_to(at(14., 11.5), at(12., 9.4), at(12.6, 10.4));
            path.line_to(at(2., 11.5));
            path.move_to(at(6.3, 13.5));
            path.curve_to(at(9.7, 13.5), at(8., 15.6));
            if let Ok(path) = path.build() {
                window.paint_path(path, color);
            }
        },
    )
    .size(px(16.))
    .flex_none()
}

/// The app's face, from `home/favicon.svg` without its square: Reload.
pub(super) fn unibrow(enabled: bool) -> impl IntoElement {
    // The drawing's own units: 32 wide, from (8, 13.5).
    const SCALE: f32 = 22. / 32.;
    let (brow, eyes) = if enabled { (theme::ACCENT, theme::FG) } else { (theme::DISABLED, theme::DISABLED) };
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let at = |x: f32, y: f32| bounds.origin + point(px((x - 8.) * SCALE), px((y - 13.5) * SCALE));
            let mut path = PathBuilder::stroke(px(4. * SCALE));
            path.move_to(at(10., 20.));
            path.cubic_bezier_to(at(24., 18.), at(14., 14.), at(20., 14.));
            path.cubic_bezier_to(at(38., 20.), at(28., 14.), at(34., 14.));
            if let Ok(path) = path.build() {
                window.paint_path(path, rgb(brow));
            }
            let mut dot = |x: f32, y: f32, r: f32, color: u32| {
                let size = px(2. * r * SCALE);
                let circle = Bounds::new(at(x - r, y - r), gpui::size(size, size));
                window.paint_quad(gpui::fill(circle, rgb(color)).corner_radii(size / 2.));
            };
            // The brow's round ends.
            dot(10., 20., 2., brow);
            dot(38., 20., 2., brow);
            dot(17., 29., 4., eyes);
            dot(31., 29., 4., eyes);
        },
    )
    .w(px(22.))
    .h(px(14.))
    .flex_none()
}
