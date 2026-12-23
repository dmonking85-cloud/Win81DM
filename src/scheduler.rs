use chrono::{Datelike, Local, Timelike, Weekday};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PostQueueAction {
    None,
    Notify,
    ExitApp,
}

impl PostQueueAction {
    pub fn label(self) -> &'static str {
        match self {
            PostQueueAction::None => "Do nothing",
            PostQueueAction::Notify => "Show notification",
            PostQueueAction::ExitApp => "Exit Win81DM",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueueDef {
    pub id: Uuid,
    pub name: String,
    pub max_concurrent: u8,
    pub running: bool,
    pub schedule_enabled: bool,
    pub start_hour: u8,
    pub start_minute: u8,
    pub stop_hour: u8,
    pub stop_minute: u8,
    /// Monday..=Sunday flags
    pub active_days: [bool; 7],
    pub post_action: PostQueueAction,
}

impl QueueDef {
    pub fn main_queue_id() -> Uuid {
        Uuid::from_u128(0x0000_0000_0000_0000_0000_0000_0000_0001)
    }

    pub fn sync_queue_id() -> Uuid {
        Uuid::from_u128(0x0000_0000_0000_0000_0000_0000_0000_0002)
    }

    pub fn main_queue() -> Self {
        Self {
            id: Self::main_queue_id(),
            name: "Main Download Queue".to_string(),
            max_concurrent: 4,
            running: true,
            schedule_enabled: false,
            start_hour: 1,
            start_minute: 0,
            stop_hour: 7,
            stop_minute: 0,
            active_days: [true; 7],
            post_action: PostQueueAction::None,
        }
    }

    pub fn sync_queue() -> Self {
        Self {
            id: Self::sync_queue_id(),
            name: "Synchronization Queue".to_string(),
            max_concurrent: 2,
            running: false,
            schedule_enabled: false,
            start_hour: 2,
            start_minute: 0,
            stop_hour: 6,
            stop_minute: 0,
            active_days: [true; 7],
            post_action: PostQueueAction::Notify,
        }
    }

    pub fn new_custom(name: String) -> Self {
        Self {
            id: Uuid::new_v4(),
            name,
            max_concurrent: 2,
            running: false,
            schedule_enabled: false,
            start_hour: 0,
            start_minute: 0,
            stop_hour: 6,
            stop_minute: 0,
            active_days: [true; 7],
            post_action: PostQueueAction::None,
        }
    }

    /// Evaluates whether the queue is currently inside its scheduled time window.
    pub fn is_within_schedule_now(&self) -> bool {
        let now = Local::now();
        let day_idx = weekday_index(now.weekday());
        is_within_schedule_window(
            self.start_hour,
            self.start_minute,
            self.stop_hour,
            self.stop_minute,
            &self.active_days,
            day_idx,
            now.hour() as u8,
            now.minute() as u8,
        )
    }
}

pub fn weekday_index(w: Weekday) -> usize {
    match w {
        Weekday::Mon => 0,
        Weekday::Tue => 1,
        Weekday::Wed => 2,
        Weekday::Thu => 3,
        Weekday::Fri => 4,
        Weekday::Sat => 5,
        Weekday::Sun => 6,
    }
}

#[allow(clippy::too_many_arguments)]
pub fn is_within_schedule_window(
    start_h: u8,
    start_m: u8,
    stop_h: u8,
    stop_m: u8,
    active_days: &[bool; 7],
    day_idx: usize,
    cur_h: u8,
    cur_m: u8,
) -> bool {
    if !active_days[day_idx.min(6)] {
        return false;
    }
    let start = start_h as u16 * 60 + start_m as u16;
    let stop = stop_h as u16 * 60 + stop_m as u16;
    let cur = cur_h as u16 * 60 + cur_m as u16;
    if start == stop {
        return true;
    }
    if start < stop {
        cur >= start && cur < stop
    } else {
        // Overnight window (e.g., 23:00 -> 06:00)
        cur >= start || cur < stop
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schedule_window_day_and_overnight() {
        let all_days = [true; 7];
        assert!(is_within_schedule_window(9, 0, 17, 0, &all_days, 0, 10, 30));
        assert!(!is_within_schedule_window(9, 0, 17, 0, &all_days, 0, 18, 0));
        // Overnight
        assert!(is_within_schedule_window(23, 0, 6, 0, &all_days, 0, 23, 30));
        assert!(is_within_schedule_window(23, 0, 6, 0, &all_days, 0, 3, 15));
        assert!(!is_within_schedule_window(23, 0, 6, 0, &all_days, 0, 12, 0));
        // Disabled day
        let mut weekdays = [true; 7];
        weekdays[6] = false;
        assert!(!is_within_schedule_window(9, 0, 17, 0, &weekdays, 6, 10, 0));
    }
}
