use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

pub(crate) struct Line<T> {
    waiting: VecDeque<T>,
    held: Option<Held<T>>,
}

struct Held<T> {
    item: T,
    silence: Duration,
    due: Option<Instant>,
}

impl<T> Line<T> {
    pub(crate) const fn new() -> Self {
        Self {
            waiting: VecDeque::new(),
            held: None,
        }
    }

    pub(crate) fn join(&mut self, item: T, speaking: bool) -> Option<T> {
        if speaking || !self.is_empty() {
            self.waiting.push_back(item);
            return None;
        }
        Some(item)
    }

    pub(crate) fn pop(&mut self) -> Option<T> {
        if self.holds() {
            return None;
        }
        self.waiting.pop_front()
    }

    pub(crate) fn lead(&mut self, item: T, silence: Duration, now: Instant) -> Option<T> {
        if silence.is_zero() {
            return Some(item);
        }
        self.held = Some(Held {
            item,
            silence,
            due: Some(now + silence),
        });
        None
    }

    pub(crate) fn due(&self) -> Option<Instant> {
        self.held.as_ref()?.due
    }

    pub(crate) fn elapsed(&mut self, now: Instant) -> Option<T> {
        if self.due()? > now {
            return None;
        }
        self.cut()
    }

    pub(crate) fn pause(&mut self) -> bool {
        let Some(held) = &mut self.held else {
            return false;
        };
        held.due = None;
        true
    }

    pub(crate) fn resume(&mut self, now: Instant) -> bool {
        match &mut self.held {
            Some(held) if held.due.is_none() => {
                held.due = Some(now + held.silence);
                true
            }
            _ => false,
        }
    }

    pub(crate) fn holds(&self) -> bool {
        self.held.is_some()
    }

    pub(crate) fn cut(&mut self) -> Option<T> {
        self.held.take().map(|held| held.item)
    }

    pub(crate) fn drain(&mut self) -> Vec<T> {
        self.cut()
            .into_iter()
            .chain(self.waiting.drain(..))
            .collect()
    }

    pub(crate) fn is_empty(&self) -> bool {
        !self.holds() && self.waiting.is_empty()
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.waiting.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SILENCE: Duration = Duration::from_secs(3);
    const ALMOST: Duration = Duration::from_millis(2999);

    fn holding(item: u8, now: Instant) -> Line<u8> {
        let mut line = Line::new();
        assert_eq!(line.lead(item, SILENCE, now), None);
        line
    }

    #[test]
    fn no_silence_lets_an_item_through_at_once() {
        let mut line = Line::new();
        assert_eq!(line.lead(1, Duration::ZERO, Instant::now()), Some(1));
        assert!(line.is_empty());
        assert_eq!(line.due(), None);
    }

    #[test]
    fn a_silence_holds_the_item_until_it_is_over() {
        let now = Instant::now();
        let mut line = holding(1, now);
        assert!(!line.is_empty());
        assert_eq!(line.due(), Some(now + SILENCE));
        assert_eq!(line.elapsed(now + ALMOST), None);
        assert_eq!(line.elapsed(now + SILENCE), Some(1));
        assert_eq!(line.elapsed(now + SILENCE), None);
        assert!(line.is_empty());
    }

    #[test]
    fn an_item_behind_a_silence_waits_its_turn() {
        let now = Instant::now();
        let mut line = holding(1, now);
        assert_eq!(line.join(2, false), None);
        assert_eq!(line.pop(), None);
        assert_eq!(line.len(), 1);
        assert_eq!(line.elapsed(now + SILENCE), Some(1));
        assert_eq!(line.pop(), Some(2));
    }

    #[test]
    fn an_item_starts_only_on_an_idle_line() {
        let mut line = Line::new();
        assert_eq!(line.join(1, false), Some(1));
        assert_eq!(line.join(2, true), None);
        assert_eq!(line.join(3, false), None);
        assert_eq!(line.pop(), Some(2));
    }

    #[test]
    fn a_paused_silence_does_not_run_out_and_starts_over_on_resume() {
        let now = Instant::now();
        let mut line = holding(1, now);
        assert!(!line.resume(now), "nothing is paused yet");
        assert!(line.pause());
        assert!(line.pause(), "pausing twice is fine");
        assert_eq!(line.due(), None);
        assert_eq!(line.elapsed(now + SILENCE * 10), None);
        assert!(!line.is_empty());
        let later = now + SILENCE * 10;
        assert!(line.resume(later));
        assert_eq!(line.elapsed(later + ALMOST), None);
        assert_eq!(line.elapsed(later + SILENCE), Some(1));
        assert!(!line.pause(), "nothing is held any more");
        assert!(!line.resume(later));
    }

    #[test]
    fn a_cut_takes_the_held_item_and_leaves_the_rest() {
        let now = Instant::now();
        let mut line = holding(1, now);
        line.join(2, false);
        line.pause();
        assert_eq!(line.cut(), Some(1));
        assert_eq!(line.lead(3, SILENCE, now), None);
        assert_eq!(
            line.due(),
            Some(now + SILENCE),
            "the pause went with the cut"
        );
        assert_eq!(line.len(), 1);
    }

    #[test]
    fn a_drain_gives_the_held_item_first() {
        let mut line = holding(1, Instant::now());
        line.join(2, false);
        line.join(3, false);
        assert_eq!(line.drain(), [1, 2, 3]);
        assert!(line.is_empty());
        assert!(line.drain().is_empty());
    }
}
