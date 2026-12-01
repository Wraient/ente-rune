//! Timeline days and their header labels, in the user's time zone.

use jiff::Timestamp;
use jiff::civil::{Date, Weekday};
use jiff::tz::TimeZone;

/// The time zone timeline days are counted in and the day "today" is, both fixed for a run so
/// labels and grouping are pure functions (scenes and tests pass UTC and a fixed date).
#[derive(Clone, Debug)]
pub struct Calendar {
    tz: TimeZone,
    today: Date,
}

impl Calendar {
    pub fn new(tz: TimeZone, now: Timestamp) -> Self {
        let today = tz.to_datetime(now).date();
        Self { tz, today }
    }

    pub fn today(&self) -> Date {
        self.today
    }

    /// The local day of an Ente creation time (epoch microseconds). Out-of-range values clamp
    /// to the nearest representable instant rather than failing the whole timeline.
    pub fn day(&self, micros: i64) -> Date {
        let ts =
            Timestamp::from_microsecond(micros).unwrap_or(if micros < 0 { Timestamp::MIN } else { Timestamp::MAX });
        self.tz.to_datetime(ts).date()
    }

    /// The header label for `day`, as web/apps/photos/src/utils/file/index.ts
    /// `fileTimelineDateString` and web/packages/base/i18n-date.ts `formattedDate` print it in
    /// en-US: "Today", "Yesterday", "Sat, Nov 21" this year, "Sat, May 25, 2024" before.
    pub fn label(&self, day: Date) -> String {
        if day == self.today {
            return "Today".into();
        }
        if self.today.yesterday().ok() == Some(day) {
            return "Yesterday".into();
        }
        let weekday = match day.weekday() {
            Weekday::Monday => "Mon",
            Weekday::Tuesday => "Tue",
            Weekday::Wednesday => "Wed",
            Weekday::Thursday => "Thu",
            Weekday::Friday => "Fri",
            Weekday::Saturday => "Sat",
            Weekday::Sunday => "Sun",
        };
        const MONTHS: [&str; 12] = [
            "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
        ];
        let month = MONTHS[(day.month() as usize).clamp(1, 12) - 1];
        if day.year() == self.today.year() {
            format!("{weekday}, {month} {}", day.day())
        } else {
            format!("{weekday}, {month} {}, {}", day.day(), day.year())
        }
    }
}

/// "406 memories" under the title (en-US `photos_count`, with `{{count, number}}` grouping).
pub fn memories(count: usize) -> String {
    match count {
        0 => "No memories".into(),
        1 => "1 memory".into(),
        n => {
            let digits = n.to_string();
            let mut out = String::with_capacity(digits.len() + digits.len() / 3);
            for (i, c) in digits.chars().enumerate() {
                if i > 0 && (digits.len() - i) % 3 == 0 {
                    out.push(',');
                }
                out.push(c);
            }
            format!("{out} memories")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::date;

    fn utc(today: Date) -> Calendar {
        let now = TimeZone::UTC.to_timestamp(today.at(12, 0, 0, 0)).unwrap();
        Calendar::new(TimeZone::UTC, now)
    }

    #[test]
    fn labels_match_the_web_app_formats() {
        let c = utc(date(2026, 12, 1));
        assert_eq!(c.label(date(2026, 12, 1)), "Today");
        assert_eq!(c.label(date(2026, 11, 30)), "Yesterday");
        assert_eq!(c.label(date(2026, 11, 21)), "Sat, Nov 21");
        assert_eq!(c.label(date(2024, 5, 25)), "Sat, May 25, 2024");
        assert_eq!(c.label(date(2025, 12, 31)), "Wed, Dec 31, 2025");
    }

    #[test]
    fn yesterday_crosses_a_year_boundary() {
        let c = utc(date(2027, 1, 1));
        assert_eq!(c.label(date(2026, 12, 31)), "Yesterday");
        assert_eq!(c.label(date(2026, 12, 30)), "Wed, Dec 30, 2026");
    }

    #[test]
    fn days_are_counted_in_the_calendar_time_zone() {
        // 2024-05-25T23:30Z is still the 25th in UTC but already the 26th in Tokyo.
        let micros = TimeZone::UTC
            .to_timestamp(date(2024, 5, 25).at(23, 30, 0, 0))
            .unwrap()
            .as_microsecond();
        assert_eq!(utc(date(2026, 1, 1)).day(micros), date(2024, 5, 25));
        let tokyo = TimeZone::fixed(jiff::tz::offset(9));
        let c = Calendar::new(tokyo, Timestamp::UNIX_EPOCH);
        assert_eq!(c.day(micros), date(2024, 5, 26));
    }

    #[test]
    fn absurd_timestamps_clamp_instead_of_failing() {
        let c = utc(date(2026, 1, 1));
        assert!(c.day(i64::MAX) > date(9000, 1, 1));
        assert!(c.day(i64::MIN) < date(-9000, 1, 1));
    }

    #[test]
    fn memory_counts_use_plural_rules_and_grouping() {
        assert_eq!(memories(0), "No memories");
        assert_eq!(memories(1), "1 memory");
        assert_eq!(memories(406), "406 memories");
        assert_eq!(memories(10_000), "10,000 memories");
        assert_eq!(memories(1_234_567), "1,234,567 memories");
    }
}
