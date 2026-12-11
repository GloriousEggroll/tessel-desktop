//! Sunrise and sunset for a place on Earth, and which part of the day a
//! moment falls in. Pure arithmetic: no clock, no files.
//!
//! The formulas are NOAA's (the "General Solar Position Calculations" of
//! the NOAA Global Monitoring Laboratory solar calculator): the sun's
//! declination and the equation of time for the moment, then the hour angle
//! at which the top of the sun touches the horizon, allowing for refraction
//! (a zenith of 90.833°). Each event is worked out again at its own time, so
//! the times are good to about a minute everywhere the sun rises and sets.
//!
//! Near the poles the sun may stay up or stay down all day. [`sun_day`]
//! reports that as [`SunDay::PolarDay`] or [`SunDay::PolarNight`] instead
//! of inventing times, and [`sun_phase`] then stays in day or night until
//! the next real sunrise or sunset, however many weeks away that is.
//!
//! Times are Unix seconds (UTC). Latitude is degrees north, longitude
//! degrees east (Alaska is negative).

/// The zenith angle of sunrise and sunset: the top of the sun on the
/// horizon, seen through the atmosphere.
pub const ZENITH: f64 = 90.833;

const DAY: i64 = 86_400;

/// The sun on one day at one place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SunDay {
    /// Sunrise and sunset, Unix seconds. Sunset can fall on the next UTC day.
    Normal { sunrise: i64, sunset: i64 },
    /// The sun does not set.
    PolarDay,
    /// The sun does not rise.
    PolarNight,
}

/// Day or night now, and when that changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Phase {
    pub day: bool,
    /// The next moment the phase changes, `None` when it does not change
    /// within the searched span (more than a year).
    pub next_change: Option<i64>,
}

fn julian_century(unix: f64) -> f64 {
    (unix / DAY as f64 + 2_440_587.5 - 2_451_545.0) / 36_525.0
}

/// (declination in degrees, equation of time in minutes) at a moment.
pub fn declination_and_equation_of_time(unix: f64) -> (f64, f64) {
    let t = julian_century(unix);
    let mean_longitude = (280.46646 + t * (36_000.76983 + t * 0.000_303_2)).rem_euclid(360.0);
    let mean_anomaly = 357.52911 + t * (35_999.05029 - 0.000_153_7 * t);
    let eccentricity = 0.016_708_634 - t * (0.000_042_037 + 0.000_000_126_7 * t);
    let m = mean_anomaly.to_radians();
    let center = m.sin() * (1.914602 - t * (0.004817 + 0.000014 * t)) + (2.0 * m).sin() * (0.019993 - 0.000101 * t)
        + (3.0 * m).sin() * 0.000289;
    let true_longitude = mean_longitude + center;
    let omega = (125.04 - 1934.136 * t).to_radians();
    let apparent_longitude = true_longitude - 0.00569 - 0.00478 * omega.sin();
    let mean_obliquity = 23.0 + (26.0 + (21.448 - t * (46.815 + t * (0.00059 - t * 0.001813))) / 60.0) / 60.0;
    let obliquity = (mean_obliquity + 0.00256 * omega.cos()).to_radians();
    let declination = (obliquity.sin() * apparent_longitude.to_radians().sin()).asin().to_degrees();
    let y = (obliquity / 2.0).tan().powi(2);
    let l0 = mean_longitude.to_radians();
    let equation = y * (2.0 * l0).sin() - 2.0 * eccentricity * m.sin() + 4.0 * eccentricity * y * m.sin() * (2.0 * l0).cos()
        - 0.5 * y * y * (4.0 * l0).sin() - 1.25 * eccentricity * eccentricity * (2.0 * m).sin();
    (declination, 4.0 * equation.to_degrees())
}

/// The sun's elevation above the horizon in degrees (no refraction).
pub fn solar_elevation(unix: f64, latitude: f64, longitude: f64) -> f64 {
    let (declination, equation) = declination_and_equation_of_time(unix);
    let minutes = (unix.rem_euclid(DAY as f64)) / 60.0;
    let true_solar_time = (minutes + equation + 4.0 * longitude).rem_euclid(1440.0);
    let hour_angle = (true_solar_time / 4.0 - 180.0).to_radians();
    let (lat, dec) = (latitude.to_radians(), declination.to_radians());
    (lat.sin() * dec.sin() + lat.cos() * dec.cos() * hour_angle.cos()).clamp(-1.0, 1.0).asin().to_degrees()
}

/// The cosine of the sunrise hour angle; outside -1..1 the sun does not
/// cross the horizon (below -1 it stays up, above 1 it stays down).
fn hour_angle_cosine(latitude: f64, declination: f64) -> f64 {
    let (lat, dec) = (latitude.to_radians(), declination.to_radians());
    ZENITH.to_radians().cos() / (lat.cos() * dec.cos()) - lat.tan() * dec.tan()
}

