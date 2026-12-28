use std::{
    collections::VecDeque,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{Arc, Mutex, PoisonError},
};

use crate::{
    backend::EventSink,
    error::{ErrorKind, SpeechError},
    options::{UtteranceEvent, UtteranceEventKind, UtteranceId},
};

type Sink = Arc<Mutex<EventSink>>;

pub(crate) struct Delivery {
    pub id: UtteranceId,
    pub kind: UtteranceEventKind,
    sink: Sink,
}

impl Delivery {
    pub(crate) fn send(self) {
        let sink = self.sink.lock().unwrap_or_else(PoisonError::into_inner);
        let event = UtteranceEvent {
            utterance_id: self.id,
            kind: self.kind,
        };
        let _ = catch_unwind(AssertUnwindSafe(|| sink(event)));
    }
}

pub(crate) struct Play {
    pub ticket: u64,
    pub text: String,
    pub replaces: bool,
    pub lead: bool,
}

pub(crate) enum Step {
    Play(Play),
    Halt,
    Emit(Delivery),
}

struct Utterance {
    id: UtteranceId,
    text: String,
    sink: Sink,
    heard: u64,
    started: bool,
}

struct Current {
    utterance: Utterance,
    ticket: Option<u64>,
    base: u64,
    quiet: u32,
}

#[cfg(any(target_os = "android", test))]
const QUIET_CHECKS: u32 = 3;

pub(crate) struct Queue {
    current: Option<Current>,
    waiting: VecDeque<Utterance>,
    paused: bool,
    tickets: u64,
}

impl Queue {
    pub(crate) const fn new() -> Self {
        Self {
            current: None,
            waiting: VecDeque::new(),
            paused: false,
            tickets: 0,
        }
    }

    pub(crate) fn speak(
        &mut self,
        id: UtteranceId,
        text: String,
        sink: EventSink,
        interrupt: bool,
    ) -> Vec<Step> {
        let utterance = Utterance {
            id,
            text,
            sink: Arc::new(Mutex::new(sink)),
            heard: 0,
            started: false,
        };
        let mut steps = Vec::new();
        let mut replaces = false;
        if interrupt {
            if let Some(current) = self.current.take() {
                replaces = current.ticket.is_some();
                steps.push(emit(&current.utterance, UtteranceEventKind::Cancel));
            }
            self.paused = false;
            self.waiting.push_front(utterance);
        } else {
            self.waiting.push_back(utterance);
        }
        self.advance(&mut steps, replaces);
        steps
    }

    pub(crate) fn stop(&mut self) -> Vec<Step> {
        let mut steps = vec![Step::Halt];
        self.paused = false;
        let current = self.current.take().map(|current| current.utterance);
        for utterance in current.into_iter().chain(self.waiting.drain(..)) {
            steps.push(emit(&utterance, UtteranceEventKind::Cancel));
        }
        steps
    }

    pub(crate) fn pause(&mut self) -> Result<Vec<Step>, SpeechError> {
        if self.paused {
            return Ok(Vec::new());
        }
        if !self.is_speaking() {
            return Err(SpeechError::new(ErrorKind::NotSpeaking));
        }
        self.paused = true;
        let Some(current) = &mut self.current else {
            return Ok(Vec::new());
        };
        current.ticket = None;
        Ok(vec![Step::Halt])
    }

    pub(crate) fn resume(&mut self) -> Result<Vec<Step>, SpeechError> {
        if !self.paused {
            return Err(SpeechError::new(ErrorKind::NotSpeaking));
        }
        self.paused = false;
        let mut steps = Vec::new();
        match &mut self.current {
            Some(current) => {
                self.tickets += 1;
                current.ticket = Some(self.tickets);
                current.quiet = 0;
                current.base = current.utterance.heard;
                steps.push(Step::Play(Play {
                    ticket: self.tickets,
                    text: tail(&current.utterance.text, current.base).to_owned(),
                    replaces: false,
                    lead: !current.utterance.started,
                }));
            }
            None => self.advance(&mut steps, false),
        }
        Ok(steps)
    }

    pub(crate) fn is_speaking(&self) -> bool {
        self.current.is_some() || !self.waiting.is_empty()
    }

    #[cfg(any(target_os = "android", test))]
    pub(crate) fn is_audible(&self) -> bool {
        self.is_speaking() && !self.paused
    }

    pub(crate) fn started(&mut self, ticket: u64) -> Vec<Step> {
        match self.live(ticket) {
            Some(current) if !current.utterance.started => {
                current.utterance.started = true;
                vec![emit(&current.utterance, UtteranceEventKind::Start)]
            }
            _ => Vec::new(),
        }
    }

    pub(crate) fn range(&mut self, ticket: u64, start: u64, end: u64) -> Vec<Step> {
        let Some(current) = self.live(ticket) else {
            return Vec::new();
        };
        let location = current.base + start;
        current.utterance.heard = location;
        let kind = UtteranceEventKind::Progress {
            location,
            length: end.saturating_sub(start),
        };
        vec![emit(&current.utterance, kind)]
    }

