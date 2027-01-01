//! Wallpaper analysis: downsample, cluster in Lab, and score candidate
//! colors with the Material color utilities scoring heuristic.

use std::cell::RefCell;

use super::color::{
    argb_from_lab, hex, lab_from_argb, lstar_from_y, rgb, Hct, Argb,
};

pub struct Analysis {
    pub source: Hct,
    pub avg_tone: f64,
}

struct LabPoint {
    lab: [f64; 3],
    weight: f64,
}

#[derive(Clone, Copy, Default)]
struct Bin {
    count: u32,
    r: u32,
    g: u32,
    b: u32,
}

thread_local! {
    /// Reused 15-bit colour histogram for palette analysis. Keeping the
    /// 512 KiB table per thread avoids reallocating and zeroing it on every
    /// on-demand extraction; occupied bins are reset as they are consumed.
    static BINS: RefCell<Vec<Bin>> = RefCell::new(vec![Bin::default(); 32 * 32 * 32]);
}

pub fn analyze_rgba(img: &crate::images::DecodedImage, debug: bool) -> Result<Analysis, String> {
    let (w, h) = (img.width, img.height);
    if w == 0 || h == 0 || img.data.len() < (w as usize * h as usize * 4) {
        return Err("invalid image data".to_string());
    }
    let max_dim = w.max(h);
    // Sample at most 128x128 grid points straight from the decoded buffer.
    // Avoids a full-image resize pass, which dominated palette generation.
    let (nw, nh) = if max_dim > 128 {
        let scale = 128.0 / max_dim as f64;
        (
            ((w as f64 * scale).round() as u32).max(1),
            ((h as f64 * scale).round() as u32).max(1),
        )
    } else {
        (w, h)
    };
    let xs: Vec<usize> = (0..nw)
        .map(|x| (((2 * x as u64 + 1) * w as u64) / (2 * nw as u64)).min(w as u64 - 1) as usize * 4)
        .collect();
    let ys: Vec<usize> = (0..nh)
        .map(|y| (((2 * y as u64 + 1) * h as u64) / (2 * nh as u64)).min(h as u64 - 1) as usize)
        .collect();

    // 5 bits per channel fits in a direct 32768-entry table. This avoids
    // SipHash lookups for every sampled pixel and keeps bin order deterministic.
    let mut y_sum = 0.0;
    let mut pixel_count = 0u64;
    let raw = &img.data;
    let row_stride = w as usize * 4;
    let lin = super::color::linearized_lut();
    let mut points: Vec<LabPoint> = Vec::new();
    let avg_tone = BINS.with(|cell| {
        let mut bins = cell.borrow_mut();
        for &sy in &ys {
            let row = sy * row_stride;
            for &sx in &xs {
                let idx = row + sx;
                let (r, g, b) = (raw[idx], raw[idx + 1], raw[idx + 2]);
                let key = (((r >> 3) as usize) << 10)
                    | (((g >> 3) as usize) << 5)
                    | ((b >> 3) as usize);
                let entry = &mut bins[key];
                entry.count += 1;
                entry.r += r as u32;
                entry.g += g as u32;
                entry.b += b as u32;
                // Average relative luminance, converted to L* once at the end.
                y_sum += 0.2126 * lin[r as usize]
                    + 0.7152 * lin[g as usize]
                    + 0.0722 * lin[b as usize];
                pixel_count += 1;
            }
        }
        let avg_tone = if pixel_count > 0 {
            lstar_from_y(y_sum / pixel_count as f64)
        } else {
            50.0
        };
        for bin in bins.iter_mut() {
            if bin.count == 0 {
                continue;
            }
            let count = bin.count as f64;
            let r = (bin.r as f64 / count).round() as u8;
            let g = (bin.g as f64 / count).round() as u8;
            let b = (bin.b as f64 / count).round() as u8;
            *bin = Bin::default();
            points.push(LabPoint {
                lab: lab_from_argb(rgb(r, g, b)),
                weight: count,
            });
        }
        avg_tone
    });

    if points.is_empty() {
        let source = Hct::from_argb(0xff42_85f4);
        return Ok(Analysis { source, avg_tone });
    }

    let k = 16usize.min(points.len());
    let clusters = weighted_kmeans(&mut points, k);
    let scored = score_colors(&clusters);

    if debug {
        eprintln!(
            "spectrum: {}x{} sampled ({} grid), avg_tone={:.2}, bins={}, clusters={}",
            w,
            h,
            nw * nh,
            avg_tone,
            points.len(),
            clusters.len()
        );
        for (argb, weight) in &clusters {
            let hct = Hct::from_argb(*argb);
            eprintln!(
                "  {} weight={:.0} h={:.1} c={:.1} t={:.1}",
                hex(*argb),
                weight,
                hct.hue,
                hct.chroma,
                hct.tone
            );
        }
    }

    let source = Hct::from_argb(scored);
    if debug {
        eprintln!(
            "spectrum: selected source {} h={:.1} c={:.1} t={:.1}",
            hex(scored),
            source.hue,
            source.chroma,
            source.tone
        );
    }
    Ok(Analysis { source, avg_tone })
}

