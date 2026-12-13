use std::time::{Duration, Instant};

pub struct Debounce {
    delay: Duration,
    last_touch: Option<Instant>,
}

impl Debounce {
    pub fn new(delay: Duration) -> Self {
        Debounce {
            delay,
            last_touch: None,
        }
    }

    pub fn touch(&mut self, now: Instant) {
        self.last_touch = Some(now);
    }

    pub fn due(&mut self, now: Instant) -> bool {
        match self.last_touch {
            Some(t) if now.saturating_duration_since(t) >= self.delay => {
                self.last_touch = None;
                true
            }
            _ => false,
        }
    }

    pub fn pending(&self) -> bool {
        self.last_touch.is_some()
    }

    pub fn cancel(&mut self) {
        self.last_touch = None;
    }

    pub fn set_delay(&mut self, delay: Duration) {
        self.delay = delay;
    }
}

impl Default for Debounce {
    fn default() -> Self {
        Debounce::new(Duration::from_millis(300))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debounce_fires_once_after_quiet_period() {
        let mut d = Debounce::new(Duration::from_millis(300));
        let t0 = Instant::now();
        assert!(!d.due(t0), "never touched");
        d.touch(t0);
        d.touch(t0 + Duration::from_millis(100));
        assert!(!d.due(t0 + Duration::from_millis(350)));
        assert!(d.due(t0 + Duration::from_millis(401)));
        assert!(!d.due(t0 + Duration::from_millis(500)));
    }

    #[test]
    fn debounce_cancel_and_set_delay_act_on_a_waiting_touch() {
        let mut d = Debounce::new(Duration::from_millis(300));
        let t0 = Instant::now();
        d.touch(t0);
        d.cancel();
        assert!(!d.pending() && !d.due(t0 + Duration::from_millis(400)));
        d.touch(t0);
        d.set_delay(Duration::ZERO);
        assert!(d.pending() && d.due(t0), "kept, and due at once");
    }
}
