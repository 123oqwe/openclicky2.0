use openclicky_core::error::Result;
use openclicky_core::ports::{SpeechHandle, SpeechOptions, SpeechOut};

use crate::tts::{ChildHandle, OsSpeech};

pub struct SystemSpeech;

impl SpeechOut for SystemSpeech {
    fn speak(&self, text: &str, opts: &SpeechOptions) -> Result<std::sync::Arc<dyn SpeechHandle>> {
        let engine = OsSpeech::new(opts.speed, opts.voice.clone());
        let child = engine.spawn(text)?;
        Ok(std::sync::Arc::new(ChildHandle::new(child)))
    }
}
