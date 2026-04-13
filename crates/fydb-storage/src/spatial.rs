//! Basic GIS / spatial types and functions.
//!
//! Provides POINT, LINESTRING, and POLYGON geometry types with the following
//! spatial functions: `ST_Distance`, `ST_Within`, `ST_Contains`, `ST_AsText`,
//! `ST_GeomFromText`.

use std::fmt;

/// A 2D point (lon, lat or x, y).
#[derive(Debug, Clone, PartialEq)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

/// A line string (ordered sequence of points).
#[derive(Debug, Clone, PartialEq)]
pub struct LineString {
    pub points: Vec<Point>,
}

/// A polygon (outer ring + optional inner rings).
#[derive(Debug, Clone, PartialEq)]
pub struct Polygon {
    pub exterior: Vec<Point>,
    pub holes: Vec<Vec<Point>>,
}

/// Supported geometry variants.
#[derive(Debug, Clone, PartialEq)]
pub enum Geometry {
    Point(Point),
    LineString(LineString),
    Polygon(Polygon),
}

// --------------- WKT Serialization ---------------

impl fmt::Display for Point {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "POINT({} {})", self.x, self.y)
    }
}

impl fmt::Display for LineString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "LINESTRING(")?;
        for (i, p) in self.points.iter().enumerate() {
            if i > 0 { write!(f, ", ")?; }
            write!(f, "{} {}", p.x, p.y)?;
        }
        write!(f, ")")
    }
}

impl fmt::Display for Polygon {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "POLYGON((")?;
        for (i, p) in self.exterior.iter().enumerate() {
            if i > 0 { write!(f, ", ")?; }
            write!(f, "{} {}", p.x, p.y)?;
        }
        write!(f, ")")?;
        for hole in &self.holes {
            write!(f, ", (")?;
            for (i, p) in hole.iter().enumerate() {
                if i > 0 { write!(f, ", ")?; }
                write!(f, "{} {}", p.x, p.y)?;
            }
            write!(f, ")")?;
        }
        write!(f, ")")
    }
}

impl fmt::Display for Geometry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Geometry::Point(p) => write!(f, "{p}"),
            Geometry::LineString(l) => write!(f, "{l}"),
            Geometry::Polygon(p) => write!(f, "{p}"),
        }
    }
}

// --------------- WKT Parsing (ST_GeomFromText) ---------------

/// Parse a WKT string into a `Geometry`.
pub fn st_geom_from_text(wkt: &str) -> Result<Geometry, String> {
    let wkt = wkt.trim();
    let upper = wkt.to_ascii_uppercase();
    if upper.starts_with("POINT") {
        parse_point_wkt(wkt).map(Geometry::Point)
    } else if upper.starts_with("LINESTRING") {
        parse_linestring_wkt(wkt).map(Geometry::LineString)
    } else if upper.starts_with("POLYGON") {
        parse_polygon_wkt(wkt).map(Geometry::Polygon)
    } else {
        Err(format!("unsupported WKT type: {wkt}"))
    }
}

/// `ST_AsText` — convert geometry back to WKT.
pub fn st_as_text(geom: &Geometry) -> String {
    geom.to_string()
}

// --------------- Spatial Functions ---------------

/// Euclidean distance between two geometries (centroid-based for non-point).
pub fn st_distance(a: &Geometry, b: &Geometry) -> f64 {
    let pa = centroid(a);
    let pb = centroid(b);
    ((pa.x - pb.x).powi(2) + (pa.y - pb.y).powi(2)).sqrt()
}

/// Check if geometry `a` is entirely within polygon `b`.
pub fn st_within(a: &Geometry, b: &Geometry) -> bool {
    let Geometry::Polygon(poly) = b else {
        return false;
    };
    match a {
        Geometry::Point(p) => point_in_polygon(p, &poly.exterior),
        Geometry::LineString(ls) => ls.points.iter().all(|p| point_in_polygon(p, &poly.exterior)),
        Geometry::Polygon(inner) => inner.exterior.iter().all(|p| point_in_polygon(p, &poly.exterior)),
    }
}

/// Check if polygon `a` contains geometry `b`.
pub fn st_contains(a: &Geometry, b: &Geometry) -> bool {
    st_within(b, a)
}

// --------------- Helpers ---------------

fn centroid(geom: &Geometry) -> Point {
    match geom {
        Geometry::Point(p) => p.clone(),
        Geometry::LineString(ls) => {
            if ls.points.is_empty() {
                return Point { x: 0.0, y: 0.0 };
            }
            let n = ls.points.len() as f64;
            Point {
                x: ls.points.iter().map(|p| p.x).sum::<f64>() / n,
                y: ls.points.iter().map(|p| p.y).sum::<f64>() / n,
            }
        }
        Geometry::Polygon(poly) => {
            if poly.exterior.is_empty() {
                return Point { x: 0.0, y: 0.0 };
            }
            let n = poly.exterior.len() as f64;
            Point {
                x: poly.exterior.iter().map(|p| p.x).sum::<f64>() / n,
                y: poly.exterior.iter().map(|p| p.y).sum::<f64>() / n,
            }
        }
    }
}