    pub(crate) fn ended(&mut self, ticket: u64, kind: UtteranceEventKind) -> Vec<Step> {
        if self.live(ticket).is_none() {
            return Vec::new();
        }
        let mut steps = Vec::new();
        if let Some(current) = self.current.take() {
            steps.push(emit(&current.utterance, kind));
        }
        self.advance(&mut steps, false);
        steps
    }

    #[cfg(any(target_os = "linux", test))]
    pub(crate) fn fail_all(&mut self, error: &SpeechError) -> Vec<Step> {
        self.paused = false;
        let current = self.current.take().map(|current| current.utterance);
        current
            .into_iter()
            .chain(self.waiting.drain(..))
            .map(|utterance| emit(&utterance, UtteranceEventKind::Error(error.clone())))
            .collect()
    }

    #[cfg(any(target_os = "android", test))]
    pub(crate) fn heartbeat(&mut self, engine_speaking: bool) -> Vec<Step> {
        let Some(current) = self.current.as_mut() else {
            return Vec::new();
        };
        let Some(ticket) = current.ticket else {
            return Vec::new();
        };
        if engine_speaking {
            current.quiet = 0;
            return Vec::new();
        }
        current.quiet += 1;
        if current.quiet < QUIET_CHECKS {
            return Vec::new();
        }
        let lost = SpeechError::new(ErrorKind::Backend);
        self.ended(ticket, UtteranceEventKind::Error(lost))
    }

    fn live(&mut self, ticket: u64) -> Option<&mut Current> {
        let current = self
            .current
            .as_mut()
            .filter(|current| current.ticket == Some(ticket))?;
        current.quiet = 0;
        Some(current)
    }

    fn advance(&mut self, steps: &mut Vec<Step>, replaces: bool) {
        if self.current.is_some() || self.paused {
            return;
        }
        let Some(utterance) = self.waiting.pop_front() else {
            return;
        };
        self.tickets += 1;
        steps.push(Step::Play(Play {
            ticket: self.tickets,
            text: tail(&utterance.text, utterance.heard).to_owned(),
            replaces,
            lead: !utterance.started,
        }));
        self.current = Some(Current {
            base: utterance.heard,
            ticket: Some(self.tickets),
            quiet: 0,
            utterance,
        });
    }
}

fn emit(utterance: &Utterance, kind: UtteranceEventKind) -> Step {
    Step::Emit(Delivery {
        id: utterance.id,
        kind,
        sink: Arc::clone(&utterance.sink),
    })
}

fn tail(text: &str, units: u64) -> &str {
    let mut seen = 0;
    for (at, symbol) in text.char_indices() {
        if seen >= units {
            return &text[at..];
        }
        seen += symbol.len_utf16() as u64;
    }
    ""
}

#[cfg(test)]
mod tests {
    use super::*;

    type Seen = Arc<Mutex<Vec<(UtteranceId, UtteranceEventKind)>>>;

    struct Run {
        queue: Queue,
        seen: Seen,
    }

    impl Run {
        fn new() -> Self {
            Self {
                queue: Queue::new(),
                seen: Arc::default(),
            }
        }

        fn take(&self, steps: Vec<Step>) -> Vec<String> {
            steps
                .into_iter()
                .map(|step| match step {
                    Step::Play(play) => format!(
                        "play {} {:?}{}{}",
                        play.ticket,
                        play.text,
                        if play.replaces { " replaces" } else { "" },
                        if play.lead { " lead" } else { "" },
                    ),
                    Step::Halt => "halt".to_owned(),
                    Step::Emit(delivery) => {
                        let line = format!("{} {}", word(&delivery.kind), delivery.id);
                        delivery.send();
                        line
                    }
                })
                .collect()
        }

        fn speak(&mut self, id: UtteranceId, text: &str, interrupt: bool) -> Vec<String> {
            let seen = Arc::clone(&self.seen);
            let sink: EventSink = Box::new(move |event| {
                seen.lock().unwrap().push((event.utterance_id, event.kind));
            });
            let steps = self.queue.speak(id, text.to_owned(), sink, interrupt);
            self.take(steps)
        }
    }

