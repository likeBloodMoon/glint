//! The crop tool: selection state, the overlay drawn over the image, and its control bar.

mod bar;
mod geom;
mod overlay;

pub use bar::{bar, BAR_HEIGHT};
pub use overlay::overlay;

/// Shape constraint of the selection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Aspect {
    Free,
    Original,
    /// Width, height.
    Ratio(u32, u32),
}

/// Aspect choices offered in the bar, with their labels.
pub const PRESETS: &[(&str, Aspect)] = &[
    ("Free", Aspect::Free),
    ("Original", Aspect::Original),
    ("1:1", Aspect::Ratio(1, 1)),
    ("5:4", Aspect::Ratio(5, 4)),
    ("4:3", Aspect::Ratio(4, 3)),
    ("3:2", Aspect::Ratio(3, 2)),
    ("16:9", Aspect::Ratio(16, 9)),
];

/// What the user did this frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CropResponse {
    pub changed: bool,
    pub apply: bool,
    pub cancel: bool,
}

/// The crop selection of one image.
#[derive(Clone, Debug)]
pub struct CropState {
    image: [u32; 2],
    rect: geom::Px,
    aspect: Aspect,
    /// `Aspect::Original` turned on its side by `swap_orientation`.
    turned: bool,
    drag: Option<geom::Drag>,
}

impl CropState {
    /// Select the whole image, unconstrained.
    pub fn new(image: [u32; 2]) -> Self {
        let image = image.map(|n| n.max(1));
        Self { image, rect: [0, 0, image[0], image[1]], aspect: Aspect::Free, turned: false, drag: None }
    }

    /// Image size in pixels.
    pub fn image(&self) -> [u32; 2] {
        self.image
    }

    /// Selection as `[x, y, w, h]` in image pixels, always inside the image and at least 1 x 1.
    pub fn rect(&self) -> [u32; 4] {
        self.rect
    }

    /// Select `rect`, moved and shrunk into the image and fitted to the current aspect.
    pub fn set_rect(&mut self, rect: [u32; 4]) {
        let rect = geom::clamp_into(self.image, rect);
        self.rect = self.ratio().map_or(rect, |r| geom::fit_inside(rect, r));
    }

    /// Current shape constraint.
    pub fn aspect(&self) -> Aspect {
        self.aspect
    }

    /// Constrain the shape, fitting the largest such rectangle inside the current selection.
    pub fn set_aspect(&mut self, aspect: Aspect) {
        self.aspect = aspect;
        self.turned = false;
        self.set_rect(self.rect);
    }

    /// Switch between landscape and portrait.
    pub fn swap_orientation(&mut self) {
        let [_, _, w, h] = self.rect;
        let max = self.image.map(i64::from);
        let filled = |r: f64| geom::ratio_size(f64::INFINITY, r, max);
        let mut fills_image = false;
        match self.aspect {
            Aspect::Free => {}
            Aspect::Original => self.turned = !self.turned,
            Aspect::Ratio(a, b) => {
                fills_image = self.ratio().is_some_and(|r| filled(r) == [w as i64, h as i64]);
                self.aspect = Aspect::Ratio(b, a);
            }
        }
        let r = self.ratio().unwrap_or(h as f64 / w as f64);
        let size = if fills_image {
            filled(r)
        } else if h <= self.image[0] && w <= self.image[1] {
            [h as i64, w as i64]
        } else {
            geom::ratio_size(h as f64, r, max)
        };
        self.rect = geom::recentre(self.image, self.rect, size);
    }

    /// Whether applying the crop would change nothing.
    pub fn is_whole_image(&self) -> bool {
        self.rect == [0, 0, self.image[0], self.image[1]]
    }

    /// Select the whole image again, or as much of it as the current aspect allows.
    pub fn reset(&mut self) {
        self.turned = false;
        self.set_rect([0, 0, self.image[0], self.image[1]]);
    }

    fn ratio(&self) -> Option<f64> {
        let [w, h] = self.image;
        let (w, h) = match self.aspect {
            Aspect::Free => return None,
            Aspect::Original if self.turned => (h, w),
            Aspect::Original => (w, h),
            Aspect::Ratio(w, h) => (w, h),
        };
        (w > 0 && h > 0).then(|| w as f64 / h as f64)
    }

    fn set_width(&mut self, w: u32) {
        let [x, y, _, h] = self.rect;
        self.set_size([x, y], w as f64, [w, h]);
    }

    fn set_height(&mut self, h: u32) {
        let [x, y, w, _] = self.rect;
        self.set_size([x, y], self.ratio().map_or(0.0, |r| h as f64 * r), [w, h]);
    }

    fn set_size(&mut self, [x, y]: [u32; 2], locked_width: f64, free: [u32; 2]) {
        let [w, h] = match self.ratio() {
            Some(r) => geom::ratio_size(locked_width, r, self.image.map(i64::from)).map(|n| n as u32),
            None => free,
        };
        self.rect = geom::clamp_into(self.image, [x, y, w, h]);
    }

    fn snapshot(&self) -> (geom::Px, Aspect) {
        (self.rect, self.aspect)
    }
}

#[cfg(test)]
mod tests;
