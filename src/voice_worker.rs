//! Local microphone, keyword spotting, speech endpoint and transcription worker.

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use serde::{Deserialize, Serialize};
use sherpa_onnx::{
    KeywordSpotter, KeywordSpotterConfig, LinearResampler, OfflineRecognizer, OfflineRecognizerConfig, VadModelConfig,
    VoiceActivityDetector,
};
use std::sync::{
    atomic::{AtomicBool, AtomicUsize, Ordering},
    mpsc, Arc,
};
use std::time::{Duration, Instant};

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub microphone: Option<String>,
    pub room: Option<String>,
    pub wake_phrase: Option<String>,
    #[serde(default)]
    pub room_entities: std::collections::HashMap<String, String>,
    pub kws_encoder: String,
    pub kws_decoder: String,
    pub kws_joiner: String,
    pub kws_tokens: String,
    pub keywords: String,
    pub vad_model: String,
    pub asr_encoder: String,
    pub asr_decoder: String,
    pub asr_joiner: String,
    pub asr_tokens: String,
}

impl Config {
    pub fn wake_phrase(&self) -> &str {
        self.wake_phrase.as_deref().filter(|value| !value.trim().is_empty()).unwrap_or("Hey Twin")
    }
}

fn keyword_matches(keyword: &str, phrase: &str) -> bool {
    keyword.replace('_', " ").eq_ignore_ascii_case(phrase)
}

/// Serializes cancellation with the decision to dispatch, never with HTTP.
#[derive(Default)]
pub struct DispatchGate(std::sync::Mutex<DispatchState>);
#[derive(Default)]
struct DispatchState {
    closed: bool,
    in_flight: usize,
}
pub struct DispatchPermit(Arc<DispatchGate>);
impl DispatchGate {
    pub fn cancel(&self) {
        self.0.lock().unwrap_or_else(|error| error.into_inner()).closed = true;
    }
    pub fn commit(self: &Arc<Self>) -> Option<DispatchPermit> {
        let mut state = self.0.lock().unwrap_or_else(|error| error.into_inner());
        if state.closed {
            return None;
        }
        state.in_flight += 1;
        Some(DispatchPermit(self.clone()))
    }
}
impl Drop for DispatchPermit {
    fn drop(&mut self) {
        self.0 .0.lock().unwrap_or_else(|error| error.into_inner()).in_flight -= 1;
    }
}

pub enum Event {
    Listening,
    Awake,
    Transcript { text: String, asr_ms: u128, wake_at: Instant },
    Error(String),
}

pub fn microphones() -> Vec<String> {
    if cfg!(test) || crate::e2e::running() || std::env::var_os("TWINHAUS_SHOW").is_some_and(|value| !value.is_empty()) {
        return vec!["Fixture microphone".into()];
    }
    use cpal::traits::HostTrait;
    cpal::default_host().input_devices().map(|devices| devices.filter_map(|device| device.name().ok()).collect()).unwrap_or_default()
}

fn chime() {
    std::thread::spawn(|| {
        let Some(device) = cpal::default_host().default_output_device() else { return };
        let Ok(supported) = device.default_output_config() else { return };
        if supported.sample_format() != cpal::SampleFormat::F32 {
            return;
        }
        let config = supported.config();
        let channels = config.channels as usize;
        let rate = config.sample_rate.0 as f32;
        let mut frame = 0usize;
        let Ok(stream) = device.build_output_stream(
            &config,
            move |data: &mut [f32], _| {
                for sample in data.chunks_mut(channels) {
                    let t = frame as f32 / rate;
                    let envelope = (1.0 - t / 0.12).clamp(0.0, 1.0);
                    let value = (t * 880.0 * std::f32::consts::TAU).sin() * envelope * 0.1;
                    sample.fill(value);
                    frame += 1;
                }
            },
            |_| {},
            None,
        ) else {
            return;
        };
        if stream.play().is_ok() {
            std::thread::sleep(Duration::from_millis(130));
        }
    });
}

