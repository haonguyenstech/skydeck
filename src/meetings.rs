use anyhow::{Context, Result, bail};
use block2::RcBlock;
use chrono::{DateTime, Local};
use objc2::{
    msg_send,
    rc::{Retained, autoreleasepool},
    runtime::{AnyClass, AnyObject, Bool},
};
use objc2_foundation::{NSArray, NSDate, NSString};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

#[link(name = "EventKit", kind = "framework")]
unsafe extern "C" {}

const EVENT_ENTITY: usize = 0;
const NOT_DETERMINED: isize = 0;
const FULL_ACCESS: isize = 3;
const SEVEN_DAYS: f64 = 7.0 * 24.0 * 60.0 * 60.0;

pub fn next_teams_meeting(cancel: &AtomicBool) -> Result<String> {
    autoreleasepool(|_| read_calendar(cancel))
}

fn read_calendar(cancel: &AtomicBool) -> Result<String> {
    // EventKit stays on this worker. Its permission callback only sends a boolean.
    let class = AnyClass::get(c"EKEventStore").context("EventKit not found on macOS.")?;
    let status: isize = unsafe { msg_send![class, authorizationStatusForEntityType: EVENT_ENTITY] };
    let store: Retained<AnyObject> = unsafe { msg_send![class, new] };
    match status {
        FULL_ACCESS => {}
        NOT_DETERMINED => request_access(&store, cancel)?,
        _ => bail!(
            "No permission to read Calendar. Allow Skydeck in System Settings → Privacy & Security → Calendars."
        ),
    }
    if cancel.load(Ordering::Acquire) {
        bail!("Stopped before reading the calendar.");
    }

    let start = NSDate::date();
    let end = NSDate::dateWithTimeIntervalSinceNow(SEVEN_DAYS);
    let start_seconds = start.timeIntervalSince1970();
    let calendars: *const AnyObject = std::ptr::null();
    let predicate: Retained<AnyObject> = unsafe {
        msg_send![&*store, predicateForEventsWithStartDate: &*start, endDate: &*end, calendars: calendars]
    };
    let events: Retained<NSArray<AnyObject>> =
        unsafe { msg_send![&*store, eventsMatchingPredicate: &*predicate] };

    let mut next = None;
    for event in events.iter() {
        if cancel.load(Ordering::Acquire) {
            bail!("Stopped reading the calendar.");
        }
        let all_day: Bool = unsafe { msg_send![&*event, isAllDay] };
        if all_day.as_bool() {
            continue;
        }
        let date: Option<Retained<NSDate>> = unsafe { msg_send![&*event, startDate] };
        let Some(date) = date else { continue };
        let seconds = date.timeIntervalSince1970();
        if seconds < start_seconds || next.as_ref().is_some_and(|(time, _, _)| seconds >= *time) {
            continue;
        }
        let location: Option<Retained<NSString>> = unsafe { msg_send![&*event, location] };
        let notes: Option<Retained<NSString>> = unsafe { msg_send![&*event, notes] };
        let url: Option<Retained<AnyObject>> = unsafe { msg_send![&*event, URL] };
        let url: Option<Retained<NSString>> =
            url.and_then(|url| unsafe { msg_send![&*url, absoluteString] });
        let is_teams = [url, location, notes]
            .into_iter()
            .flatten()
            .any(|text| has_teams_link(&text.to_string()));
        if is_teams {
            let title: Option<Retained<NSString>> = unsafe { msg_send![&*event, title] };
            let end: Option<Retained<NSDate>> = unsafe { msg_send![&*event, endDate] };
            next = Some((
                seconds,
                end.map(|date| date.timeIntervalSince1970()),
                title
                    .map(|title| title.to_string())
                    .unwrap_or_else(|| "Teams meeting".into()),
            ));
        }
    }

    Ok(match next {
        Some((start, end, title)) => {
            let start = local_time(start).context("Invalid meeting start time.")?;
            let end = end.and_then(local_time);
            let period = end.map_or_else(
                || start.format("%H:%M %d/%m/%Y").to_string(),
                |end| {
                    format!(
                        "{} – {}",
                        start.format("%H:%M %d/%m/%Y"),
                        end.format("%H:%M %d/%m/%Y")
                    )
                },
            );
            format!("{title}\n{period} · macOS Calendar")
        }
        None => {
            "No event with a Teams link found in the next 7 days in the calendar synced to macOS."
                .into()
        }
    })
}

fn request_access(store: &AnyObject, cancel: &AtomicBool) -> Result<()> {
    let (send, receive) = mpsc::channel();
    let completion = RcBlock::new(move |granted: Bool, _: *mut AnyObject| {
        let _ = send.send(granted.as_bool());
    });
    unsafe {
        let _: () = msg_send![store, requestFullAccessToEventsWithCompletion: &*completion];
    }
    let deadline = Instant::now() + Duration::from_secs(45);
    while Instant::now() < deadline && !cancel.load(Ordering::Acquire) {
        match receive.recv_timeout(Duration::from_millis(150)) {
            Ok(true) => return Ok(()),
            Ok(false) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                bail!(
                    "Skydeck isn't allowed to read Calendar. Check the permission in System Settings."
                )
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
    }
    bail!("Couldn't read the calendar. You can try again after granting Calendar permission.")
}

fn local_time(timestamp: f64) -> Option<DateTime<Local>> {
    DateTime::from_timestamp(timestamp as i64, 0).map(|time| time.with_timezone(&Local))
}

fn has_teams_link(text: &str) -> bool {
    text.split(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"' | '\''))
        .filter_map(|part| reqwest::Url::parse(part.trim_matches(['(', ')', '[', ']', ','])).ok())
        .any(|url| {
            url.scheme() == "https"
                && ["/l/meetup-join/", "/meet/", "/meetup-join/"]
                    .iter()
                    .any(|path| url.path().starts_with(path))
                && matches!(
                    url.host_str(),
                    Some("teams.microsoft.com" | "teams.live.com" | "teams.cloud.microsoft")
                )
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_teams_meeting_link_in_calendar_notes() {
        assert!(has_teams_link(
            "Tham gia <https://teams.microsoft.com/l/meetup-join/demo>"
        ));
        assert!(has_teams_link("https://teams.cloud.microsoft/meet/123"));
        assert!(!has_teams_link(
            "https://teams.microsoft.com.example.com/l/meetup-join/demo"
        ));
        assert!(!has_teams_link(
            "https://example.com/?join=teams.microsoft.com"
        ));
    }
}
