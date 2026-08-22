use std::path::PathBuf;

#[derive(Debug, Clone, Default)]
pub struct State {
    pub connected: bool,
    pub device: Option<PathBuf>,
    pub applied: Option<u8>,
    pub target: Option<u8>,
    pub pending_delta: i32,
    pub last_error: Option<String>,
    pub generation: u64,
    pub refresh_requested: u64,
    pub refresh_completed: u64,
    pub refresh_result: Option<Result<u8, String>>,
}

impl State {
    pub fn change(&mut self, delta: i32) {
        if let Some(target) = self.target {
            self.target = Some(i32::from(target).saturating_add(delta).clamp(0, 100) as u8);
        } else {
            self.pending_delta = self.pending_delta.saturating_add(delta);
        }
        self.generation += 1;
    }

    pub fn set(&mut self, value: u8) {
        self.target = Some(value.min(100));
        self.pending_delta = 0;
        self.generation += 1;
    }

    pub fn connected_at(&mut self, path: PathBuf, actual: u8) {
        self.connected = true;
        self.device = Some(path);
        self.applied = Some(actual);
        if self.target.is_none() {
            self.target = Some((i32::from(actual) + self.pending_delta).clamp(0, 100) as u8);
        }
        self.pending_delta = 0;
        self.last_error = None;
    }

    pub fn disconnected(&mut self, error: impl Into<String>) {
        self.connected = false;
        self.device = None;
        // With no unapplied target, future relative requests must use the
        // monitor's actual value after reconnect (it may have changed via OSD).
        // A target whose write failed remains queued exactly as requested.
        if self.target == self.applied {
            self.target = None;
        }
        self.last_error = Some(error.into());
    }

    pub fn status(&self) -> String {
        format!(
            "state={} device={} applied={} target={} last_error={}",
            if self.connected {
                "connected"
            } else {
                "disconnected"
            },
            self.device
                .as_ref()
                .map_or_else(|| "-".into(), |p| p.display().to_string()),
            self.applied
                .map_or_else(|| "unknown".into(), |v| v.to_string()),
            self.target.map_or_else(
                || if self.pending_delta == 0 {
                    "unknown".into()
                } else {
                    format!("delta:{:+}", self.pending_delta)
                },
                |v| v.to_string()
            ),
            self.last_error
                .as_deref()
                .unwrap_or("-")
                .replace(['\n', '\r'], " ")
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unknown_changes_accumulate_and_clamp_on_connect() {
        let mut s = State::default();
        s.change(80);
        s.change(40);
        s.connected_at("/dev/i2c-1".into(), 30);
        assert_eq!(s.target, Some(100));
    }
    #[test]
    fn set_overrides_unknown_deltas() {
        let mut s = State::default();
        s.change(-20);
        s.set(75);
        assert_eq!(s.target, Some(75));
        assert_eq!(s.pending_delta, 0);
    }
    #[test]
    fn changes_clamp_known_target() {
        let mut s = State::default();
        s.set(95);
        s.change(20);
        assert_eq!(s.target, Some(100));
        s.change(-200);
        assert_eq!(s.target, Some(0));
        s.change(i32::MAX);
        assert_eq!(s.target, Some(100));
    }

    #[test]
    fn reconnect_uses_actual_for_new_deltas_but_preserves_failed_target() {
        let mut state = State::default();
        state.connected_at("/dev/i2c-1".into(), 40);
        state.disconnected("asleep");
        state.change(5);
        state.connected_at("/dev/i2c-2".into(), 60);
        assert_eq!(state.target, Some(65));

        state.set(80);
        state.disconnected("write failed");
        state.connected_at("/dev/i2c-3".into(), 20);
        assert_eq!(state.target, Some(80));
    }
}
