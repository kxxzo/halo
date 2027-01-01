//! HCT / CAM16 colour math.
//!
//! This is a compact Rust port of the colour science needed for Material 3
//! tonal palettes, based on the algorithms and constants in Google's
//! material-color-utilities project (Apache-2.0).

use std::sync::OnceLock;

pub type Argb = u32;

pub const SRGB_TO_XYZ: [[f64; 3]; 3] = [
    [0.41233895, 0.35762064, 0.18051042],
    [0.2126, 0.7152, 0.0722],
    [0.01932141, 0.11916382, 0.95034478],
];

pub const XYZ_TO_SRGB: [[f64; 3]; 3] = [
    [3.2413774792388685, -1.5376652402851851, -0.49885366846268053],
    [-0.9691452513005321, 1.8758853451067872, 0.04156585616912061],
    [0.05562093689691305, -0.20395524564742123, 1.0571799111220335],
];

const WHITE_POINT_D65: [f64; 3] = [95.047, 100.0, 108.883];

pub fn rgb(r: u8, g: u8, b: u8) -> Argb {
    0xff00_0000 | ((r as u32) << 16) | ((g as u32) << 8) | b as u32
}

pub fn red(argb: Argb) -> u8 {
    ((argb >> 16) & 0xff) as u8
}

pub fn green(argb: Argb) -> u8 {
    ((argb >> 8) & 0xff) as u8
}

pub fn blue(argb: Argb) -> u8 {
    (argb & 0xff) as u8
}

pub fn hex(argb: Argb) -> String {
    format!("#{:02x}{:02x}{:02x}", red(argb), green(argb), blue(argb))
}

fn signum(v: f64) -> f64 {
    if v < 0.0 {
        -1.0
    } else if v > 0.0 {
        1.0
    } else {
        0.0
    }
}

fn sanitize_degrees_double(degrees: f64) -> f64 {
    let d = degrees % 360.0;
    if d < 0.0 {
        d + 360.0
    } else {
        d
    }
}

fn srgb_to_linear(normalized: f64) -> f64 {
    if normalized <= 0.040449936 {
        normalized / 12.92 * 100.0
    } else {
        ((normalized + 0.055) / 1.055).powf(2.4) * 100.0
    }
}

fn linearized_table() -> &'static [f64; 256] {
    static TABLE: OnceLock<[f64; 256]> = OnceLock::new();
    TABLE.get_or_init(|| std::array::from_fn(|i| srgb_to_linear(i as f64 / 255.0)))
}

/// sRGB component threshold (in linear 0..100 space) at which rounding to the
/// next integer component switches, used for a pow-free `delinearized`.
fn delinearized_thresholds() -> &'static [f64; 255] {
    static TABLE: OnceLock<[f64; 255]> = OnceLock::new();
    TABLE.get_or_init(|| std::array::from_fn(|i| srgb_to_linear((i as f64 + 0.5) / 255.0)))
}

/// sRGB component (0..255) to linear RGB (0..100).
pub fn linearized(rgb_component: u8) -> f64 {
    linearized_table()[rgb_component as usize]
}

pub(super) fn linearized_lut() -> &'static [f64; 256] {
    linearized_table()
}

/// Linear RGB (0..100) to sRGB component (0..255).
pub fn delinearized(rgb_component: f64) -> u8 {
    let thresholds = delinearized_thresholds();
    let v = if rgb_component.is_nan() {
        0.0
    } else {
        rgb_component
    };
    thresholds.partition_point(|&threshold| threshold <= v) as u8
}

fn lab_f(t: f64) -> f64 {
    let e = 216.0 / 24389.0;
    let kappa = 24389.0 / 27.0;
    if t > e {
        t.cbrt()
    } else {
        (kappa * t + 16.0) / 116.0
    }
}

