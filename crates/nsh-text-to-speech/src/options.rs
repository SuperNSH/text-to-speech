use crate::error::SpeechError;

pub type UtteranceId = u64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Voice {
    pub id: String,
    pub name: String,
    pub language: String,
    pub network_required: bool,
    pub installed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Engine {
    pub name: String,
    pub label: String,
    pub default: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UtteranceEventKind {
    Start,
    Progress { location: u64, length: u64 },
    Finish,
    Cancel,
    Error(SpeechError),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UtteranceEvent {
    pub utterance_id: UtteranceId,
    pub kind: UtteranceEventKind,
}