/// A pause after the keyword can produce a complete VAD segment containing
/// only the wake phrase. Keep the request open for the next speech segment.
fn is_wake_only(text: &str) -> bool {
    // A recognizer can hear "Hey Twin" as "a twin" or another short
    // phrase. Only forward segments containing an action the parser accepts.
    !text.split_whitespace().map(|word| word.trim_matches(|c: char| !c.is_alphanumeric()).to_lowercase()).any(|word| {
        matches!(
            word.as_str(),
            "turn"
                | "switch"
                | "set"
                | "dim"
                | "brighten"
                | "make"
                | "activate"
                | "run"
                | "play"
                | "pause"
                | "on"
                | "off"
                | "warmer"
                | "cooler"
                | "red"
                | "blue"
                | "green"
                | "yellow"
                | "purple"
                | "orange"
                | "white"
        )
    })
}

/// Starts a worker. Its bounded channel drops excess microphone chunks, never writes audio.
pub fn start(config: Config, stop: Arc<AtomicBool>, tx: futures::channel::mpsc::UnboundedSender<Event>) {
    std::thread::spawn(move || {
        if let Err(error) = run(config, stop, &tx, None) {
            let _ = tx.unbounded_send(Event::Error(error.to_string()));
        }
    });
}

/// Captures an explicitly requested command until the user finishes it.
/// Audio stays in memory and transcription starts only after capture ends.
pub fn start_dictation(config: Config, stop: Arc<AtomicBool>, finish: Arc<AtomicBool>, tx: futures::channel::mpsc::UnboundedSender<Event>) {
    std::thread::spawn(move || {
        if let Err(error) = run_dictation(config, stop, finish, &tx) {
            let _ = tx.unbounded_send(Event::Error(error.to_string()));
        }
    });
}

type DirectRecognizer = Arc<std::sync::Mutex<OfflineRecognizer>>;
type DirectCache = std::sync::Mutex<Option<(Vec<String>, DirectRecognizer)>>;

/// Keep the local model warm across explicitly requested clips, never audio.
fn direct_recognizer(config: &Config) -> anyhow::Result<DirectRecognizer> {
    static CACHE: std::sync::OnceLock<DirectCache> = std::sync::OnceLock::new();
    let key = vec![config.asr_encoder.clone(), config.asr_decoder.clone(), config.asr_joiner.clone(), config.asr_tokens.clone()];
    let mut cache = CACHE.get_or_init(|| std::sync::Mutex::new(None)).lock().unwrap_or_else(|error| error.into_inner());
    if let Some((loaded, recognizer)) = cache.as_ref() {
        if *loaded == key {
            return Ok(recognizer.clone());
        }
    }
    let mut asr = OfflineRecognizerConfig::default();
    asr.model_config.transducer.encoder = Some(key[0].clone());
    asr.model_config.transducer.decoder = Some(key[1].clone());
    asr.model_config.transducer.joiner = Some(key[2].clone());
    asr.model_config.tokens = Some(key[3].clone());
    asr.model_config.model_type = Some("nemo_transducer".into());
    asr.model_config.provider = Some("cuda".into());
    let recognizer =
        Arc::new(std::sync::Mutex::new(OfflineRecognizer::create(&asr).ok_or_else(|| anyhow::anyhow!("Could not load speech model"))?));
    *cache = Some((key, recognizer.clone()));
    Ok(recognizer)
}