/// Interpolated lookup table for `lab_f`. Palette analysis converts thousands
/// of quantised thumbnail colours to Lab; replacing each `cbrt` with a table
/// lookup keeps the conversion accurate to <1e-4 while removing libm calls
/// from the hot path.
fn lab_f_lut() -> &'static [f64; 2049] {
    static TABLE: OnceLock<[f64; 2049]> = OnceLock::new();
    TABLE.get_or_init(|| std::array::from_fn(|i| lab_f(i as f64 / 2048.0)))
}

fn lab_f_fast(t: f64) -> f64 {
    if !(t > 0.0) {
        return 0.0;
    }
    if t >= 1.0 {
        return 1.0;
    }
    let table = lab_f_lut();
    let x = t * 2048.0;
    let i = x as usize;
    let frac = x - i as f64;
    table[i] + (table[i + 1] - table[i]) * frac
}

fn lab_invf(ft: f64) -> f64 {
    let e = 216.0 / 24389.0;
    let kappa = 24389.0 / 27.0;
    let ft3 = ft * ft * ft;
    if ft3 > e {
        ft3
    } else {
        (116.0 * ft - 16.0) / kappa
    }
}

pub fn y_from_lstar(lstar: f64) -> f64 {
    100.0 * lab_invf((lstar + 16.0) / 116.0)
}

pub fn lstar_from_y(y: f64) -> f64 {
    lab_f(y / 100.0) * 116.0 - 16.0
}

pub fn xyz_from_argb(argb: Argb) -> [f64; 3] {
    let r = linearized(red(argb));
    let g = linearized(green(argb));
    let b = linearized(blue(argb));
    [
        SRGB_TO_XYZ[0][0] * r + SRGB_TO_XYZ[0][1] * g + SRGB_TO_XYZ[0][2] * b,
        SRGB_TO_XYZ[1][0] * r + SRGB_TO_XYZ[1][1] * g + SRGB_TO_XYZ[1][2] * b,
        SRGB_TO_XYZ[2][0] * r + SRGB_TO_XYZ[2][1] * g + SRGB_TO_XYZ[2][2] * b,
    ]
}

pub fn argb_from_xyz(x: f64, y: f64, z: f64) -> Argb {
    let linear_r = XYZ_TO_SRGB[0][0] * x + XYZ_TO_SRGB[0][1] * y + XYZ_TO_SRGB[0][2] * z;
    let linear_g = XYZ_TO_SRGB[1][0] * x + XYZ_TO_SRGB[1][1] * y + XYZ_TO_SRGB[1][2] * z;
    let linear_b = XYZ_TO_SRGB[2][0] * x + XYZ_TO_SRGB[2][1] * y + XYZ_TO_SRGB[2][2] * z;
    rgb(
        delinearized(linear_r),
        delinearized(linear_g),
        delinearized(linear_b),
    )
}

pub fn argb_from_linrgb(linrgb: [f64; 3]) -> Argb {
    rgb(
        delinearized(linrgb[0]),
        delinearized(linrgb[1]),
        delinearized(linrgb[2]),
    )
}

pub fn argb_from_lstar(lstar: f64) -> Argb {
    let y = y_from_lstar(lstar);
    let component = delinearized(y);
    rgb(component, component, component)
}

pub fn lstar_from_argb(argb: Argb) -> f64 {
    let y = xyz_from_argb(argb)[1];
    lstar_from_y(y)
}

/// CIE L*a*b* (D65) from an sRGB color.
pub fn lab_from_argb(argb: Argb) -> [f64; 3] {
    let lut = linearized_table();
    let r = lut[(argb >> 16) as usize & 0xff];
    let g = lut[(argb >> 8) as usize & 0xff];
    let b = lut[argb as usize & 0xff];
    let x = SRGB_TO_XYZ[0][0] * r + SRGB_TO_XYZ[0][1] * g + SRGB_TO_XYZ[0][2] * b;
    let y = SRGB_TO_XYZ[1][0] * r + SRGB_TO_XYZ[1][1] * g + SRGB_TO_XYZ[1][2] * b;
    let z = SRGB_TO_XYZ[2][0] * r + SRGB_TO_XYZ[2][1] * g + SRGB_TO_XYZ[2][2] * b;
    let fx = lab_f_fast(x / WHITE_POINT_D65[0]);
    let fy = lab_f_fast(y / WHITE_POINT_D65[1]);
    let fz = lab_f_fast(z / WHITE_POINT_D65[2]);
    [116.0 * fy - 16.0, 500.0 * (fx - fy), 200.0 * (fy - fz)]
}

