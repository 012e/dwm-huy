//! Axis-aligned integer rectangle geometry for fullscreen X11 overlays.

/// Axis-aligned pixel rectangle.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    #[inline]
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { x, y, w, h }
    }

    #[inline]
    pub fn from_points(x0: i32, y0: i32, x1: i32, y1: i32) -> Self {
        let lx = x0.min(x1);
        let ty = y0.min(y1);
        let rx = x0.max(x1);
        let by = y0.max(y1);
        Self::new(lx, ty, rx - lx, by - ty)
    }

    #[inline]
    pub const fn right(self) -> i32 {
        self.x + self.w
    }

    #[inline]
    pub const fn bottom(self) -> i32 {
        self.y + self.h
    }

    #[inline]
    pub const fn x2(self) -> i32 {
        self.right()
    }

    #[inline]
    pub const fn y2(self) -> i32 {
        self.bottom()
    }

    #[inline]
    pub const fn width(self) -> i32 {
        self.w
    }

    #[inline]
    pub const fn height(self) -> i32 {
        self.h
    }

    #[inline]
    pub const fn is_empty(self) -> bool {
        self.w <= 0 || self.h <= 0
    }

    #[inline]
    pub const fn area(self) -> i64 {
        if self.is_empty() {
            0
        } else {
            self.w as i64 * self.h as i64
        }
    }

    #[inline]
    pub const fn center(self) -> (i32, i32) {
        (self.x + self.w / 2, self.y + self.h / 2)
    }

    #[inline]
    pub const fn contains(self, px: i32, py: i32) -> bool {
        !self.is_empty() && px >= self.x && px < self.right() && py >= self.y && py < self.bottom()
    }

    #[inline]
    pub const fn contains_padded(self, px: i32, py: i32, pad_x: i32, pad_y: i32) -> bool {
        !self.is_empty()
            && px >= self.x - pad_x
            && px < self.right() + pad_x
            && py >= self.y - pad_y
            && py < self.bottom() + pad_y
    }

    #[inline]
    pub const fn intersects(self, other: Self) -> bool {
        !self.is_empty()
            && !other.is_empty()
            && self.x < other.right()
            && self.right() > other.x
            && self.y < other.bottom()
            && self.bottom() > other.y
    }

    #[inline]
    pub fn intersect(self, other: Self) -> Self {
        if self.is_empty() || other.is_empty() {
            return Self::default();
        }
        let x0 = self.x.max(other.x);
        let y0 = self.y.max(other.y);
        let x1 = self.right().min(other.right());
        let y1 = self.bottom().min(other.bottom());
        Self::new(x0, y0, (x1 - x0).max(0), (y1 - y0).max(0))
    }

    #[inline]
    pub fn intersection_area(self, other: Self) -> i64 {
        self.intersect(other).area()
    }

    #[inline]
    pub fn iou(self, other: Self) -> f32 {
        let inter = self.intersection_area(other);
        if inter == 0 {
            return 0.0;
        }
        let union = self.area() + other.area() - inter;
        if union <= 0 {
            0.0
        } else {
            (inter as f64 / union as f64) as f32
        }
    }

    #[inline]
    pub fn union(self, other: Self) -> Self {
        if self.is_empty() {
            return other;
        }
        if other.is_empty() {
            return self;
        }
        let x0 = self.x.min(other.x);
        let y0 = self.y.min(other.y);
        let x1 = self.right().max(other.right());
        let y1 = self.bottom().max(other.bottom());
        Self::new(x0, y0, x1 - x0, y1 - y0)
    }

    #[inline]
    pub fn expand(self, pad: i32) -> Self {
        if self.is_empty() {
            return self;
        }
        Self {
            x: self.x - pad,
            y: self.y - pad,
            w: (self.w + pad * 2).max(0),
            h: (self.h + pad * 2).max(0),
        }
    }

    #[inline]
    pub fn clamp(self, max_w: i32, max_h: i32) -> Self {
        if self.is_empty() || max_w <= 0 || max_h <= 0 {
            return Self::default();
        }
        let x0 = self.x.clamp(0, max_w);
        let y0 = self.y.clamp(0, max_h);
        let x1 = self.right().clamp(0, max_w);
        let y1 = self.bottom().clamp(0, max_h);
        Self {
            x: x0,
            y: y0,
            w: (x1 - x0).max(0),
            h: (y1 - y0).max(0),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rect_operations_work_as_expected() {
        let a = Rect::from_points(100, 80, 20, 30);
        assert_eq!(a, Rect::new(20, 30, 80, 50));
        assert_eq!(a.right(), 100);
        assert_eq!(a.bottom(), 80);
        assert_eq!(a.width(), 80);
        assert_eq!(a.height(), 50);
        assert_eq!(a.area(), 4000);
        assert_eq!(a.center(), (60, 55));
        assert!(a.contains(20, 30));
        assert!(!a.contains(100, 80));
        assert!(a.contains_padded(18, 28, 2, 2));

        let b = Rect::new(60, 50, 80, 50);
        assert!(a.intersects(b));
        assert_eq!(a.intersect(b), Rect::new(60, 50, 40, 30));
        assert_eq!(a.intersection_area(b), 1200);
        assert_eq!(a.union(b), Rect::new(20, 30, 120, 70));
        assert!((a.iou(b) - (1200.0 / 6800.0)).abs() < 1e-5);

        assert_eq!(
            Rect::new(-10, -5, 50, 40).clamp(30, 20),
            Rect::new(0, 0, 30, 20)
        );
        assert!(Rect::default().expand(4).is_empty());
    }
}