/// Solar noon of UTC day `day` (days since 1970-01-01) at `longitude`, in
/// Unix seconds.
pub fn solar_noon(day: i64, longitude: f64) -> f64 {
    let midnight = (day * DAY) as f64;
    let mut noon = midnight + (720.0 - 4.0 * longitude) * 60.0;
    for _ in 0..2 {
        let (_, equation) = declination_and_equation_of_time(noon);
        noon = midnight + (720.0 - 4.0 * longitude - equation) * 60.0;
    }
    noon
}

/// Sunrise and sunset around the solar noon of UTC day `day` (days since
/// 1970-01-01). Latitudes are clamped just short of the poles.
pub fn sun_day(day: i64, latitude: f64, longitude: f64) -> SunDay {
    let latitude = latitude.clamp(-89.99, 89.99);
    let noon = solar_noon(day, longitude);
    let (declination, _) = declination_and_equation_of_time(noon);
    let cosine = hour_angle_cosine(latitude, declination);
    if cosine > 1.0 {
        return SunDay::PolarNight;
    }
    if cosine < -1.0 {
        return SunDay::PolarDay;
    }
    let midnight = (day * DAY) as f64;
    let event = |sign: f64| -> f64 {
        let mut hour_angle = cosine.acos().to_degrees();
        let mut time = noon + sign * hour_angle * 240.0;
        for _ in 0..3 {
            let (declination, equation) = declination_and_equation_of_time(time);
            let cosine = hour_angle_cosine(latitude, declination);
            if !(-1.0..=1.0).contains(&cosine) {
                break;
            }
            hour_angle = cosine.acos().to_degrees();
            // Solar noon of this day from the equation of time at the event.
            let noon = midnight + (720.0 - 4.0 * longitude - equation) * 60.0;
            time = noon + sign * hour_angle * 240.0;
        }
        time
    };
    SunDay::Normal { sunrise: event(-1.0).round() as i64, sunset: event(1.0).round() as i64 }
}

/// The sunrises (`true`) and sunsets (`false`) of UTC days `first..=last`,
/// in time order.
///
/// Very near a pole the sun can go from never setting one day to never
/// rising the next without a day of ordinary sunrise and sunset in between
/// (it circles along the horizon for a few hours). That crossing is found
/// by bisection on the sun's height and counts as the sunset or sunrise.
pub fn sun_events(first: i64, last: i64, latitude: f64, longitude: f64) -> Vec<(i64, bool)> {
    let mut events = Vec::new();
    let mut previous = sun_day(first - 1, latitude, longitude);
    for day in first..=last {
        let today = sun_day(day, latitude, longitude);
        match (previous, today) {
            (_, SunDay::Normal { sunrise, sunset }) => {
                events.push((sunrise, true));
                events.push((sunset, false));
            }
            (SunDay::PolarDay, SunDay::PolarNight) | (SunDay::PolarNight, SunDay::PolarDay) => {
                let rises = today == SunDay::PolarDay;
                let up = |time: f64| solar_elevation(time, latitude, longitude) > 90.0 - ZENITH;
                let (mut low, mut high) = (solar_noon(day - 1, longitude), solar_noon(day, longitude));
                while high - low > 1.0 {
                    let middle = (low + high) / 2.0;
                    if up(middle) == rises { high = middle } else { low = middle }
                }
                events.push((high.round() as i64, rises));
            }
            _ => {}
        }
        previous = today;
    }
    events.sort();
    events
}

/// The phase at `now` from switch moments (`(time, becomes_day)`, any
/// order). The last switch at or before `now` decides; with none before it
/// `before` is used. The next change is the first later switch to the other
/// phase. Switches that do not change anything are ignored.
pub fn phase_from_events(now: i64, events: &[(i64, bool)], before: bool) -> Phase {
    let mut sorted = events.to_vec();
    sorted.sort();
    let day = sorted.iter().rev().find(|(time, _)| *time <= now).map_or(before, |(_, day)| *day);
    let next_change = sorted.iter().find(|(time, becomes)| *time > now && *becomes != day).map(|(time, _)| *time);
    Phase { day, next_change }
}