/// sRGB color from CIE L*a*b* (D65); out-of-gamut values are clipped.
pub fn argb_from_lab(l: f64, a: f64, b: f64) -> Argb {
    let fy = (l + 16.0) / 116.0;
    let fx = fy + a / 500.0;
    let fz = fy - b / 200.0;
    let x = WHITE_POINT_D65[0] * lab_invf(fx);
    let y = WHITE_POINT_D65[1] * lab_invf(fy);
    let z = WHITE_POINT_D65[2] * lab_invf(fz);
    argb_from_xyz(x, y, z)
}

/// Relative sRGB luminance (0..1) used for contrast checks and diagnostics.
#[allow(dead_code)]
pub fn relative_luminance(argb: Argb) -> f64 {
    let r = linearized(red(argb)) / 100.0;
    let g = linearized(green(argb)) / 100.0;
    let b = linearized(blue(argb)) / 100.0;
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

#[derive(Clone, Copy, Debug)]
struct ViewingConditions {
    n: f64,
    aw: f64,
    nbb: f64,
    ncb: f64,
    c: f64,
    nc: f64,
    rgb_d: [f64; 3],
    fl: f64,
    z: f64,
}

impl ViewingConditions {
    fn make() -> Self {
        let xyz = WHITE_POINT_D65;
        let r_w = xyz[0] * 0.401288 + xyz[1] * 0.650173 + xyz[2] * -0.051461;
        let g_w = xyz[0] * -0.250268 + xyz[1] * 1.204414 + xyz[2] * 0.045854;
        let b_w = xyz[0] * -0.002079 + xyz[1] * 0.048952 + xyz[2] * 0.953127;

        let adapting_luminance = (200.0 / std::f64::consts::PI) * y_from_lstar(50.0) / 100.0;
        let background_lstar = 50.0;
        let surround = 2.0;
        let f = 0.8 + surround / 10.0;
        let c = if f >= 0.9 {
            0.59 + (0.69 - 0.59) * (f - 0.9) * 10.0
        } else {
            0.525 + (0.59 - 0.525) * (f - 0.8) * 10.0
        };
        let mut d =
            f * (1.0 - (1.0 / 3.6) * ((-adapting_luminance - 42.0) / 92.0).exp());
        d = d.clamp(0.0, 1.0);
        let nc = f;
        let rgb_d = [
            d * (100.0 / r_w) + 1.0 - d,
            d * (100.0 / g_w) + 1.0 - d,
            d * (100.0 / b_w) + 1.0 - d,
        ];
        let k = 1.0 / (5.0 * adapting_luminance + 1.0);
        let k4 = k * k * k * k;
        let k4_f = 1.0 - k4;
        let fl = k4 * adapting_luminance
            + 0.1 * k4_f * k4_f * (5.0 * adapting_luminance).cbrt();
        let n = y_from_lstar(background_lstar) / xyz[1];
        let z = 1.48 + n.sqrt();
        let nbb = 0.725 / n.powf(0.2);
        let ncb = nbb;
        let rgb_a_factors = [
            ((fl * rgb_d[0] * r_w) / 100.0).powf(0.42),
            ((fl * rgb_d[1] * g_w) / 100.0).powf(0.42),
            ((fl * rgb_d[2] * b_w) / 100.0).powf(0.42),
        ];
        let rgb_a = [
            (400.0 * rgb_a_factors[0]) / (rgb_a_factors[0] + 27.13),
            (400.0 * rgb_a_factors[1]) / (rgb_a_factors[1] + 27.13),
            (400.0 * rgb_a_factors[2]) / (rgb_a_factors[2] + 27.13),
        ];
        let aw = (2.0 * rgb_a[0] + rgb_a[1] + 0.05 * rgb_a[2]) * nbb;
        Self {
            n,
            aw,
            nbb,
            ncb,
            c,
            nc,
            rgb_d,
            fl,
            z,
        }
    }
}

fn viewing_conditions() -> &'static ViewingConditions {
    static VC: OnceLock<ViewingConditions> = OnceLock::new();
    VC.get_or_init(ViewingConditions::make)
}