fn dist2(a: [f64; 3], b: [f64; 3]) -> f64 {
    let dl = a[0] - b[0];
    let da = a[1] - b[1];
    let db = a[2] - b[2];
    dl * dl + da * da + db * db
}

#[inline(always)]
fn nearest_center(l: f32, a: f32, b: f32, cx: &[f32; 16], cy: &[f32; 16], cz: &[f32; 16]) -> usize {
    #[cfg(target_arch = "x86_64")]
    {
        // SSE2 is part of the x86-64 baseline, so this needs no runtime
        // feature check. Four packed lanes evaluate four candidate centres at
        // once; the 16 scalar comparisons to pick the winner are cheaper than
        // 16 scalar distance evaluations.
        use std::arch::x86_64::*;
        let mut best = 0usize;
        let mut best_d = f32::INFINITY;
        unsafe {
            let lv = _mm_set1_ps(l);
            let av = _mm_set1_ps(a);
            let bv = _mm_set1_ps(b);
            let mut c = 0usize;
            while c < 16 {
                let dl = _mm_sub_ps(lv, _mm_loadu_ps(cx.as_ptr().add(c)));
                let da = _mm_sub_ps(av, _mm_loadu_ps(cy.as_ptr().add(c)));
                let db = _mm_sub_ps(bv, _mm_loadu_ps(cz.as_ptr().add(c)));
                let d = _mm_add_ps(
                    _mm_add_ps(_mm_mul_ps(dl, dl), _mm_mul_ps(da, da)),
                    _mm_mul_ps(db, db),
                );
                // Horizontal minimum across the four lanes, then only decode
                // the winning lane when this group beats the running best.
                let m1 = _mm_min_ps(d, _mm_shuffle_ps(d, d, 0x4E));
                let m2 = _mm_min_ps(m1, _mm_shuffle_ps(m1, m1, 0xB1));
                let group_min = _mm_cvtss_f32(m2);
                if group_min < best_d {
                    best_d = group_min;
                    let eq = _mm_cmpeq_ps(d, _mm_set1_ps(group_min));
                    let mask = _mm_movemask_ps(eq) as u32;
                    best = c + mask.trailing_zeros() as usize;
                }
                c += 4;
            }
        }
        return best;
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        let mut best = 0usize;
        let mut best_d = f32::INFINITY;
        for c in 0..16 {
            let dl = l - cx[c];
            let da = a - cy[c];
            let db = b - cz[c];
            let d = dl * dl + da * da + db * db;
            if d < best_d {
                best_d = d;
                best = c;
            }
        }
        best
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
#[allow(clippy::too_many_arguments)]
unsafe fn assign_avx2(
    points: &[LabPoint],
    cx: &[f32; 16],
    cy: &[f32; 16],
    cz: &[f32; 16],
    assignments: &mut [u8],
    iteration: usize,
    sums: &mut [[f64; 3]; 16],
    weights: &mut [f64; 16],
) -> bool {
    use std::arch::x86_64::*;
    let cx0 = _mm256_loadu_ps(cx.as_ptr());
    let cy0 = _mm256_loadu_ps(cy.as_ptr());
    let cz0 = _mm256_loadu_ps(cz.as_ptr());
    let cx1 = _mm256_loadu_ps(cx.as_ptr().add(8));
    let cy1 = _mm256_loadu_ps(cy.as_ptr().add(8));
    let cz1 = _mm256_loadu_ps(cz.as_ptr().add(8));
    let mut changed = false;
    for (i, p) in points.iter().enumerate() {
        let lab = p.lab;
        let lv = _mm256_set1_ps(lab[0] as f32);
        let av = _mm256_set1_ps(lab[1] as f32);
        let bv = _mm256_set1_ps(lab[2] as f32);
        let dl0 = _mm256_sub_ps(lv, cx0);
        let da0 = _mm256_sub_ps(av, cy0);
        let db0 = _mm256_sub_ps(bv, cz0);
        let d0 = _mm256_add_ps(
            _mm256_add_ps(_mm256_mul_ps(dl0, dl0), _mm256_mul_ps(da0, da0)),
            _mm256_mul_ps(db0, db0),
        );
        let dl1 = _mm256_sub_ps(lv, cx1);
        let da1 = _mm256_sub_ps(av, cy1);
        let db1 = _mm256_sub_ps(bv, cz1);
        let d1 = _mm256_add_ps(
            _mm256_add_ps(_mm256_mul_ps(dl1, dl1), _mm256_mul_ps(da1, da1)),
            _mm256_mul_ps(db1, db1),
        );
        let m = _mm256_min_ps(d0, d1);
        let mut m128 = _mm_min_ps(_mm256_castps256_ps128(m), _mm256_extractf128_ps(m, 1));
        m128 = _mm_min_ps(m128, _mm_movehl_ps(m128, m128));
        m128 = _mm_min_ss(m128, _mm_shuffle_ps(m128, m128, 0x55));
        let best_d = _mm_cvtss_f32(m128);
        let target = _mm256_set1_ps(best_d);
        let eq0 = _mm256_movemask_ps(_mm256_cmp_ps(d0, target, _CMP_EQ_OQ)) as u32;
        let best = if eq0 != 0 {
            eq0.trailing_zeros() as usize
        } else {
            let eq1 = _mm256_movemask_ps(_mm256_cmp_ps(d1, target, _CMP_EQ_OQ)) as u32;
            8 + eq1.trailing_zeros() as usize
        };
        if assignments[i] != best as u8 {
            if iteration > 0 {
                changed = true;
            }
            assignments[i] = best as u8;
        }
        let w = p.weight;
        sums[best][0] += lab[0] * w;
        sums[best][1] += lab[1] * w;
        sums[best][2] += lab[2] * w;
        weights[best] += w;
    }
    changed
}

fn weighted_kmeans(points: &mut [LabPoint], k: usize) -> Vec<(Argb, f64)> {
    if points.is_empty() || k == 0 {
        return Vec::new();
    }
    let k = k.min(16).min(points.len());

    // Deterministic weighted k-means++ initialization: start with the most
    // populous bin, then repeatedly pick the bin maximizing weight * distance².
    let mut centers = [[0.0f64; 3]; 16];
    let first = points
        .iter()
        .enumerate()
        .max_by(|(_, a), (_, b)| {
            a.weight
                .partial_cmp(&b.weight)
                .unwrap_or(std::cmp::Ordering::Equal)
        })
        .map(|(i, _)| i)
        .unwrap_or(0);
    centers[0] = points[first].lab;
    let mut min_d: Vec<f64> = points.iter().map(|p| dist2(p.lab, centers[0])).collect();
    let mut count = 1usize;
    while count < k {
        let mut best_idx = 0usize;
        let mut best_score = -1.0f64;
        for (i, p) in points.iter().enumerate() {
            let score = p.weight * min_d[i];
            if score > best_score {
                best_score = score;
                best_idx = i;
            }
        }
        let next = points[best_idx].lab;
        centers[count] = next;
        count += 1;
        for (i, p) in points.iter().enumerate() {
            let d = dist2(p.lab, next);
            if d < min_d[i] {
                min_d[i] = d;
            }
        }
    }

    // Assignment runs in f32 over transposed arrays so the 16-centre scan can
    // use packed arithmetic; final centroids still accumulate in f64 so the
    // resulting cluster colours match the reference implementation.
    let n = points.len();
    let mut pl = Vec::with_capacity(n);
    let mut pa = Vec::with_capacity(n);
    let mut pb = Vec::with_capacity(n);
    for p in points.iter() {
        pl.push(p.lab[0] as f32);
        pa.push(p.lab[1] as f32);
        pb.push(p.lab[2] as f32);
    }
    let mut cx = [1.0e30f32; 16];
    let mut cy = [1.0e30f32; 16];
    let mut cz = [1.0e30f32; 16];
    for c in 0..k {
        cx[c] = centers[c][0] as f32;
        cy[c] = centers[c][1] as f32;
        cz[c] = centers[c][2] as f32;
    }
    let mut assignments = vec![0u8; n];
    #[cfg(target_arch = "x86_64")]
    let avx2 = std::arch::is_x86_feature_detected!("avx2");
    for iteration in 0..10 {
        let mut sums = [[0.0f64; 3]; 16];
        let mut weights = [0.0f64; 16];
        let mut changed = false;
        #[cfg(target_arch = "x86_64")]
        if avx2 {
            changed = unsafe {
                assign_avx2(
                    points,
                    &cx,
                    &cy,
                    &cz,
                    &mut assignments,
                    iteration,
                    &mut sums,
                    &mut weights,
                )
            };
        } else {
            for i in 0..n {
                let l = pl[i];
                let a = pa[i];
                let b = pb[i];
                let best = nearest_center(l, a, b, &cx, &cy, &cz);
                if assignments[i] != best as u8 {
                    if iteration > 0 {
                        changed = true;
                    }
                    assignments[i] = best as u8;
                }
                let p = &points[i];
                let w = p.weight;
                let lab = p.lab;
                sums[best][0] += lab[0] * w;
                sums[best][1] += lab[1] * w;
                sums[best][2] += lab[2] * w;
                weights[best] += w;
            }
        }
        #[cfg(not(target_arch = "x86_64"))]
        {
            for i in 0..n {
                let l = pl[i];
                let a = pa[i];
                let b = pb[i];
                let best = nearest_center(l, a, b, &cx, &cy, &cz);
                if assignments[i] != best as u8 {
                    if iteration > 0 {
                        changed = true;
                    }
                    assignments[i] = best as u8;
                }
                let p = &points[i];
                let w = p.weight;
                let lab = p.lab;
                sums[best][0] += lab[0] * w;
                sums[best][1] += lab[1] * w;
                sums[best][2] += lab[2] * w;
                weights[best] += w;
            }
        }
        let mut max_move = 0.0f64;
        for c in 0..k {
            if weights[c] <= 0.0 {
                continue;
            }
            let next = [
                sums[c][0] / weights[c],
                sums[c][1] / weights[c],
                sums[c][2] / weights[c],
            ];
            max_move = max_move.max(dist2(centers[c], next).sqrt());
            centers[c] = next;
            cx[c] = next[0] as f32;
            cy[c] = next[1] as f32;
            cz[c] = next[2] as f32;
        }
        if (!changed && iteration > 0) || (max_move < 0.5 && iteration > 0) {
            break;
        }
    }

    let mut weights = [0.0f64; 16];
    for (p, &c) in points.iter().zip(assignments.iter()) {
        weights[c as usize] += p.weight;
    }
    let mut result = Vec::with_capacity(k);
    for c in 0..k {
        if weights[c] <= 0.0 {
            continue;
        }
        let argb = argb_from_lab(centers[c][0], centers[c][1], centers[c][2]);
        result.push((argb, weights[c]));
    }
    result
}

/// Port of Material color utilities' `Score.score`: ranks colors by a blend of
/// usage in a 30-degree hue neighborhood and chroma closeness to 48.
fn score_colors(clusters: &[(Argb, f64)]) -> Argb {
    const TARGET_CHROMA: f64 = 48.0;
    const WEIGHT_PROPORTION: f64 = 0.7;
    const WEIGHT_CHROMA_ABOVE: f64 = 0.3;
    const WEIGHT_CHROMA_BELOW: f64 = 0.1;
    const CUTOFF_CHROMA: f64 = 5.0;
    const CUTOFF_EXCITED_PROPORTION: f64 = 0.01;

    let entries: Vec<(Argb, Hct, f64)> = clusters
        .iter()
        .map(|&(argb, weight)| (argb, Hct::from_argb(argb), weight))
        .collect();
    let population_sum: f64 = entries.iter().map(|e| e.2).sum();
    if population_sum <= 0.0 {
        return rgb(128, 128, 128);
    }

    let mut hue_population = [0.0f64; 360];
    for &(_, hct, weight) in &entries {
        let hue = hct.hue.floor() as i32;
        let hue = ((hue % 360) + 360) % 360;
        hue_population[hue as usize] += weight;
    }

    let mut excited = [0.0f64; 360];
    for hue in 0..360i32 {
        let proportion = hue_population[hue as usize] / population_sum;
        for i in (hue - 14)..(hue + 16) {
            let neighbor = ((i % 360) + 360) % 360;
            excited[neighbor as usize] += proportion;
        }
    }

    let mut scored: Vec<(Argb, f64, f64)> = Vec::new();
    for &(argb, hct, _weight) in &entries {
        let hue = (((hct.hue.round() as i32) % 360) + 360) % 360;
        let proportion = excited[hue as usize];
        if hct.chroma < CUTOFF_CHROMA || proportion <= CUTOFF_EXCITED_PROPORTION {
            continue;
        }
        let proportion_score = proportion * 100.0 * WEIGHT_PROPORTION;
        let chroma_weight = if hct.chroma < TARGET_CHROMA {
            WEIGHT_CHROMA_BELOW
        } else {
            WEIGHT_CHROMA_ABOVE
        };
        let chroma_score = (hct.chroma - TARGET_CHROMA) * chroma_weight;
        scored.push((argb, hct.chroma, proportion_score + chroma_score));
    }

    scored.sort_by(|a, b| b.2.partial_cmp(&a.2).unwrap_or(std::cmp::Ordering::Equal));
    if let Some(entry) = scored.first() {
        return entry.0;
    }

    // No cluster had enough chroma to be a meaningful accent (for example a
    // grayscale wallpaper). Falling back to Material's blue here would invent
    // a colour the wallpaper does not contain, so use the image's population
    // weighted perceptual average instead.
    weighted_average_lab(clusters)
}

/// Weighted average of the clusters in CIE L*a*b*, preserving perceived
/// lightness and keeping neutral images neutral.
fn weighted_average_lab(clusters: &[(Argb, f64)]) -> Argb {
    let mut total = 0.0;
    let mut lab = [0.0f64; 3];
    for &(argb, weight) in clusters {
        if weight <= 0.0 {
            continue;
        }
        let point = lab_from_argb(argb);
        lab[0] += point[0] * weight;
        lab[1] += point[1] * weight;
        lab[2] += point[2] * weight;
        total += weight;
    }
    if total <= 0.0 {
        return rgb(128, 128, 128);
    }
    argb_from_lab(lab[0] / total, lab[1] / total, lab[2] / total)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grayscale_clusters_stay_neutral_instead_of_falling_back_to_blue() {
        let clusters = [
            (rgb(0x80, 0x80, 0x80), 100.0),
            (rgb(0x20, 0x20, 0x20), 40.0),
            (rgb(0xe0, 0xe0, 0xe0), 60.0),
        ];
        let source = score_colors(&clusters);
        let hct = Hct::from_argb(source);
        assert!(hct.chroma < 5.0, "grayscale source became chroma {}", hct.chroma);
        let (r, g, b) = (crate::palette::color::red(source), crate::palette::color::green(source), crate::palette::color::blue(source));
        assert!((r as i32 - g as i32).abs() <= 1 && (g as i32 - b as i32).abs() <= 1);
    }
}
