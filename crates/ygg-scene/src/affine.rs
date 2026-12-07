/// 2D affine matrix in the canvas convention (x' = a*x + c*y + e, y' = b*x + d*y + f).
/// Methods post-multiply (`self = self * T`), exactly like `CanvasRenderingContext2D`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Affine {
    pub a: f64,
    pub b: f64,
    pub c: f64,
    pub d: f64,
    pub e: f64,
    pub f: f64,
}

impl Default for Affine {
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl Affine {
    pub const IDENTITY: Affine = Affine { a: 1.0, b: 0.0, c: 0.0, d: 1.0, e: 0.0, f: 0.0 };

    pub fn new(a: f64, b: f64, c: f64, d: f64, e: f64, f: f64) -> Self {
        Self { a, b, c, d, e, f }
    }

    /// `self * m`.
    pub fn mul(&self, m: &Affine) -> Affine {
        Affine {
            a: self.a * m.a + self.c * m.b,
            b: self.b * m.a + self.d * m.b,
            c: self.a * m.c + self.c * m.d,
            d: self.b * m.c + self.d * m.d,
            e: self.a * m.e + self.c * m.f + self.e,
            f: self.b * m.e + self.d * m.f + self.f,
        }
    }

    pub fn translate(mut self, x: f64, y: f64) -> Self {
        if x == 0.0 && y == 0.0 {
            return self;
        }
        self.e += self.a * x + self.c * y;
        self.f += self.b * x + self.d * y;
        self
    }

    pub fn scale(mut self, x: f64, y: f64) -> Self {
        if x == 1.0 && y == 1.0 {
            return self;
        }
        self.a *= x;
        self.b *= x;
        self.c *= y;
        self.d *= y;
        self
    }

    /// Radians, clockwise on screen (y down), like `ctx.rotate`.
    pub fn rotate(self, rad: f64) -> Self {
        if rad == 0.0 {
            return self;
        }
        let (sin, cos) = rad.sin_cos();
        self.mul(&Affine::new(cos, sin, -sin, cos, 0.0, 0.0))
    }

    /// After Effects skew: shear by `skew` along the axis at `axis` (both radians).
    pub fn skew_from_axis(self, skew: f64, axis: f64) -> Self {
        if skew == 0.0 {
            return self;
        }
        self.rotate(-axis).mul(&Affine::new(1.0, 0.0, (-skew).tan(), 1.0, 0.0, 0.0)).rotate(axis)
    }

    pub fn invert(&self) -> Option<Affine> {
        let det = self.a * self.d - self.b * self.c;
        if det == 0.0 || !det.is_finite() {
            return None;
        }
        Some(Affine {
            a: self.d / det,
            b: -self.b / det,
            c: -self.c / det,
            d: self.a / det,
            e: (self.c * self.f - self.d * self.e) / det,
            f: (self.b * self.e - self.a * self.f) / det,
        })
    }

    pub fn apply(&self, x: f64, y: f64) -> [f64; 2] {
        [self.a * x + self.c * y + self.e, self.b * x + self.d * y + self.f]
    }

    pub fn is_identity(&self) -> bool {
        *self == Affine::IDENTITY
    }
}