fn run_dictation(
    config: Config,
    stop: Arc<AtomicBool>,
    finish: Arc<AtomicBool>,
    tx: &futures::channel::mpsc::UnboundedSender<Event>,
) -> anyhow::Result<()> {
    if cfg!(test) || crate::e2e::running() || std::env::var_os("TWINHAUS_SHOW").is_some_and(|v| !v.is_empty()) {
        anyhow::bail!("Microphone unavailable in test mode");
    }
    for path in [&config.asr_encoder, &config.asr_decoder, &config.asr_joiner, &config.asr_tokens] {
        if !std::path::Path::new(path).is_file() {
            anyhow::bail!("Voice model files are missing");
        }
    }
    let recognizer = direct_recognizer(&config)?;
    if stop.load(Ordering::SeqCst) {
        return Ok(());
    }
    let host = cpal::default_host();
    let device = if let Some(name) = &config.microphone {
        host.input_devices()?
            .find(|device| device.name().ok().as_deref() == Some(name))
            .ok_or_else(|| anyhow::anyhow!("Microphone not found"))?
    } else {
        host.default_input_device().ok_or_else(|| anyhow::anyhow!("No microphone found"))?
    };
    let supported = device.default_input_config()?;
    let rate = supported.sample_rate().0 as i32;
    let input = supported.config();
    let channels = input.channels as usize;
    let (samples_tx, samples_rx) = mpsc::sync_channel::<Vec<f32>>(64);
    let error_tx = tx.clone();
    let error = move |_| {
        let _ = error_tx.unbounded_send(Event::Error("Microphone stopped".into()));
    };
    let stream = match supported.sample_format() {
        cpal::SampleFormat::F32 => device.build_input_stream(
            &input,
            move |data: &[f32], _| {
                let mono = data.chunks(channels).map(|f| f.iter().sum::<f32>() / f.len() as f32).collect();
                let _ = samples_tx.try_send(mono);
            },
            error,
            None,
        )?,
        cpal::SampleFormat::I16 => device.build_input_stream(
            &input,
            move |data: &[i16], _| {
                let mono = data.chunks(channels).map(|f| f.iter().map(|&v| v as f32 / 32768.0).sum::<f32>() / f.len() as f32).collect();
                let _ = samples_tx.try_send(mono);
            },
            error,
            None,
        )?,
        cpal::SampleFormat::U16 => device.build_input_stream(
            &input,
            move |data: &[u16], _| {
                let mono = data
                    .chunks(channels)
                    .map(|f| f.iter().map(|&v| (v as f32 - 32768.0) / 32768.0).sum::<f32>() / f.len() as f32)
                    .collect();
                let _ = samples_tx.try_send(mono);
            },
            error,
            None,
        )?,
        _ => anyhow::bail!("Unsupported microphone format"),
    };
    let resampler = if rate == 16000 {
        None
    } else {
        Some(LinearResampler::create(rate, 16000).ok_or_else(|| anyhow::anyhow!("Could not prepare microphone"))?)
    };
    if stop.load(Ordering::SeqCst) {
        return Ok(());
    }
    stream.play()?;
    let _ = tx.unbounded_send(Event::Listening);
    let started = Instant::now();
    let mut finish_at = None;
    let mut tail_complete = false;
    let mut audio = Vec::new();
    while !stop.load(Ordering::SeqCst) {
        if finish_at.is_none() {
            if !finish_within_deadline(started.elapsed()) {
                break;
            }
            if finish.load(Ordering::SeqCst) {
                finish_at = Some(Instant::now());
            }
        }
        if finish_at.is_some_and(|at: Instant| at.elapsed() >= Duration::from_millis(200)) {
            tail_complete = true;
            break;
        }
        match samples_rx.recv_timeout(Duration::from_millis(50)) {
            Ok(samples) => audio.extend(resampler.as_ref().map(|r| r.resample(&samples, false)).unwrap_or(samples)),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    drop(stream);
    if stop.load(Ordering::SeqCst) {
        return Ok(());
    }
    validate_direct_clip(finish_at.is_some(), tail_complete, audio.len())?;
    pad_dictation_audio(&mut audio);
    let _ = tx.unbounded_send(Event::Awake);
    let wake_at = finish_at.unwrap_or_else(Instant::now);
    let decode_at = Instant::now();
    let recognizer = recognizer.lock().unwrap_or_else(|error| error.into_inner());
    if stop.load(Ordering::SeqCst) {
        return Ok(());
    }
    let asr_stream = recognizer.create_stream();
    asr_stream.accept_waveform(16000, &audio);
    recognizer.decode(&asr_stream);
    if !stop.load(Ordering::SeqCst) {
        let text = asr_stream.get_result().map(|r| r.text).unwrap_or_default();
        let _ = tx.unbounded_send(Event::Transcript { text, asr_ms: decode_at.elapsed().as_millis(), wake_at });
    }
    Ok(())
}

fn finish_within_deadline(elapsed: Duration) -> bool {
    elapsed < Duration::from_secs(30)
}

fn validate_direct_clip(finished: bool, tail_complete: bool, samples: usize) -> anyhow::Result<()> {
    if !finished {
        anyhow::bail!("Command timed out");
    }
    if !tail_complete {
        anyhow::bail!("Microphone stopped before command finished");
    }
    if samples == 0 {
        anyhow::bail!("No audio received");
    }
    Ok(())
}

fn pad_dictation_audio(audio: &mut Vec<f32>) {
    audio.resize(audio.len().max(24_000), 0.0);
}

/// Feeds a local WAV through the same keyword, VAD and ASR path without a microphone.
pub fn start_fixture(config: Config, path: std::path::PathBuf, stop: Arc<AtomicBool>, tx: futures::channel::mpsc::UnboundedSender<Event>) {
    std::thread::spawn(move || {
        if let Err(error) = run(config, stop, &tx, Some(path)) {
            let _ = tx.unbounded_send(Event::Error(error.to_string()));
        }
    });
}

fn run(
    config: Config,
    stop: Arc<AtomicBool>,
    tx: &futures::channel::mpsc::UnboundedSender<Event>,
    fixture: Option<std::path::PathBuf>,
) -> anyhow::Result<()> {
    if fixture.is_none()
        && (cfg!(test) || crate::e2e::running() || std::env::var_os("TWINHAUS_SHOW").is_some_and(|value| !value.is_empty()))
    {
        anyhow::bail!("Microphone unavailable in test mode");
    }
    for path in [
        &config.kws_encoder,
        &config.kws_decoder,
        &config.kws_joiner,
        &config.kws_tokens,
        &config.keywords,
        &config.vad_model,
        &config.asr_encoder,
        &config.asr_decoder,
        &config.asr_joiner,
        &config.asr_tokens,
    ] {
        if !std::path::Path::new(path).is_file() {
            anyhow::bail!("Voice model files are missing");
        }
    }
    let wake_phrase = config.wake_phrase().to_string();
    let mut kws_config = KeywordSpotterConfig::default();
    kws_config.model_config.transducer.encoder = Some(config.kws_encoder);
    kws_config.model_config.transducer.decoder = Some(config.kws_decoder);
    kws_config.model_config.transducer.joiner = Some(config.kws_joiner);
    kws_config.model_config.tokens = Some(config.kws_tokens);
    kws_config.keywords_file = Some(config.keywords);
    let kws = KeywordSpotter::create(&kws_config).ok_or_else(|| anyhow::anyhow!("Could not load wake model"))?;
    let keyword_stream = kws.create_stream();
    let mut vad_config = VadModelConfig::default();
    vad_config.silero_vad.model = Some(config.vad_model);
    vad_config.silero_vad.threshold = 0.5;
    vad_config.silero_vad.min_silence_duration = 0.5;
    vad_config.silero_vad.min_speech_duration = 0.25;
    vad_config.silero_vad.max_speech_duration = 8.0;
    vad_config.silero_vad.window_size = 512;
    vad_config.sample_rate = 16000;
    let vad = VoiceActivityDetector::create(&vad_config, 10.0).ok_or_else(|| anyhow::anyhow!("Could not load speech detector"))?;
    let mut asr_config = OfflineRecognizerConfig::default();
    asr_config.model_config.transducer.encoder = Some(config.asr_encoder);
    asr_config.model_config.transducer.decoder = Some(config.asr_decoder);
    asr_config.model_config.transducer.joiner = Some(config.asr_joiner);
    asr_config.model_config.tokens = Some(config.asr_tokens);
    asr_config.model_config.model_type = Some("nemo_transducer".into());
    asr_config.model_config.provider = Some("cuda".into());
    let recognizer = Arc::new(std::sync::Mutex::new(
        OfflineRecognizer::create(&asr_config).ok_or_else(|| anyhow::anyhow!("Could not load speech model"))?,
    ));
    let in_flight = Arc::new(AtomicUsize::new(0));
    let (samples_tx, samples_rx) = mpsc::sync_channel::<Vec<f32>>(8);
    let is_fixture = fixture.is_some();
    let (stream, sample_rate) = if let Some(path) = fixture {
        let wave = sherpa_onnx::Wave::read(path.to_string_lossy().as_ref()).ok_or_else(|| anyhow::anyhow!("Could not read fixture"))?;
        let rate = wave.sample_rate();
        let mut samples = wave.samples().to_vec();
        samples.extend(vec![0.0; rate as usize]);
        std::thread::spawn(move || {
            for chunk in samples.chunks((rate as usize / 20).max(1)) {
                if samples_tx.send(chunk.to_vec()).is_err() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        });
        (None, rate)
    } else {
        let host = cpal::default_host();
        let device = if let Some(name) = &config.microphone {
            host.input_devices()?
                .find(|device| device.name().ok().as_deref() == Some(name))
                .ok_or_else(|| anyhow::anyhow!("Microphone not found"))?
        } else {
            host.default_input_device().ok_or_else(|| anyhow::anyhow!("No microphone found"))?
        };
        let supported = device.default_input_config()?;
        let sample_rate = supported.sample_rate().0 as i32;
        let audio_config = supported.config();
        let channels = audio_config.channels as usize;
        let error_tx = tx.clone();
        let error = move |_| {
            let _ = error_tx.unbounded_send(Event::Error("Microphone stopped".into()));
        };
        let stream = match supported.sample_format() {
            cpal::SampleFormat::F32 => device.build_input_stream(
                &audio_config,
                move |data: &[f32], _| {
                    let mono = data.chunks(channels).map(|frame| frame.iter().sum::<f32>() / frame.len() as f32).collect();
                    let _ = samples_tx.try_send(mono);
                },
                error,
                None,
            )?,
            cpal::SampleFormat::I16 => device.build_input_stream(
                &audio_config,
                move |data: &[i16], _| {
                    let mono = data
                        .chunks(channels)
                        .map(|frame| frame.iter().map(|&v| v as f32 / 32768.0).sum::<f32>() / frame.len() as f32)
                        .collect();
                    let _ = samples_tx.try_send(mono);
                },
                error,
                None,
            )?,
            cpal::SampleFormat::U16 => device.build_input_stream(
                &audio_config,
                move |data: &[u16], _| {
                    let mono = data
                        .chunks(channels)
                        .map(|frame| frame.iter().map(|&v| (v as f32 - 32768.0) / 32768.0).sum::<f32>() / frame.len() as f32)
                        .collect();
                    let _ = samples_tx.try_send(mono);
                },
                error,
                None,
            )?,
            _ => anyhow::bail!("Unsupported microphone format"),
        };
        stream.play()?;
        (Some(stream), sample_rate)
    };
    let resampler = if sample_rate == 16000 {
        None
    } else {
        Some(LinearResampler::create(sample_rate, 16000).ok_or_else(|| anyhow::anyhow!("Could not prepare microphone"))?)
    };
    let _ = tx.unbounded_send(Event::Listening);
    let mut wake: Option<Instant> = None;
    let mut completed: Option<Arc<AtomicBool>> = None;
    let mut pending = Vec::new();
    let mut pre_roll = std::collections::VecDeque::with_capacity(16000);
    let mut reset_at = Instant::now();
    while !stop.load(Ordering::SeqCst) {
        let samples = match samples_rx.recv_timeout(Duration::from_millis(100)) {
            Ok(samples) => samples,
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                while in_flight.load(Ordering::SeqCst) > 0 && !stop.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(20));
                }
                break;
            }
        };
        if completed.as_ref().is_some_and(|done| done.load(Ordering::SeqCst)) {
            pending.clear();
            pre_roll.clear();
            vad.reset();
            kws.reset(&keyword_stream);
            wake = None;
            completed = None;
        }
        let samples = resampler.as_ref().map(|r| r.resample(&samples, false)).unwrap_or(samples);
        if wake.is_none() {
            for &sample in &samples {
                if pre_roll.len() == 16000 {
                    pre_roll.pop_front();
                }
                pre_roll.push_back(sample);
            }
            keyword_stream.accept_waveform(16000, &samples);
            while kws.is_ready(&keyword_stream) {
                kws.decode(&keyword_stream);
                if kws.get_result(&keyword_stream).is_some_and(|result| keyword_matches(&result.keyword, &wake_phrase)) {
                    kws.reset(&keyword_stream);
                    vad.reset();
                    pending.clear();
                    pending.extend(pre_roll.drain(..));
                    wake = Some(Instant::now());
                    completed = Some(Arc::new(AtomicBool::new(false)));
                    if !is_fixture {
                        chime();
                    }
                    let _ = tx.unbounded_send(Event::Awake);
                    break;
                }
            }
            if reset_at.elapsed() > Duration::from_secs(30) {
                kws.reset(&keyword_stream);
                reset_at = Instant::now();
            }
        } else {
            pending.extend_from_slice(&samples);
            while pending.len() >= 512 {
                vad.accept_waveform(&pending[..512]);
                drop(pending.drain(..512));
            }
            while let Some(segment) = vad.front() {
                vad.pop();
                let recognizer = recognizer.clone();
                let audio = segment.samples().to_vec();
                let tx = tx.clone();
                let stop = stop.clone();
                let count = in_flight.clone();
                let done = completed.as_ref().expect("awake session").clone();
                let wake_at = wake.expect("awake session");
                count.fetch_add(1, Ordering::SeqCst);
                std::thread::spawn(move || {
                    let start = Instant::now();
                    let recognizer = recognizer.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                    if stop.load(Ordering::SeqCst) || done.load(Ordering::SeqCst) {
                        count.fetch_sub(1, Ordering::SeqCst);
                        return;
                    }
                    let asr_stream = recognizer.create_stream();
                    asr_stream.accept_waveform(16000, &audio);
                    recognizer.decode(&asr_stream);
                    if !stop.load(Ordering::SeqCst) {
                        if let Some(result) = asr_stream.get_result() {
                            if !is_wake_only(&result.text) && done.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst).is_ok()
                            {
                                let _ = tx.unbounded_send(Event::Transcript {
                                    text: result.text,
                                    asr_ms: start.elapsed().as_millis(),
                                    wake_at,
                                });
                            }
                        }
                    }
                    count.fetch_sub(1, Ordering::SeqCst);
                });
            }
            if wake.is_some_and(|time| time.elapsed() > Duration::from_secs(10)) {
                if let Some(done) = completed.take() {
                    done.store(true, Ordering::SeqCst);
                }
                pending.clear();
                pre_roll.clear();
                vad.reset();
                kws.reset(&keyword_stream);
                wake = None;
                let _ = tx.unbounded_send(Event::Listening);
            }
        }
    }
    drop(stream);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{finish_within_deadline, is_wake_only, keyword_matches, pad_dictation_audio, validate_direct_clip, DispatchGate};
    #[test]
    fn dispatch_cancel_has_a_nonblocking_commit_boundary() {
        let cancelled = std::sync::Arc::new(DispatchGate::default());
        cancelled.cancel();
        assert!(cancelled.commit().is_none());
        let committed = std::sync::Arc::new(DispatchGate::default());
        let permit = committed.commit().expect("first request committed");
        committed.cancel();
        assert!(committed.commit().is_none());
        assert_eq!(committed.0.lock().unwrap().in_flight, 1);
        drop(permit);
        assert_eq!(committed.0.lock().unwrap().in_flight, 0);
    }
    #[test]
    fn configured_wake_keyword_must_match_its_alias() {
        assert!(keyword_matches("HEY_TWIN", "Hey Twin"));
        assert!(keyword_matches("OKAY_TWINHAUS", "Okay Twinhaus"));
        assert!(!keyword_matches("HEY_TWIN", "Okay Twinhaus"));
    }
    #[test]
    fn unfinished_or_empty_direct_clip_cannot_be_transcribed() {
        assert!(finish_within_deadline(std::time::Duration::from_millis(29_900)));
        assert!(!finish_within_deadline(std::time::Duration::from_secs(30)));
        assert!(validate_direct_clip(false, false, 100).is_err());
        assert!(validate_direct_clip(true, true, 0).is_err());
        assert!(validate_direct_clip(true, false, 100).is_err());
        assert!(validate_direct_clip(true, true, 100).is_ok());
    }
    #[test]
    fn short_dictation_is_padded_without_cutting_long_audio() {
        let mut short = vec![0.5; 10];
        pad_dictation_audio(&mut short);
        assert_eq!(short.len(), 24_000);
        assert_eq!(short[9], 0.5);
        assert_eq!(short[10], 0.0);
        let mut long = vec![0.25; 30_000];
        pad_dictation_audio(&mut long);
        assert_eq!(long.len(), 30_000);
        assert_eq!(long[29_999], 0.25);
    }
    #[test]
    fn wake_only_segments_do_not_end_a_request() {
        for text in ["", "Hey Twin.", "twin", "HEY", "A twin"] {
            assert!(is_wake_only(text));
        }
        for text in ["Hey Twin dim the lights", "dim the lights", "turn on"] {
            assert!(!is_wake_only(text));
        }
    }
}
