//! The `neha audio` command family: speech-to-text transcription for Users and
//! Bot shells through the Space's configured speech-to-text Model.

use std::path::PathBuf;

use anyhow::Result;
use clap::Subcommand;

use crate::client::{self, AudioTranscribeOptions, AudioTranscript, Credential};

#[derive(Subcommand)]
pub(super) enum AudioCommand {
    /// Transcribe an audio file through the Space's speech-to-text Model.
    Transcribe {
        /// Audio file to transcribe (mp3, wav, m4a, mp4, ogg, webm, or aac; up to 25 MiB).
        file: PathBuf,
        /// Request segment-level timestamps when the Model supports them.
        #[arg(long)]
        timestamps: bool,
        /// Optional ISO-639 language hint (for example `en` or `zh`).
        #[arg(long)]
        language: Option<String>,
        /// Speech-to-text Model name override; defaults to the Space's automatic choice.
        #[arg(long)]
        model: Option<String>,
        /// Print the structured response as JSON.
        #[arg(long)]
        json: bool,
    },
}

pub(super) async fn run(command: AudioCommand) -> Result<()> {
    match command {
        AudioCommand::Transcribe {
            file,
            timestamps,
            language,
            model,
            json,
        } => {
            let options = AudioTranscribeOptions {
                timestamps,
                language: language.as_deref(),
                model_name: model.as_deref(),
            };
            let transcript = if let Some(bot) = client::BotSession::from_env()? {
                bot.transcribe_audio(&file, options).await?
            } else {
                let credential = Credential::load()?;
                client::transcribe_audio(&credential, &file, options).await?
            };
            if json {
                println!("{}", serde_json::to_string_pretty(&transcript)?);
                return Ok(());
            }
            print_transcript(&transcript, timestamps);
            Ok(())
        }
    }
}

fn print_transcript(transcript: &AudioTranscript, requested_timestamps: bool) {
    if requested_timestamps {
        if let Some(segments) = transcript.segments.as_deref()
            && !segments.is_empty()
        {
            for segment in segments {
                println!(
                    "[{} - {}] {}",
                    format_timestamp_ms(segment.start_ms),
                    format_timestamp_ms(segment.end_ms),
                    segment.text
                );
            }
            return;
        }
        if !transcript.text.is_empty() {
            let model = transcript.model.as_deref().unwrap_or("the selected model");
            eprintln!(
                "note: {model} returned plain text without segment timestamps; printing full text"
            );
        }
    }
    if !transcript.text.is_empty() {
        println!("{}", transcript.text);
    }
}

/// Formats a millisecond offset as `MM:SS.cc` (or `HH:MM:SS.cc` from one hour).
fn format_timestamp_ms(ms: u64) -> String {
    let total_centis = ms / 10;
    let centis = total_centis % 100;
    let total_secs = total_centis / 100;
    let secs = total_secs % 60;
    let total_mins = total_secs / 60;
    let mins = total_mins % 60;
    let hours = total_mins / 60;
    if hours > 0 {
        format!("{hours:02}:{mins:02}:{secs:02}.{centis:02}")
    } else {
        format!("{mins:02}:{secs:02}.{centis:02}")
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::format_timestamp_ms;
    use crate::client::{
        MAX_AUDIO_TRANSCRIBE_BYTES, audio_transcribe_media_type, read_audio_for_transcribe,
    };

    #[test]
    fn formats_millisecond_offsets_for_short_and_long_recordings() {
        assert_eq!(format_timestamp_ms(0), "00:00.00");
        assert_eq!(format_timestamp_ms(12_450), "00:12.45");
        assert_eq!(format_timestamp_ms(125_080), "02:05.08");
        assert_eq!(format_timestamp_ms(3_661_500), "01:01:01.50");
    }

    #[test]
    fn infers_supported_audio_extensions_and_rejects_others() {
        assert_eq!(
            audio_transcribe_media_type(Path::new("exam.MP3")),
            Some("audio/mpeg")
        );
        assert_eq!(
            audio_transcribe_media_type(Path::new("clip.wav")),
            Some("audio/wav")
        );
        assert_eq!(
            audio_transcribe_media_type(Path::new("voice.m4a")),
            Some("audio/mp4")
        );
        assert_eq!(audio_transcribe_media_type(Path::new("notes.docx")), None);
    }

    #[test]
    fn rejects_empty_unsupported_and_oversized_audio_before_upload() {
        let dir = tempfile::tempdir().unwrap();

        let empty = dir.path().join("empty.mp3");
        std::fs::write(&empty, b"").unwrap();
        let err = read_audio_for_transcribe(&empty).unwrap_err().to_string();
        assert!(err.contains("empty"), "{err}");

        let wrong = dir.path().join("slides.pptx");
        std::fs::write(&wrong, b"not-audio").unwrap();
        let err = read_audio_for_transcribe(&wrong).unwrap_err().to_string();
        assert!(err.contains("unsupported audio format"), "{err}");

        let huge = dir.path().join("huge.mp3");
        let file = std::fs::File::create(&huge).unwrap();
        file.set_len(MAX_AUDIO_TRANSCRIBE_BYTES + 1).unwrap();
        let err = read_audio_for_transcribe(&huge).unwrap_err().to_string();
        assert!(err.contains("25 MiB") && err.contains("ffmpeg"), "{err}");
    }
}
