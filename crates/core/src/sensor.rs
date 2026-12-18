//! What a test makes a device believe about the world around it: where it is, and a walk through places
//! (decision D485). The platforms differ in how they take a position; this is the part they share.

use std::time::Duration;

/// A place on the earth, in degrees.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Fix {
    pub lat: f64,
    pub lon: f64,
}

impl Fix {
    /// `37.7749,-122.4194`: latitude, then longitude, in degrees.
    pub fn parse(text: &str) -> Result<Fix, String> {
        let bad = || {
            format!(
                "{text:?} is not a place: write latitude,longitude in degrees, such as 37.7749,-122.4194"
            )
        };
        let (lat, lon) = text.split_once(',').ok_or_else(bad)?;
        let (lat, lon): (f64, f64) = (
            lat.trim().parse().map_err(|_| bad())?,
            lon.trim().parse().map_err(|_| bad())?,
        );
        if !(-90.0..=90.0).contains(&lat) || !(-180.0..=180.0).contains(&lon) {
            return Err(format!(
                "{text:?} is off the map: latitude is -90 to 90 and longitude -180 to 180, latitude first"
            ));
        }
        Ok(Fix { lat, lon })
    }

    /// The meters between two places, along the earth's surface.
    pub fn meters_to(self, to: Fix) -> f64 {
        const EARTH_M: f64 = 6_371_008.8;
        let (a, b) = (self.lat.to_radians(), to.lat.to_radians());
        let (dlat, dlon) = (b - a, (to.lon - self.lon).to_radians());
        let h = (dlat / 2.0).sin().powi(2) + a.cos() * b.cos() * (dlon / 2.0).sin().powi(2);
        2.0 * EARTH_M * h.sqrt().asin()
    }

    fn towards(self, to: Fix, share: f64) -> Fix {
        Fix {
            lat: self.lat + (to.lat - self.lat) * share,
            lon: self.lon + (to.lon - self.lon) * share,
        }
    }

    /// The coordinates as a reply prints them.
    pub fn show(self) -> String {
        format!("{:.5},{:.5}", self.lat, self.lon)
    }
}

/// A route given as places separated by `;`, or as the text of a GPX file (its track points, else its route points,
/// else its waypoints, in file order).
pub fn route(text: &str) -> Result<Vec<Fix>, String> {
    let fixes = if text.trim_start().starts_with('<') {
        gpx(text)?
    } else {
        text.split(';')
            .map(Fix::parse)
            .collect::<Result<Vec<_>, _>>()?
    };
    if fixes.len() < 2 {
        return Err("a walk needs two places or more: `sensor location walk \"37.77,-122.41;37.78,-122.40\"`, or a GPX file".into());
    }
    Ok(fixes)
}

fn gpx(xml: &str) -> Result<Vec<Fix>, String> {
    for tag in ["trkpt", "rtept", "wpt"] {
        let open = format!("<{tag}");
        let mut fixes = Vec::new();
        let mut rest = xml;
        while let Some(at) = rest.find(&open) {
            rest = &rest[at + open.len()..];
            if !rest.starts_with(|c: char| c.is_whitespace()) {
                continue;
            }
            let end = rest.find('>').ok_or("a GPX point is not closed")?;
            let attrs = &rest[..end];
            let attr = |name: &str| -> Option<f64> {
                let key = format!("{name}=");
                let from = attrs.find(&key)? + key.len();
                let quote = attrs[from..]
                    .chars()
                    .next()
                    .filter(|q| matches!(q, '"' | '\''))?;
                let value = &attrs[from + 1..];
                value[..value.find(quote)?].parse().ok()
            };
            match (attr("lat"), attr("lon")) {
                (Some(lat), Some(lon)) => fixes.push(Fix::parse(&format!("{lat},{lon}"))?),
                _ => return Err(format!("a GPX <{tag}> has no lat and lon")),
            }
            rest = &rest[end..];
        }
        if !fixes.is_empty() {
            return Ok(fixes);
        }
    }
    Err("this GPX file has no track points, route points or waypoints".into())
}

/// What a test sets on a device.
#[derive(Debug, Clone, PartialEq)]
pub enum SensorOp {
    /// Where the device is, until `LocationClear`.
    Location(Fix),
    /// The device finds its own place again.
    LocationClear,
    /// The device's network is this, until `NetworkClear`.
    Network(Link),
    /// The device's network is as it was.
    NetworkClear,
}

/// A network a test puts a device on (decision D488).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Link {
    Offline,
    G2,
    G3,
    Lte,
    Lossy,
}

impl Link {
    pub const NAMES: &'static str = "offline, 2g, 3g, lte or lossy";

    pub fn parse(text: &str) -> Result<Link, String> {
        match text.to_ascii_lowercase().as_str() {
            "offline" => Ok(Link::Offline),
            "2g" | "edge" => Ok(Link::G2),
            "3g" | "umts" => Ok(Link::G3),
            "lte" | "4g" => Ok(Link::Lte),
            "lossy" => Ok(Link::Lossy),
            _ => Err(format!(
                "{text:?} is not a network: use {}, or `full` (or `clear`) to put the network back",
                Link::NAMES
            )),
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Link::Offline => "offline",
            Link::G2 => "2g",
            Link::G3 => "3g",
            Link::Lte => "lte",
            Link::Lossy => "lossy",
        }
    }
}

/// One place the device is told at a time into a walk.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Stop {
    pub at: Duration,
    pub fix: Fix,
}

/// The longest walk phonedriver plays.
pub const MAX_WALK: Duration = Duration::from_secs(600);

/// A walk along `route` at `speed` meters a second, a place each second, with every place of the route told at the
/// moment the walker reaches it.
pub fn walk(route: &[Fix], speed: f64) -> Result<(Vec<Stop>, f64), String> {
    if !(speed.is_finite() && speed > 0.0) {
        return Err("--speed is meters a second and more than 0".into());
    }
    let mut stops = vec![Stop {
        at: Duration::ZERO,
        fix: route[0],
    }];
    let mut meters = 0.0;
    for pair in route.windows(2) {
        let leg = pair[0].meters_to(pair[1]);
        let (start, end) = (meters / speed, (meters + leg) / speed);
        let mut t = start.floor() + 1.0;
        while t < end {
            stops.push(Stop {
                at: Duration::from_secs_f64(t),
                fix: pair[0].towards(pair[1], (t - start) / (end - start)),
            });
            t += 1.0;
        }
        meters += leg;
        stops.push(Stop {
            at: Duration::from_secs_f64(end),
            fix: pair[1],
        });
    }
    let total = Duration::from_secs_f64(meters / speed);
    if total > MAX_WALK {
        return Err(format!(
            "this walk is {meters:.0} m, {} s at {speed} m/s, and a walk plays for 600 s at most: raise --speed (at least {:.1} m/s for this route)",
            total.as_secs(),
            meters / MAX_WALK.as_secs_f64()
        ));
    }
    Ok((stops, meters))
}
