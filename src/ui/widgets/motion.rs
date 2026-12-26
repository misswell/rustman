//! Short, widget-local transitions. Nothing subscribes to a frame clock.
use iced::advanced::Shell;
use iced::time::{Duration, Instant};

const DURATION: Duration = Duration::from_millis(110);
const FRAME: Duration = Duration::from_millis(16);

#[derive(Debug, Clone, Copy)]
pub(crate) struct Motion {
    pub value: f32,
    target: f32,
    flight: Option<(Instant, f32)>,
}

impl Motion {
    pub fn at(value: f32) -> Self {
        Self {
            value,
            target: value,
            flight: None,
        }
    }

    pub fn towards(&mut self, target: f32) {
        if target != self.target {
            self.flight = (self.value != target).then(|| (Instant::now(), self.value));
            self.target = target;
        }
    }

    pub fn moving(&self) -> bool {
        self.flight.is_some()
    }

    pub fn frame<M>(&mut self, now: Instant, shell: &mut Shell<'_, M>) {
        let Some((start, from)) = self.flight else {
            return;
        };
        let elapsed = now.saturating_duration_since(start);
        if elapsed >= DURATION {
            *self = Self::at(self.target);
        } else {
            let remaining = 1.0 - elapsed.as_secs_f32() / DURATION.as_secs_f32();
            self.value = self.target + (from - self.target) * remaining * remaining * remaining;
            shell.request_redraw_at((now + FRAME).min(start + DURATION));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iced::window::RedrawRequest;

    #[test]
    fn reverses_from_visible_position_and_pauses_when_settled() {
        let mut motion = Motion::at(0.0);
        motion.towards(100.0);
        let mut messages = Vec::<()>::new();
        let mut shell = Shell::new(&mut messages);
        let (start, _) = motion.flight.unwrap();
        motion.frame(start + DURATION / 2, &mut shell);
        assert_eq!(motion.value, 87.5);
        assert!(matches!(shell.redraw_request(), RedrawRequest::At(_)));
        motion.towards(0.0);
        assert_eq!(motion.value, 87.5);
        let mut shell = Shell::new(&mut messages);
        motion.frame(Instant::now() + DURATION, &mut shell);
        assert_eq!(motion.value, 0.0);
        assert!(!motion.moving());
        assert_eq!(shell.redraw_request(), RedrawRequest::Wait);
    }
}
