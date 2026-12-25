use pf_core::{Point, TabSettings};

/// Split a closed contour into laser-on cuts and laser-off bridges.
pub(crate) fn split_tabs(
    points: &[Point],
    closed: bool,
    settings: TabSettings,
) -> Vec<(bool, Vec<Point>)> {
    if !settings.enabled || !closed || points.len() < 4 || settings.count == 0 {
        return vec![(true, points.to_vec())];
    }
    let mut cumulative = vec![0.0];
    for pair in points.windows(2) {
        cumulative.push(cumulative.last().copied().unwrap_or(0.0) + pair[0].distance(pair[1]));
    }
    let length = *cumulative.last().unwrap_or(&0.0);
    if length <= f64::EPSILON {
        return vec![(true, points.to_vec())];
    }
    let spacing = length / f64::from(settings.count);
    let half = settings.width_mm.min(spacing * 0.45) * 0.5;
    let mut boundaries = vec![0.0, length];
    for tab in 0..settings.count {
        let center = f64::from(tab) * spacing;
        for boundary in [center - half, center + half] {
            let boundary = boundary.rem_euclid(length);
            if boundary > 1e-9 && boundary < length - 1e-9 {
                boundaries.push(boundary);
            }
        }
    }
    boundaries.sort_by(f64::total_cmp);
    boundaries.dedup_by(|a, b| (*a - *b).abs() <= 1e-9);
    let mut spans = Vec::with_capacity(boundaries.len());
    for window in boundaries.windows(2) {
        let (start, end) = (window[0], window[1]);
        if end - start <= 1e-9 {
            continue;
        }
        let midpoint = (start + end) * 0.5;
        let in_tab = (0..settings.count).any(|tab| {
            let center = f64::from(tab) * spacing;
            let direct = (midpoint - center).abs();
            direct.min(length - direct) < half
        });
        let mut span = vec![point_at(points, &cumulative, start)];
        for (index, &distance) in cumulative
            .iter()
            .enumerate()
            .skip(1)
            .take(points.len().saturating_sub(2))
        {
            if distance > start + 1e-9 && distance < end - 1e-9 {
                span.push(points[index]);
            }
        }
        span.push(point_at(points, &cumulative, end));
        if span.len() >= 2 {
            spans.push((!in_tab, span));
        }
    }
    spans
}

fn point_at(points: &[Point], cumulative: &[f64], distance: f64) -> Point {
    let index = cumulative
        .partition_point(|&length| length < distance)
        .saturating_sub(1);
    let Some((&start, &end)) = points.get(index).zip(points.get(index + 1)) else {
        return points.last().copied().unwrap_or(Point::ORIGIN);
    };
    let segment = cumulative[index + 1] - cumulative[index];
    if segment <= f64::EPSILON {
        return end;
    }
    let t = ((distance - cumulative[index]) / segment).clamp(0.0, 1.0);
    Point::new(
        start.x + (end.x - start.x) * t,
        start.y + (end.y - start.y) * t,
    )
}
