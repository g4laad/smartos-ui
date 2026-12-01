use std::collections::HashMap;
use std::net::IpAddr;
use std::time::{Duration, Instant};

const WINDOW: Duration = Duration::from_secs(60);

struct Window {
    started: Instant,
    count: usize,
}

/// Fixed windows use monotonic time and count successful and failed logins alike.
#[derive(Default)]
pub struct LoginLimiter {
    global: Option<Window>,
    ips: HashMap<IpAddr, Window>,
}

impl LoginLimiter {
    pub fn check_at(&mut self, ip: IpAddr, now: Instant) -> bool {
        self.ips
            .retain(|_, window| now.duration_since(window.started) < WINDOW);
        let global =
            self.global.get_or_insert(Window { started: now, count: 0 });
        if now.duration_since(global.started) >= WINDOW {
            *global = Window { started: now, count: 0 };
        }
        // Do not insert attacker-controlled addresses after global saturation.
        if global.count >= 100 {
            return false;
        }
        let window =
            self.ips.entry(ip).or_insert(Window { started: now, count: 0 });
        if window.count >= 10 {
            return false;
        }
        window.count += 1;
        global.count += 1;
        true
    }
}