#[derive(Clone, Copy, Debug)]
pub struct Cam16 {
    pub hue: f64,
    pub chroma: f64,
}

impl Cam16 {
    pub fn from_argb(argb: Argb) -> Self {
        let vc = viewing_conditions();
        let xyz = xyz_from_argb(argb);
        let r_c = 0.401288 * xyz[0] + 0.650173 * xyz[1] - 0.051461 * xyz[2];
        let g_c = -0.250268 * xyz[0] + 1.204414 * xyz[1] + 0.045854 * xyz[2];
        let b_c = -0.002079 * xyz[0] + 0.048952 * xyz[1] + 0.953127 * xyz[2];

        let r_d = vc.rgb_d[0] * r_c;
        let g_d = vc.rgb_d[1] * g_c;
        let b_d = vc.rgb_d[2] * b_c;

        let r_af = (vc.fl * r_d.abs() / 100.0).powf(0.42);
        let g_af = (vc.fl * g_d.abs() / 100.0).powf(0.42);
        let b_af = (vc.fl * b_d.abs() / 100.0).powf(0.42);
        let r_a = (signum(r_d) * 400.0 * r_af) / (r_af + 27.13);
        let g_a = (signum(g_d) * 400.0 * g_af) / (g_af + 27.13);
        let b_a = (signum(b_d) * 400.0 * b_af) / (b_af + 27.13);

        let a = (11.0 * r_a - 12.0 * g_a + b_a) / 11.0;
        let b = (r_a + g_a - 2.0 * b_a) / 9.0;
        let u = (20.0 * r_a + 20.0 * g_a + 21.0 * b_a) / 20.0;
        let p2 = (40.0 * r_a + 20.0 * g_a + b_a) / 20.0;
        let hue = sanitize_degrees_double(b.atan2(a).to_degrees());

        let ac = p2 * vc.nbb;
        let j = 100.0 * (ac / vc.aw).powf(vc.c * vc.z);
        let hue_prime = if hue < 20.14 { hue + 360.0 } else { hue };
        let e_hue = 0.25 * (((hue_prime.to_radians()) + 2.0).cos() + 3.8);
        let p1 = (50000.0 / 13.0) * e_hue * vc.nc * vc.ncb;
        let t = (p1 * (a * a + b * b).sqrt()) / (u + 0.305);
        let alpha = t.powf(0.9) * (1.64 - 0.29f64.powf(vc.n)).powf(0.73);
        let chroma = alpha * (j / 100.0).sqrt();

        Self { hue, chroma }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Hct {
    pub hue: f64,
    pub chroma: f64,
    pub tone: f64,
}

impl Hct {
    pub fn from_argb(argb: Argb) -> Self {
        let cam = Cam16::from_argb(argb);
        Self {
            hue: cam.hue,
            chroma: cam.chroma,
            tone: lstar_from_argb(argb),
        }
    }

    pub fn from_hct(hue: f64, chroma: f64, tone: f64) -> Self {
        Self::from_argb(hct_solver::solve_to_int(hue, chroma, tone))
    }

    #[allow(dead_code)]
    pub fn to_int(self) -> Argb {
        hct_solver::solve_to_int(self.hue, self.chroma, self.tone)
    }
}

/// A Material tonal palette: fixed hue and chroma, variable L* tone.
#[derive(Clone, Debug)]
pub struct TonalPalette {
    pub hue: f64,
    pub chroma: f64,
    cache: Vec<(i32, Argb)>,
}

impl TonalPalette {
    pub fn new(hue: f64, chroma: f64) -> Self {
        Self {
            hue: sanitize_degrees_double(hue),
            chroma,
            cache: Vec::new(),
        }
    }

    #[allow(dead_code)]
    pub fn from_argb(argb: Argb) -> Self {
        let hct = Hct::from_argb(argb);
        Self::new(hct.hue, hct.chroma)
    }

    pub fn tone(&mut self, tone: f64) -> Argb {
        let key = (tone * 100.0).round() as i32;
        if let Some((_, argb)) = self.cache.iter().find(|(k, _)| *k == key) {
            return *argb;
        }
        let argb = if (tone - 99.0).abs() < 1e-9 && (105.0..125.0).contains(&self.hue) {
            let a = self.tone(98.0);
            let b = self.tone(100.0);
            rgb(
                ((red(a) as u16 + red(b) as u16 + 1) / 2) as u8,
                ((green(a) as u16 + green(b) as u16 + 1) / 2) as u8,
                ((blue(a) as u16 + blue(b) as u16 + 1) / 2) as u8,
            )
        } else {
            hct_solver::solve_to_int(self.hue, self.chroma, tone)
        };
        self.cache.push((key, argb));
        argb
    }

    #[allow(dead_code)]
    pub fn tone_i(&mut self, tone: i32) -> Argb {
        self.tone(tone as f64)
    }
}

mod hct_solver {
    use super::*;

    const SCALED_DISCOUNT_FROM_LINRGB: [[f64; 3]; 3] = [
        [0.001200833568784504, 0.002389694492170889, 0.0002795742885861124],
        [0.0005891086651375999, 0.0029785502573438758, 0.0003270666104008398],
        [0.00010146692491640572, 0.0005364214359186694, 0.0032979401770712076],
    ];

    const LINRGB_FROM_SCALED_DISCOUNT: [[f64; 3]; 3] = [
        [1373.2198709594231, -1100.4251190754821, -7.278681089101213],
        [-271.815969077903, 559.6580465940733, -32.46047482791194],
        [1.9622899599665666, -57.173814538844006, 308.7233197812385],
    ];

    const Y_FROM_LINRGB: [f64; 3] = [0.2126, 0.7152, 0.0722];

    fn critical_planes() -> &'static [f64; 255] {
        static PLANES: OnceLock<[f64; 255]> = OnceLock::new();
        PLANES.get_or_init(|| {
            std::array::from_fn(|i| {
                let srgb = (i as f64 + 0.5) / 255.0;
                let linear = if srgb <= 0.040449936 {
                    srgb / 12.92
                } else {
                    ((srgb + 0.055) / 1.055).powf(2.4)
                };
                linear * 100.0
            })
        })
    }

    fn mul_vec_mat(row: [f64; 3], m: [[f64; 3]; 3]) -> [f64; 3] {
        // Matches Material's math_utils.matrixMultiply: row vector * matrix.
        [
            row[0] * m[0][0] + row[1] * m[0][1] + row[2] * m[0][2],
            row[0] * m[1][0] + row[1] * m[1][1] + row[2] * m[1][2],
            row[0] * m[2][0] + row[1] * m[2][1] + row[2] * m[2][2],
        ]
    }

    fn sanitize_radians(angle: f64) -> f64 {
        (angle + std::f64::consts::PI * 8.0) % (std::f64::consts::PI * 2.0)
    }

    fn true_delinearized(rgb_component: f64) -> f64 {
        let normalized = rgb_component / 100.0;
        let delinearized = if normalized <= 0.0031308 {
            normalized * 12.92
        } else {
            1.055 * normalized.powf(1.0 / 2.4) - 0.055
        };
        delinearized * 255.0
    }

    fn chromatic_adaptation(component: f64) -> f64 {
        let af = component.abs().powf(0.42);
        signum(component) * 400.0 * af / (af + 27.13)
    }

    fn hue_of(linrgb: [f64; 3]) -> f64 {
        let scaled = mul_vec_mat(linrgb, SCALED_DISCOUNT_FROM_LINRGB);
        let r_a = chromatic_adaptation(scaled[0]);
        let g_a = chromatic_adaptation(scaled[1]);
        let b_a = chromatic_adaptation(scaled[2]);
        let a = (11.0 * r_a - 12.0 * g_a + b_a) / 11.0;
        let b = (r_a + g_a - 2.0 * b_a) / 9.0;
        b.atan2(a)
    }

    fn are_in_cyclic_order(a: f64, b: f64, c: f64) -> bool {
        let delta_ab = sanitize_radians(b - a);
        let delta_ac = sanitize_radians(c - a);
        delta_ab < delta_ac
    }

    fn intercept(source: f64, mid: f64, target: f64) -> f64 {
        (mid - source) / (target - source)
    }

    fn lerp_point(source: [f64; 3], t: f64, target: [f64; 3]) -> [f64; 3] {
        [
            source[0] + (target[0] - source[0]) * t,
            source[1] + (target[1] - source[1]) * t,
            source[2] + (target[2] - source[2]) * t,
        ]
    }

    fn set_coordinate(source: [f64; 3], coordinate: f64, target: [f64; 3], axis: usize) -> [f64; 3] {
        let t = intercept(source[axis], coordinate, target[axis]);
        lerp_point(source, t, target)
    }

    fn is_bounded(x: f64) -> bool {
        (0.0..=100.0).contains(&x)
    }

    fn nth_vertex(y: f64, n: i32) -> Option<[f64; 3]> {
        let k_r = Y_FROM_LINRGB[0];
        let k_g = Y_FROM_LINRGB[1];
        let k_b = Y_FROM_LINRGB[2];
        let coord_a = if n % 4 <= 1 { 0.0 } else { 100.0 };
        let coord_b = if n % 2 == 0 { 0.0 } else { 100.0 };
        if n < 4 {
            let g = coord_a;
            let b = coord_b;
            let r = (y - g * k_g - b * k_b) / k_r;
            is_bounded(r).then_some([r, g, b])
        } else if n < 8 {
            let b = coord_a;
            let r = coord_b;
            let g = (y - r * k_r - b * k_b) / k_g;
            is_bounded(g).then_some([r, g, b])
        } else {
            let r = coord_a;
            let g = coord_b;
            let b = (y - r * k_r - g * k_g) / k_b;
            is_bounded(b).then_some([r, g, b])
        }
    }

    fn bisect_to_segment(y: f64, target_hue: f64) -> ([f64; 3], [f64; 3]) {
        let mut left = [-1.0, -1.0, -1.0];
        let mut right = left;
        let mut left_hue = 0.0;
        let mut right_hue = 0.0;
        let mut initialized = false;
        let mut uncut = true;
        for n in 0..12 {
            let Some(mid) = nth_vertex(y, n) else {
                continue;
            };
            let mid_hue = hue_of(mid);
            if !initialized {
                left = mid;
                right = mid;
                left_hue = mid_hue;
                right_hue = mid_hue;
                initialized = true;
                continue;
            }
            if uncut || are_in_cyclic_order(left_hue, mid_hue, right_hue) {
                uncut = false;
                if are_in_cyclic_order(left_hue, target_hue, mid_hue) {
                    right = mid;
                    right_hue = mid_hue;
                } else {
                    left = mid;
                    left_hue = mid_hue;
                }
            }
        }
        let _ = right_hue;
        (left, right)
    }

    fn midpoint(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
        [
            (a[0] + b[0]) / 2.0,
            (a[1] + b[1]) / 2.0,
            (a[2] + b[2]) / 2.0,
        ]
    }

    fn critical_plane_below(x: f64) -> i32 {
        (x - 0.5).floor() as i32
    }

    fn critical_plane_above(x: f64) -> i32 {
        (x - 0.5).ceil() as i32
    }

    fn bisect_to_limit(y: f64, target_hue: f64) -> [f64; 3] {
        let (mut left, mut right) = bisect_to_segment(y, target_hue);
        let mut left_hue = hue_of(left);
        let planes = critical_planes();
        for axis in 0..3 {
            if left[axis] == right[axis] {
                continue;
            }
            let (mut l_plane, mut r_plane) = if left[axis] < right[axis] {
                (
                    critical_plane_below(true_delinearized(left[axis])),
                    critical_plane_above(true_delinearized(right[axis])),
                )
            } else {
                (
                    critical_plane_above(true_delinearized(left[axis])),
                    critical_plane_below(true_delinearized(right[axis])),
                )
            };
            for _ in 0..8 {
                if (r_plane - l_plane).abs() <= 1 {
                    break;
                }
                let m_plane = ((l_plane + r_plane) as f64 / 2.0).floor() as i32;
                let mid_plane_coordinate = planes[m_plane as usize];
                let mid = set_coordinate(left, mid_plane_coordinate, right, axis);
                let mid_hue = hue_of(mid);
                if are_in_cyclic_order(left_hue, target_hue, mid_hue) {
                    right = mid;
                    r_plane = m_plane;
                } else {
                    left = mid;
                    left_hue = mid_hue;
                    l_plane = m_plane;
                }
            }
        }
        midpoint(left, right)
    }

    fn inverse_chromatic_adaptation(adapted: f64) -> f64 {
        let adapted_abs = adapted.abs();
        let base = (27.13 * adapted_abs / (400.0 - adapted_abs)).max(0.0);
        signum(adapted) * base.powf(1.0 / 0.42)
    }

    fn find_result_by_j(hue_radians: f64, chroma: f64, y: f64) -> Option<Argb> {
        let vc = viewing_conditions();
        let mut j = y.sqrt() * 11.0;
        let t_inner_coeff = 1.0 / (1.64 - 0.29f64.powf(vc.n)).powf(0.73);
        let e_hue = 0.25 * ((hue_radians + 2.0).cos() + 3.8);
        let p1 = e_hue * (50000.0 / 13.0) * vc.nc * vc.ncb;
        let h_sin = hue_radians.sin();
        let h_cos = hue_radians.cos();
        for iteration_round in 0..5 {
            let j_normalized = j / 100.0;
            let alpha = if chroma == 0.0 || j == 0.0 {
                0.0
            } else {
                chroma / j_normalized.sqrt()
            };
            let t = (alpha * t_inner_coeff).powf(1.0 / 0.9);
            let ac = vc.aw * j_normalized.powf(1.0 / vc.c / vc.z);
            let p2 = ac / vc.nbb;
            let gamma = 23.0 * (p2 + 0.305) * t
                / (23.0 * p1 + 11.0 * t * h_cos + 108.0 * t * h_sin);
            let a = gamma * h_cos;
            let b = gamma * h_sin;
            let r_a = (460.0 * p2 + 451.0 * a + 288.0 * b) / 1403.0;
            let g_a = (460.0 * p2 - 891.0 * a - 261.0 * b) / 1403.0;
            let b_a = (460.0 * p2 - 220.0 * a - 6300.0 * b) / 1403.0;
            let r_c_scaled = inverse_chromatic_adaptation(r_a);
            let g_c_scaled = inverse_chromatic_adaptation(g_a);
            let b_c_scaled = inverse_chromatic_adaptation(b_a);
            let linrgb = mul_vec_mat(
                [r_c_scaled, g_c_scaled, b_c_scaled],
                LINRGB_FROM_SCALED_DISCOUNT,
            );
            if linrgb[0] < 0.0 || linrgb[1] < 0.0 || linrgb[2] < 0.0 {
                return None;
            }
            let fnj = Y_FROM_LINRGB[0] * linrgb[0]
                + Y_FROM_LINRGB[1] * linrgb[1]
                + Y_FROM_LINRGB[2] * linrgb[2];
            if fnj <= 0.0 {
                return None;
            }
            if iteration_round == 4 || (fnj - y).abs() < 0.002 {
                if linrgb[0] > 100.01 || linrgb[1] > 100.01 || linrgb[2] > 100.01 {
                    return None;
                }
                return Some(argb_from_linrgb(linrgb));
            }
            j -= (fnj - y) * j / (2.0 * fnj);
        }
        None
    }

    pub fn solve_to_int(hue_degrees: f64, chroma: f64, lstar: f64) -> Argb {
        if chroma < 0.0001 || lstar < 0.0001 || lstar > 99.9999 {
            return argb_from_lstar(lstar);
        }
        let hue_degrees = sanitize_degrees_double(hue_degrees);
        let hue_radians = hue_degrees / 180.0 * std::f64::consts::PI;
        let y = y_from_lstar(lstar);
        if let Some(exact) = find_result_by_j(hue_radians, chroma, y) {
            return exact;
        }
        let linrgb = bisect_to_limit(y, hue_radians);
        argb_from_linrgb(linrgb)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_near(actual: f64, expected: f64, tolerance: f64) {
        assert!(
            (actual - expected).abs() <= tolerance,
            "expected {expected} +/- {tolerance}, got {actual}"
        );
    }

    #[test]
    fn cam16_matches_reference_values() {
        let red = Cam16::from_argb(0xffff0000);
        assert_near(red.hue, 27.408, 0.01);
        assert_near(red.chroma, 113.358, 0.02);

        let green = Cam16::from_argb(0xff00ff00);
        assert_near(green.hue, 142.140, 0.01);
        assert_near(green.chroma, 108.410, 0.02);

        let blue = Cam16::from_argb(0xff0000ff);
        assert_near(blue.hue, 282.788, 0.01);
        assert_near(blue.chroma, 87.231, 0.02);
    }

    #[test]
    fn hct_matches_reference_values() {
        let green = Hct::from_argb(0xff00ff00);
        assert_near(green.hue, 142.139, 0.01);
        assert_near(green.chroma, 108.410, 0.02);
        assert_near(green.tone, 87.737, 0.02);

        let blue = Hct::from_argb(0xff0000ff);
        assert_near(blue.hue, 282.788, 0.01);
        assert_near(blue.chroma, 87.230, 0.02);
        assert_near(blue.tone, 32.302, 0.02);

        let solved = Hct::from_hct(282.788, 87.230, 90.0);
        assert_near(solved.hue, 282.239, 0.05);
        assert_near(solved.chroma, 19.144, 0.05);
        assert_near(solved.tone, 90.035, 0.05);
    }

    #[test]
    fn tonal_palette_matches_material_blue() {
        let mut palette = TonalPalette::from_argb(0xff0000ff);
        assert_eq!(palette.tone_i(100), 0xffffffff);
        assert_eq!(palette.tone_i(95), 0xfff1efff);
        assert_eq!(palette.tone_i(90), 0xffe0e0ff);
        assert_eq!(palette.tone_i(80), 0xffbec2ff);
        assert_eq!(palette.tone_i(70), 0xff9da3ff);
        assert_eq!(palette.tone_i(60), 0xff7c84ff);
        assert_eq!(palette.tone_i(50), 0xff5a64ff);
        assert_eq!(palette.tone_i(40), 0xff343dff);
        assert_eq!(palette.tone_i(30), 0xff0000ef);
        assert_eq!(palette.tone_i(20), 0xff0001ac);
        assert_eq!(palette.tone_i(10), 0xff00006e);
        assert_eq!(palette.tone_i(0), 0xff000000);
    }
}