/// Ray-casting point-in-polygon test.
fn point_in_polygon(point: &Point, ring: &[Point]) -> bool {
    let n = ring.len();
    if n < 3 {
        return false;
    }
    let mut inside = false;
    let mut j = n - 1;
    for i in 0..n {
        let yi = ring[i].y;
        let yj = ring[j].y;
        if ((yi > point.y) != (yj > point.y))
            && (point.x < (ring[j].x - ring[i].x) * (point.y - yi) / (yj - yi) + ring[i].x)
        {
            inside = !inside;
        }
        j = i;
    }
    inside
}

// --------------- WKT Parsers ---------------

fn parse_coord_pair(s: &str) -> Result<Point, String> {
    let parts: Vec<&str> = s.trim().split_whitespace().collect();
    if parts.len() != 2 {
        return Err(format!("invalid coordinate pair: '{s}'"));
    }
    let x = parts[0].parse::<f64>().map_err(|e| format!("bad x: {e}"))?;
    let y = parts[1].parse::<f64>().map_err(|e| format!("bad y: {e}"))?;
    Ok(Point { x, y })
}

fn parse_coord_list(s: &str) -> Result<Vec<Point>, String> {
    s.split(',').map(|part| parse_coord_pair(part)).collect()
}

fn extract_parens(s: &str) -> Result<&str, String> {
    let s = s.trim();
    if s.starts_with('(') && s.ends_with(')') {
        Ok(&s[1..s.len() - 1])
    } else {
        Err(format!("expected parenthesized content, got: '{s}'"))
    }
}

fn parse_point_wkt(wkt: &str) -> Result<Point, String> {
    let body = wkt.trim().strip_prefix("POINT").or_else(|| wkt.trim().strip_prefix("point"))
        .ok_or_else(|| "expected POINT".to_string())?;
    let inner = extract_parens(body.trim())?;
    parse_coord_pair(inner)
}

fn parse_linestring_wkt(wkt: &str) -> Result<LineString, String> {
    let upper = wkt.trim().to_ascii_uppercase();
    let body = if upper.starts_with("LINESTRING") {
        &wkt.trim()[10..]
    } else {
        return Err("expected LINESTRING".to_string());
    };
    let inner = extract_parens(body.trim())?;
    let points = parse_coord_list(inner)?;
    Ok(LineString { points })
}

fn parse_polygon_wkt(wkt: &str) -> Result<Polygon, String> {
    let upper = wkt.trim().to_ascii_uppercase();
    let body = if upper.starts_with("POLYGON") {
        &wkt.trim()[7..]
    } else {
        return Err("expected POLYGON".to_string());
    };
    let body = body.trim();
    // POLYGON((...), (...), ...)
    if !body.starts_with('(') || !body.ends_with(')') {
        return Err("expected outer parentheses".to_string());
    }
    let inner = &body[1..body.len() - 1];
    // Split on ")," to get rings
    let rings: Vec<&str> = inner.split("),").collect();
    let mut parsed_rings = Vec::new();
    for (i, ring) in rings.iter().enumerate() {
        let r = ring.trim().trim_start_matches('(').trim_end_matches(')');
        let points = parse_coord_list(r)?;
        if i == 0 && points.len() < 3 {
            return Err("polygon exterior ring must have at least 3 points".to_string());
        }
        parsed_rings.push(points);
    }
    let exterior = parsed_rings.remove(0);
    Ok(Polygon {
        exterior,
        holes: parsed_rings,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn point_wkt_round_trip() {
        let geom = st_geom_from_text("POINT(1.5 2.5)").unwrap();
        assert_eq!(st_as_text(&geom), "POINT(1.5 2.5)");
    }

    #[test]
    fn linestring_wkt_round_trip() {
        let geom = st_geom_from_text("LINESTRING(0 0, 1 1, 2 0)").unwrap();
        assert_eq!(st_as_text(&geom), "LINESTRING(0 0, 1 1, 2 0)");
    }

    #[test]
    fn polygon_wkt_round_trip() {
        let geom = st_geom_from_text("POLYGON((0 0, 10 0, 10 10, 0 10, 0 0))").unwrap();
        let text = st_as_text(&geom);
        assert!(text.starts_with("POLYGON("));
    }

    #[test]
    fn st_distance_points() {
        let a = st_geom_from_text("POINT(0 0)").unwrap();
        let b = st_geom_from_text("POINT(3 4)").unwrap();
        let d = st_distance(&a, &b);
        assert!((d - 5.0).abs() < 1e-10);
    }

    #[test]
    fn st_within_point_in_polygon() {
        let point = st_geom_from_text("POINT(5 5)").unwrap();
        let poly = st_geom_from_text("POLYGON((0 0, 10 0, 10 10, 0 10, 0 0))").unwrap();
        assert!(st_within(&point, &poly));
    }

    #[test]
    fn st_within_point_outside_polygon() {
        let point = st_geom_from_text("POINT(15 15)").unwrap();
        let poly = st_geom_from_text("POLYGON((0 0, 10 0, 10 10, 0 10, 0 0))").unwrap();
        assert!(!st_within(&point, &poly));
    }

    #[test]
    fn st_contains_polygon_contains_point() {
        let poly = st_geom_from_text("POLYGON((0 0, 10 0, 10 10, 0 10, 0 0))").unwrap();
        let point = st_geom_from_text("POINT(5 5)").unwrap();
        assert!(st_contains(&poly, &point));
    }
}
