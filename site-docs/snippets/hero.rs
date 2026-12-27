use nsh_text_to_speech::{Speech, SpeechError};

pub async fn greet(speech: &Speech) -> Result<(), SpeechError> {
    speech.set_language("en-US").await?;
    speech.speak("Hello from Native Shell", true).await?;
    Ok(())
}
