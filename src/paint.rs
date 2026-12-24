//! Software drawing into a B, G, R, A canvas, shared by the platform overlays.

use crate::config::Config;

/// Paints the crosshair centered on (cx, cy) at integer scale `s`, premultiplied.
pub fn paint_crosshair(
    canvas: &mut [u8],
    (w, h): (i32, i32),
    (cx, cy): (i32, i32),
    s: i32,
    c: &Config,
) {
    let premultiply = |[r, g, b, a]: [u8; 4]| {
        let pm = |v: u8| (v as u32 * a as u32 / 255) as u8;
        [pm(b), pm(g), pm(r), a]
    };
    let mut put = |(x0, y0, x1, y1): (i32, i32, i32, i32), px: [u8; 4]| {
        for y in y0.max(0)..y1.min(h) {
            for x in x0.max(0)..x1.min(w) {
                let i = ((y * w + x) * 4) as usize;
                canvas[i..i + 4].copy_from_slice(&px);
            }
        }
    };
    let rects = c.rects(cx, cy, s);
    if c.outline {
        let (o, px) = (c.outline_width as i32 * s, premultiply(c.outline_color));
        for &(x0, y0, x1, y1) in &rects {
            put((x0 - o, y0 - o, x1 + o, y1 + o), px);
        }
    }
    for &rect in &rects {
        put(rect, premultiply(c.color));
    }
}

/// Paints the `n`x`n` B, G, R, A `frame` magnified to a circle of diameter `d` centered
/// on (cx, cy), inside a black ring `ring` pixels wide. Works row by row on the circle's
/// span, so the per-pixel cost is a table lookup and a 4-byte copy.
pub fn paint_zoom(
    canvas: &mut [u8],
    (w, h): (i32, i32),
    (cx, cy): (i32, i32),
    (n, frame): (i32, &[u8]),
    d: i32,
    ring: f32,
) {
    let (zx, zy) = (cx - d / 2, cy - d / 2);
    let r = d as f32 / 2.0;
    let inner = (r - ring).max(0.0);
    // Columns x with the pixel center inside a circle of radius `rad`, at row offset dy.
    let span = |rad: f32, dy: f32| {
        let hw = (rad * rad - dy * dy).sqrt();
        (hw >= 0.0).then(|| {
            (
                (r - hw - 0.5).ceil() as i32,
                (r + hw - 0.5).floor() as i32 + 1,
            )
        })
    };
    // Nearest-neighbour source byte offset of each destination column.
    let cols: Vec<usize> = (0..d).map(|x| (x * n / d * 4) as usize).collect();
    for y in 0..d {
        let py = zy + y;
        if !(0..h).contains(&py) {
            continue;
        }
        let dy = y as f32 + 0.5 - r;
        let Some((o0, o1)) = span(r, dy) else {
            continue;
        };
        let (i0, i1) = span(inner, dy).unwrap_or((o1, o1));
        let src = &frame[(y * n / d * n * 4) as usize..][..(n * 4) as usize];
        let row = &mut canvas[(py * w * 4) as usize..][..(w * 4) as usize];
        for x in o0.max(0).max(-zx)..o1.min(d).min(w - zx) {
            let px = ((zx + x) * 4) as usize;
            let dst = &mut row[px..px + 4];
            if (i0..i1).contains(&x) {
                let j = cols[x as usize];
                dst.copy_from_slice(&src[j..j + 4]);
            } else {
                dst.copy_from_slice(&[0, 0, 0, 255]);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::paint_zoom;

    #[test]
    fn zoom_circle() {
        // 2x2 source: distinct colors per quadrant; magnified 10x into a 20px circle.
        let frame: Vec<u8> = (0..4u8).flat_map(|i| [i, 0, 0, 255]).collect();
        let (w, h) = (24, 24);
        let mut canvas = vec![0u8; w * h * 4];
        paint_zoom(
            &mut canvas,
            (w as i32, h as i32),
            (12, 12),
            (2, &frame),
            20,
            2.0,
        );
        let px = |x: usize, y: usize| &canvas[(y * w + x) * 4..][..4];
        assert_eq!(px(7, 7), [0, 0, 0, 255]); // top-left quadrant, source pixel 0
        assert_eq!(px(16, 7), [1, 0, 0, 255]);
        assert_eq!(px(7, 16), [2, 0, 0, 255]);
        assert_eq!(px(16, 16), [3, 0, 0, 255]);
        assert_eq!(px(2, 12), [0, 0, 0, 255]); // ring at the left edge
        assert_eq!(px(3, 3), [0, 0, 0, 0]); // outside the circle stays transparent
        assert_eq!(px(0, 0), [0, 0, 0, 0]);
    }
}