/// Day while the sun is up, night while it is down, at `now`. During polar
/// day or night the phase holds until the next real sunrise or sunset; the
/// search for it covers a little over a year.
pub fn sun_phase(now: i64, latitude: f64, longitude: f64) -> Phase {
    let today = now.div_euclid(DAY);
    let mut events = sun_events(today - 2, today + 2, latitude, longitude);
    let before = events.iter().rev().find(|(time, _)| *time <= now).map(|(_, day)| *day);
    let day = before.unwrap_or_else(|| match sun_day(today, latitude, longitude) {
        SunDay::PolarDay => true,
        SunDay::PolarNight => false,
        SunDay::Normal { .. } => solar_elevation(now as f64, latitude, longitude) > 90.0 - ZENITH,
    });
    let mut phase = phase_from_events(now, &events, day);
    let mut searched = today + 2;
    while phase.next_change.is_none() && searched < today + 400 {
        let first = searched + 1;
        searched += 30;
        events = sun_events(first, searched, latitude, longitude);
        phase.next_change = events.iter().find(|(time, becomes)| *time > now && *becomes != day).map(|(time, _)| *time);
    }
    phase
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Days since 1970-01-01 of a Gregorian date.
    fn day_number(year: i64, month: i64, day: i64) -> i64 {
        let (y, m) = if month <= 2 { (year - 1, month + 9) } else { (year, month - 3) };
        let era = y.div_euclid(400);
        let yoe = y - era * 400;
        let doy = (153 * m + 2) / 5 + day - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        era * 146_097 + doe - 719_468
    }

    /// Unix seconds of a UTC date and time.
    fn utc(year: i64, month: i64, day: i64, hour: i64, minute: i64) -> i64 {
        day_number(year, month, day) * DAY + hour * 3600 + minute * 60
    }

    fn assert_near(actual: i64, expected: i64, what: &str) {
        let minutes = (actual - expected) as f64 / 60.0;
        assert!(minutes.abs() <= 2.0, "{what}: off by {minutes:.1} minutes (got {actual}, want {expected})");
    }

    fn normal(day: SunDay) -> (i64, i64) {
        match day {
            SunDay::Normal { sunrise, sunset } => (sunrise, sunset),
            other => panic!("expected sunrise and sunset, got {other:?}"),
        }
    }

    const ANCHORAGE: (f64, f64) = (61.2181, -149.9003);
    const UTQIAGVIK: (f64, f64) = (71.2906, -156.7886);

    #[test]
    fn dates_convert() {
        assert_eq!(day_number(1970, 1, 1), 0);
        assert_eq!(day_number(2000, 1, 1), 10_957);
        assert_eq!(utc(2026, 12, 11, 0, 0), 1_796_947_200);
    }

    #[test]
    fn anchorage_on_the_solstices() {
        // NOAA solar calculator: 2026-06-21 sunrise 04:20 AKDT (12:20 UTC),
        // sunset 23:42 AKDT (07:42 UTC on the 22nd).
        let (rise, set) = normal(sun_day(day_number(2026, 6, 21), ANCHORAGE.0, ANCHORAGE.1));
        assert_near(rise, utc(2026, 6, 21, 12, 20), "Anchorage June sunrise");
        assert_near(set, utc(2026, 6, 22, 7, 42), "Anchorage June sunset");
        // 2026-12-21 sunrise 10:14 AKST (19:14 UTC), sunset 15:42 AKST (00:42 UTC on the 22nd).
        let (rise, set) = normal(sun_day(day_number(2026, 12, 21), ANCHORAGE.0, ANCHORAGE.1));
        assert_near(rise, utc(2026, 12, 21, 19, 14), "Anchorage December sunrise");
        assert_near(set, utc(2026, 12, 22, 0, 42), "Anchorage December sunset");
        // A 5 h 28 min day in December, 19 h 22 min in June.
        assert!((set - rise - (5 * 3600 + 28 * 60)).abs() <= 180);
    }

    #[test]
    fn mid_latitudes_and_the_southern_hemisphere() {
        // London, 2026-06-21: sunrise 03:43 UTC, sunset 20:21 UTC.
        let (rise, set) = normal(sun_day(day_number(2026, 6, 21), 51.5074, -0.1278));
        assert_near(rise, utc(2026, 6, 21, 3, 43), "London sunrise");
        assert_near(set, utc(2026, 6, 21, 20, 21), "London sunset");
        // Sydney, 2026-12-21: sunrise 05:41 AEDT (18:41 UTC on the 20th),
        // sunset 20:05 AEDT (09:05 UTC).
        let (rise, set) = normal(sun_day(day_number(2026, 12, 21), -33.8688, 151.2093));
        assert_near(rise, utc(2026, 12, 20, 18, 41), "Sydney sunrise");
        assert_near(set, utc(2026, 12, 21, 9, 5), "Sydney sunset");
        // Quito, near the equator: about twelve hours either way, all year.
        for (month, day) in [(3, 20), (6, 21), (12, 21)] {
            let (rise, set) = normal(sun_day(day_number(2026, month, day), -0.1807, -78.4678));
            assert!((set - rise - 12 * 3600).abs() < 15 * 60, "Quito day length {}", set - rise);
        }
    }

    #[test]
    fn polar_day_and_night() {
        // Utqiagvik: the sun does not rise from about 18 November to 22
        // January, and does not set from about 11 May to 1 August.
        assert_eq!(sun_day(day_number(2026, 12, 21), UTQIAGVIK.0, UTQIAGVIK.1), SunDay::PolarNight);
        assert_eq!(sun_day(day_number(2026, 6, 21), UTQIAGVIK.0, UTQIAGVIK.1), SunDay::PolarDay);
        assert!(matches!(sun_day(day_number(2026, 3, 20), UTQIAGVIK.0, UTQIAGVIK.1), SunDay::Normal { .. }));
        // Southern summer at the South Pole station, winter at the North Pole.
        assert_eq!(sun_day(day_number(2026, 12, 21), -90.0, 0.0), SunDay::PolarDay);
        assert_eq!(sun_day(day_number(2026, 12, 21), 90.0, 0.0), SunDay::PolarNight);

        // In the polar night it stays night, and the next change is the
        // first sunrise of the year, in late January.
        let now = utc(2026, 12, 21, 22, 0);
        let phase = sun_phase(now, UTQIAGVIK.0, UTQIAGVIK.1);
        assert!(!phase.day);
        let next = phase.next_change.expect("a sunrise in January");
        assert!(next > utc(2027, 1, 18, 0, 0) && next < utc(2027, 1, 26, 0, 0), "first sunrise at {next}");
        // Midsummer: day until the first sunset in late July or early August.
        let phase = sun_phase(utc(2026, 6, 21, 12, 0), UTQIAGVIK.0, UTQIAGVIK.1);
        assert!(phase.day);
        let next = phase.next_change.expect("a sunset in summer");
        assert!(next > utc(2026, 7, 28, 0, 0) && next < utc(2026, 8, 5, 0, 0), "first sunset at {next}");
        // At the pole itself the sun sets once a year, around the equinox.
        let phase = sun_phase(utc(2026, 12, 21, 0, 0), -90.0, 0.0);
        assert!(phase.day);
        let next = phase.next_change.expect("the autumn sunset");
        assert!(next > utc(2027, 3, 15, 0, 0) && next < utc(2027, 4, 1, 0, 0), "pole sunset at {next}");
    }

    #[test]
    fn phase_follows_sunrise_and_sunset() {
        let (rise, set) = normal(sun_day(day_number(2026, 12, 21), ANCHORAGE.0, ANCHORAGE.1));
        // Before sunrise: night until sunrise.
        assert_eq!(sun_phase(rise - 60, ANCHORAGE.0, ANCHORAGE.1), Phase { day: false, next_change: Some(rise) });
        // At sunrise and during the day: day until sunset.
        assert_eq!(sun_phase(rise, ANCHORAGE.0, ANCHORAGE.1), Phase { day: true, next_change: Some(set) });
        assert_eq!(sun_phase(rise + 3600, ANCHORAGE.0, ANCHORAGE.1), Phase { day: true, next_change: Some(set) });
        // After sunset: night until tomorrow's sunrise.
        let (tomorrow, _) = normal(sun_day(day_number(2026, 12, 22), ANCHORAGE.0, ANCHORAGE.1));
        assert_eq!(sun_phase(set + 1, ANCHORAGE.0, ANCHORAGE.1), Phase { day: false, next_change: Some(tomorrow) });
        // The phase agrees with the sun's height a few minutes from the events.
        for (time, day) in [(rise + 600, true), (set - 600, true), (rise - 600, false), (set + 600, false)] {
            assert_eq!(solar_elevation(time as f64, ANCHORAGE.0, ANCHORAGE.1) > -0.833, day);
        }
    }

    #[test]
    fn phase_from_switch_times() {
        let events = [(100, true), (200, false), (1100, true), (1200, false)];
        assert_eq!(phase_from_events(50, &events, false), Phase { day: false, next_change: Some(100) });
        assert_eq!(phase_from_events(100, &events, false), Phase { day: true, next_change: Some(200) });
        assert_eq!(phase_from_events(150, &events, false), Phase { day: true, next_change: Some(200) });
        assert_eq!(phase_from_events(500, &events, false), Phase { day: false, next_change: Some(1100) });
        assert_eq!(phase_from_events(5000, &events, false), Phase { day: false, next_change: None });
        // A repeated switch to the same phase is not a change.
        assert_eq!(phase_from_events(0, &[(10, true), (20, true), (30, false)], true), Phase { day: true, next_change: Some(30) });
        assert_eq!(phase_from_events(0, &[], true), Phase { day: true, next_change: None });
    }
}
