//! How dates and times read in the interface.

use jiff::{Timestamp, ToSpan, Zoned, civil::Date, tz::TimeZone};

/// Today's date where the server runs. Set `TZ` to your team's time zone.
pub fn today() -> Date {
    Zoned::now().date()
}

/// How a due date relates to today, which decides its color.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Urgency {
    Overdue,
    /// Due today or tomorrow.
    Soon,
    Later,
}

pub fn urgency(due: &str) -> Urgency {
    let Ok(date) = due.parse::<Date>() else {
        return Urgency::Later;
    };
    let today = today();
    if date < today {
        Urgency::Overdue
    } else if date <= today.checked_add(1.day()).unwrap_or(today) {
        Urgency::Soon
    } else {
        Urgency::Later
    }
}

/// How many days ago a due date passed, when it has.
pub fn days_late(due: &str) -> Option<i64> {
    let date = due.parse::<Date>().ok()?;
    let days = i64::from(today().since(date).ok()?.get_days());
    (days > 0).then_some(days)
}

/// Whether a due date falls within the next seven days, today included.
pub fn due_this_week(due: &str) -> bool {
    let Ok(date) = due.parse::<Date>() else {
        return false;
    };
    let today = today();
    date >= today && date <= today.checked_add(7.days()).unwrap_or(today)
}

/// A due date as people say it: `Today`, `Tomorrow`, `Nov 30`, or `Nov 30, 2027`.
pub fn due_label(due: &str) -> String {
    let Ok(date) = due.parse::<Date>() else {
        return due.to_owned();
    };
    let today = today();
    if date == today {
        "Today".to_owned()
    } else if Some(date) == today.checked_add(1.day()).ok() {
        "Tomorrow".to_owned()
    } else if Some(date) == today.checked_sub(1.day()).ok() {
        "Yesterday".to_owned()
    } else if date.year() == today.year() {
        date.strftime("%b %-d").to_string()
    } else {
        date.strftime("%b %-d, %Y").to_string()
    }
}

/// A day as it is written down for later: `Nov 30`, or `Nov 30, 2027` in another year.
pub fn date_label(day: &str) -> String {
    let Ok(date) = day.parse::<Date>() else {
        return day.to_owned();
    };
    if date.year() == today().year() {
        date.strftime("%b %-d").to_string()
    } else {
        date.strftime("%b %-d, %Y").to_string()
    }
}

/// A day inside a sentence: `today`, `tomorrow`, `Nov 30`.
pub fn day_in_words(day: &str) -> String {
    match due_label(day).as_str() {
        word @ ("Today" | "Tomorrow" | "Yesterday") => word.to_lowercase(),
        other => other.to_owned(),
    }
}

/// Until when work is parked: `until Dec 20`, or `with no day`.
pub fn parked_until(parked: &crate::model::Parked) -> String {
    match &parked.until {
        Some(until) => format!("until {}", day_in_words(until)),
        None => "with no day".to_owned(),
    }
}

/// Parked work whose day has come, in a line: `Parked until today, time to look again: the
/// vendor's quote`.
pub fn parked_over_label(parked: &crate::model::Parked, now: i64) -> String {
    let when = match &parked.until {
        Some(_) => format!("Parked {}", parked_until(parked)),
        None => match parked.days(now) {
            1 => "Parked for 1 day with no day set".to_owned(),
            days => format!("Parked for {days} days with no day set"),
        },
    };
    if parked.note.is_empty() {
        format!("{when}, time to look again")
    } else {
        format!("{when}, time to look again: {}", parked.note)
    }
}

/// Until when work is parked and what for, to stand after the word Parked: `Until Dec 20:
/// the vendor's quote`.
pub fn parked_state(parked: &crate::model::Parked) -> String {
    let when = match &parked.until {
        Some(until) => format!("Until {}", day_in_words(until)),
        None => "With no day".to_owned(),
    };
    if parked.note.is_empty() { when } else { format!("{when}: {}", parked.note) }
}

/// Parked work in a line: `Parked until Dec 20: the vendor's quote`.
pub fn parked_label(parked: &crate::model::Parked) -> String {
    let when = parked_until(parked);
    if parked.note.is_empty() { format!("Parked {when}") } else { format!("Parked {when}: {}", parked.note) }
}

/// The day a moment fell on, as people say it: `Today`, `Yesterday`, `Nov 30`.
pub fn day_label(unix: i64) -> String {
    Timestamp::from_second(unix)
        .map(|at| due_label(&at.to_zoned(TimeZone::system()).date().to_string()))
        .unwrap_or_default()
}

/// A moment in ISO 8601, for the `datetime` attribute of a `<time>` element. The
/// browser rewrites the element's text in the reader's own time zone.
pub fn iso(unix: i64) -> String {
    Timestamp::from_second(unix).map(|at| at.to_string()).unwrap_or_default()
}

/// A moment as text, used until the browser localizes it and when scripts are off.
pub fn datetime_label(unix: i64) -> String {
    Timestamp::from_second(unix)
        .map(|at| at.to_zoned(TimeZone::system()).strftime("%b %-d, %Y %H:%M").to_string())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn due_dates_read_naturally() {
        let today = today();
        assert_eq!(due_label(&today.to_string()), "Today");
        assert_eq!(urgency(&today.to_string()), Urgency::Soon);
        let past = today.checked_sub(3.days()).unwrap().to_string();
        assert_eq!(urgency(&past), Urgency::Overdue);
        let future = today.checked_add(30.days()).unwrap().to_string();
        assert_eq!(urgency(&future), Urgency::Later);
        assert!(!due_this_week(&future));
        assert!(due_this_week(&today.to_string()));
        assert_eq!(due_label("not a date"), "not a date");
    }
}
