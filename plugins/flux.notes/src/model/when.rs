//! When a note was changed, as the list tells it.

use flux_plugin_api::system::LocalTime;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum When {
    /// Within a minute.
    Now,
    Today {
        hour: u32,
        minute: u32,
    },
    Yesterday,
    /// `year` — when it isn't this one.
    Day {
        day: u32,
        month: u32,
        year: Option<i32>,
    },
}

/// `at` as it is told at `now`, both in the person's time zone and in seconds too.
pub(crate) fn when(at: (i64, LocalTime), now: (i64, LocalTime)) -> When {
    let ((at, there), (now, here)) = (at, now);
    if (0..60).contains(&(now - at)) {
        return When::Now;
    }
    match here.day_number() - there.day_number() {
        0 => When::Today {
            hour: there.hour,
            minute: there.minute,
        },
        1 => When::Yesterday,
        _ => When::Day {
            day: there.day,
            month: there.month,
            year: (there.year != here.year).then_some(there.year),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tells_a_moment() {
        // 2026-12-25 01:30 in Moscow.
        let now = 1_798_151_400;
        let told = |at: i64| {
            let local = |at| (at, LocalTime::at(at, 3 * 3600));
            when(local(at), local(now))
        };
        assert_eq!(told(now), When::Now);
        assert_eq!(told(now - 59), When::Now);
        assert_eq!(
            told(now - 3600),
            When::Today {
                hour: 0,
                minute: 30
            }
        );
        assert_eq!(told(now - 2 * 3600), When::Yesterday);
        let day = |day, month, year| When::Day { day, month, year };
        assert_eq!(told(now - 2 * 86_400), day(23, 12, None));
        assert_eq!(told(now - 365 * 86_400), day(25, 12, Some(2025)));
        // A clock set back: the note is from the future.
        assert_eq!(told(now + 86_400), day(26, 12, None));
        assert_eq!(
            told(now + 60),
            When::Today {
                hour: 1,
                minute: 31
            }
        );
    }
}
