use crate::{backend::Backend, error::SpeechError};

pub(crate) fn no_backend() -> Result<Box<dyn Backend>, SpeechError> {
    Err(SpeechError::new(crate::error::ErrorKind::NotAvailable))
}