    fn word(kind: &UtteranceEventKind) -> &'static str {
        match kind {
            UtteranceEventKind::Start => "start",
            UtteranceEventKind::Progress { .. } => "progress",
            UtteranceEventKind::Finish => "finish",
            UtteranceEventKind::Cancel => "cancel",
            UtteranceEventKind::Error(_) => "error",
        }
    }

    #[test]
    fn a_sink_hears_every_event_until_the_terminal_one() {
        let mut run = Run::new();
        run.speak(1, "one two", true);
        let steps = run.queue.started(1);
        run.take(steps);
        let steps = run.queue.range(1, 0, 3);
        run.take(steps);
        let steps = run.queue.ended(1, UtteranceEventKind::Finish);
        run.take(steps);
        let steps = run.queue.ended(1, UtteranceEventKind::Finish);
        assert!(run.take(steps).is_empty());
        let kinds: Vec<_> = run
            .seen
            .lock()
            .unwrap()
            .iter()
            .map(|e| word(&e.1))
            .collect();
        assert_eq!(kinds, ["start", "progress", "finish"]);
    }

    #[test]
    fn queued_utterances_wait_and_an_interrupt_goes_first() {
        let mut run = Run::new();
        assert_eq!(run.speak(1, "a", false), ["play 1 \"a\" lead"]);
        assert!(run.speak(2, "b", false).is_empty());
        assert_eq!(
            run.speak(3, "c", true),
            ["cancel 1", "play 2 \"c\" replaces lead"]
        );
        let steps = run.queue.ended(1, UtteranceEventKind::Cancel);
        assert!(run.take(steps).is_empty(), "a stale ticket changes nothing");
        let steps = run.queue.ended(2, UtteranceEventKind::Finish);
        assert_eq!(run.take(steps), ["finish 3", "play 3 \"b\" lead"]);
    }

    #[test]
    fn stop_cancels_everything_once() {
        let mut run = Run::new();
        run.speak(1, "a", false);
        run.speak(2, "b", false);
        let steps = run.queue.stop();
        assert_eq!(run.take(steps), ["halt", "cancel 1", "cancel 2"]);
        assert!(!run.queue.is_speaking());
        let steps = run.queue.stop();
        assert_eq!(run.take(steps), ["halt"]);
    }

    #[test]
    fn an_emulated_pause_resumes_from_the_word_being_spoken() {
        let mut run = Run::new();
        run.speak(1, "\u{e9}t\u{e9} \u{1F600} two three", false);
        let steps = run.queue.started(1);
        run.take(steps);
        let steps = run.queue.range(1, 7, 10);
        run.take(steps);
        let steps = run.queue.pause().unwrap();
        assert_eq!(run.take(steps), ["halt"]);
        let steps = run.queue.ended(1, UtteranceEventKind::Cancel);
        assert!(run.take(steps).is_empty());
        assert!(run.queue.is_speaking() && !run.queue.is_audible());
        let steps = run.queue.resume().unwrap();
        assert_eq!(run.take(steps), ["play 2 \"two three\""]);
        assert!(run.queue.started(2).is_empty(), "start is reported once");
        let steps = run.queue.range(2, 4, 9);
        run.take(steps);
        let last = run.seen.lock().unwrap().last().cloned().unwrap();
        assert_eq!(
            last.1,
            UtteranceEventKind::Progress {
                location: 11,
                length: 5
            }
        );
    }

    #[test]
    fn a_pause_before_the_first_word_replays_the_whole_utterance() {
        let mut run = Run::new();
        run.speak(1, "a b", false);
        let steps = run.queue.pause().unwrap();
        assert_eq!(run.take(steps), ["halt"]);
        assert!(run.queue.pause().unwrap().is_empty());
        let steps = run.queue.resume().unwrap();
        assert_eq!(run.take(steps), ["play 2 \"a b\" lead"]);
        assert!(run.queue.resume().is_err());
    }

    #[test]
    fn pause_on_an_idle_queue_is_not_speaking() {
        let mut queue = Queue::new();
        assert_eq!(
            queue.pause().err().map(|error| error.kind()),
            Some(ErrorKind::NotSpeaking)
        );
    }

    #[test]
    fn an_interrupt_while_paused_speaks_right_away() {
        let mut run = Run::new();
        run.speak(1, "a", false);
        let steps = run.queue.pause().unwrap();
        run.take(steps);
        assert_eq!(run.speak(2, "b", true), ["cancel 1", "play 2 \"b\" lead"]);
    }

    #[test]
    fn a_queued_utterance_waits_out_a_pause() {
        let mut run = Run::new();
        run.speak(1, "a", false);
        let steps = run.queue.pause().unwrap();
        run.take(steps);
        assert!(run.speak(2, "b", false).is_empty());
    }

    #[test]
    fn an_engine_that_stays_silent_fails_the_utterance() {
        let mut run = Run::new();
        run.speak(1, "a", false);
        run.speak(2, "b", false);
        assert!(run.queue.heartbeat(false).is_empty());
        assert!(run.queue.heartbeat(false).is_empty());
        assert!(run.queue.heartbeat(true).is_empty());
        assert!(run.queue.heartbeat(false).is_empty());
        assert!(run.queue.heartbeat(false).is_empty());
        let steps = run.queue.heartbeat(false);
        assert_eq!(run.take(steps), ["error 1", "play 2 \"b\" lead"]);
    }

    #[test]
    fn a_failure_fails_every_utterance() {
        let mut run = Run::new();
        run.speak(1, "a", false);
        run.speak(2, "b", false);
        let steps = run.queue.fail_all(&SpeechError::new(ErrorKind::Backend));
        assert_eq!(run.take(steps), ["error 1", "error 2"]);
    }
}
