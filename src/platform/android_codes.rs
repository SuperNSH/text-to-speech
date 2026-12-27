use crate::error::{ErrorKind, SpeechError};

pub(crate) const QUEUE_FLUSH: i32 = 0;
pub(crate) const QUEUE_ADD: i32 = 1;
const LANG_MISSING_DATA: i32 = -1;
const LANG_NOT_SUPPORTED: i32 = -2;

pub(crate) fn queue_mode(replaces: bool) -> i32 {
    if replaces { QUEUE_FLUSH } else { QUEUE_ADD }
}

pub(crate) fn language_result(code: i32) -> Result<(), SpeechError> {
    match code {
        LANG_MISSING_DATA => Err(SpeechError::new(ErrorKind::LanguageMissingData)),
        LANG_NOT_SUPPORTED => Err(SpeechError::new(ErrorKind::LanguageNotSupported)),
        code if code >= 0 => Ok(()),
        code => Err(SpeechError::new(ErrorKind::Backend).with_status(i64::from(code))),
    }
}

pub(crate) fn init_result(status: i32) -> Result<(), SpeechError> {
    if status == 0 {
        Ok(())
    } else {
        Err(SpeechError::new(ErrorKind::EngineMissing).with_status(i64::from(status)))
    }
}

pub(crate) fn call_result(code: i32) -> Result<(), SpeechError> {
    if code == 0 {
        Ok(())
    } else {
        Err(SpeechError::new(ErrorKind::Backend).with_status(i64::from(code)))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PlatformId {
    Speech(u64),
    Synthesis { id: u64, attempt: u32 },
    Silence,
}

impl std::fmt::Display for PlatformId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PlatformId::Speech(ticket) => write!(f, "speech:{ticket}"),
            PlatformId::Synthesis { id, attempt } => write!(f, "synthesis:{id}:{attempt}"),
            PlatformId::Silence => f.write_str("silence"),
        }
    }
}

pub(crate) fn parse_id(text: &str) -> Option<PlatformId> {
    if text == "silence" {
        return Some(PlatformId::Silence);
    }
    let (kind, rest) = text.split_once(':')?;
    match kind {
        "speech" => rest.parse().ok().map(PlatformId::Speech),
        "synthesis" => {
            let (id, attempt) = rest.split_once(':')?;
            Some(PlatformId::Synthesis {
                id: id.parse().ok()?,
                attempt: attempt.parse().ok()?,
            })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queue_modes_match_android_text_to_speech() {
        assert_eq!(queue_mode(true), 0, "TextToSpeech.QUEUE_FLUSH");
        assert_eq!(queue_mode(false), 1, "TextToSpeech.QUEUE_ADD");
    }

    #[test]
    fn engine_codes_map_to_errors() {
        assert!(language_result(2).is_ok());
        assert_eq!(
            language_result(-1).unwrap_err().kind(),
            ErrorKind::LanguageMissingData
        );
        assert_eq!(
            language_result(-2).unwrap_err().kind(),
            ErrorKind::LanguageNotSupported
        );
        assert_eq!(language_result(-3).unwrap_err().status(), Some(-3));
        assert!(init_result(0).is_ok());
        assert_eq!(
            init_result(-1).unwrap_err().kind(),
            ErrorKind::EngineMissing
        );
        assert_eq!(call_result(-1).unwrap_err().status(), Some(-1));
    }

    #[test]
    fn platform_ids_round_trip() {
        for id in [
            PlatformId::Speech(7),
            PlatformId::Synthesis { id: 9, attempt: 2 },
            PlatformId::Silence,
        ] {
            assert_eq!(parse_id(&id.to_string()), Some(id));
        }
        assert_eq!(parse_id("speech:x"), None);
        assert_eq!(parse_id(""), None);
    }
}
