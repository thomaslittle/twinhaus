#![allow(dead_code)]
//! Local synthetic audio to mock Home Assistant probe.

mod app {
    pub fn manual_fixture() -> bool {
        false
    }
}
mod e2e {
    pub fn running() -> bool {
        false
    }
}
mod hue {
    #[derive(Clone, Debug)]
    pub struct LightState {
        pub on: bool,
        pub bri: u8,
        pub hue: u16,
        pub sat: u8,
        pub ct: u16,
        pub mode: String,
        pub reachable: bool,
    }
}
mod house {
    pub fn now() -> u64 {
        0
    }
}
mod creds {
    pub fn get(_: &str) -> Option<String> {
        None
    }
    pub fn put(_: &str, _: &str) -> anyhow::Result<()> {
        Ok(())
    }
}
#[path = "../src/homeassistant.rs"]
mod homeassistant;
#[path = "../src/voice.rs"]
mod voice;
#[path = "../src/voice_worker.rs"]
mod voice_worker;
use futures::StreamExt;
use std::sync::{atomic::AtomicBool, Arc};
fn main() {
    let root = std::env::current_dir().unwrap().join("target/models");
    let kws = root.join("sherpa-onnx-kws-zipformer-gigaspeech-3.3M-2024-01-01");
    let asr = root.join("sherpa-onnx-nemo-parakeet-tdt-0.6b-v2-int8");
    let path = |p: std::path::PathBuf| p.to_string_lossy().to_string();
    let cfg = voice_worker::Config {
        kws_encoder: path(kws.join("encoder-epoch-12-avg-2-chunk-16-left-64.int8.onnx")),
        kws_decoder: path(kws.join("decoder-epoch-12-avg-2-chunk-16-left-64.onnx")),
        kws_joiner: path(kws.join("joiner-epoch-12-avg-2-chunk-16-left-64.int8.onnx")),
        kws_tokens: path(kws.join("tokens.txt")),
        keywords: path(kws.join("hey_twin.txt")),
        vad_model: path(root.join("silero_vad.onnx")),
        asr_encoder: path(asr.join("encoder.int8.onnx")),
        asr_decoder: path(asr.join("decoder.int8.onnx")),
        asr_joiner: path(asr.join("joiner.int8.onnx")),
        asr_tokens: path(asr.join("tokens.txt")),
        ..Default::default()
    };
    if std::env::args().any(|arg| arg == "--observe-mic") {
        let (tx, mut rx) = futures::channel::mpsc::unbounded();
        let stop = Arc::new(AtomicBool::new(false));
        voice_worker::start(cfg, stop.clone(), tx);
        let timer = stop.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_secs(30));
            timer.store(true, std::sync::atomic::Ordering::SeqCst);
        });
        futures::executor::block_on(async {
            let mut wakes = 0;
            while let Some(event) = rx.next().await {
                match event {
                    voice_worker::Event::Listening => println!("Microphone listening"),
                    voice_worker::Event::Awake => wakes += 1,
                    voice_worker::Event::Error(_) => println!("Microphone error"),
                    voice_worker::Event::Transcript { .. } => {}
                }
            }
            println!("Observed wakes: {wakes} during up to 30 seconds");
        });
        return;
    }
    let mic_fixture = std::env::args().any(|arg| arg == "--mic-fixture");
    let stop = Arc::new(AtomicBool::new(false));
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let state = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let fixture_state = state.clone();
    let server_stop = stop.clone();
    let server = std::thread::spawn(move || {
        use std::io::{Read, Write};
        let (mut stream, _) = loop {
            match listener.accept() {
                Ok(connection) => break connection,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    if server_stop.load(std::sync::atomic::Ordering::SeqCst) {
                        return;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
                Err(_) => return,
            }
        };
        stream.set_read_timeout(Some(std::time::Duration::from_secs(5))).unwrap();
        let mut bytes = Vec::new();
        let mut buffer = [0; 4096];
        loop {
            let n = stream.read(&mut buffer).unwrap();
            if n == 0 {
                break;
            }
            bytes.extend_from_slice(&buffer[..n]);
            if let Some(end) = bytes.windows(4).position(|w| w == b"\r\n\r\n") {
                let headers = String::from_utf8_lossy(&bytes[..end]);
                let length = headers
                    .lines()
                    .find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").and_then(|v| v.trim().parse::<usize>().ok()))
                    .unwrap_or(0);
                if bytes.len() >= end + 4 + length {
                    break;
                }
            }
        }
        let request = String::from_utf8(bytes).unwrap();
        let (header, body) = request.split_once("\r\n\r\n").unwrap();
        let data: serde_json::Value = serde_json::from_str(body).unwrap();
        assert!(header.starts_with("POST /api/services/light/turn_on "));
        assert_eq!(data["brightness_pct"], 20.0);
        assert_eq!(data["entity_id"], serde_json::json!(["light.office"]));
        fixture_state.store(20, std::sync::atomic::Ordering::SeqCst);
        stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n[]").unwrap();
        println!("fixture HA confirmed brightness 20 percent");
    });
    let (tx, mut rx) = futures::channel::mpsc::unbounded();
    if mic_fixture {
        voice_worker::start(cfg, stop.clone(), tx);
    } else {
        voice_worker::start_fixture(cfg, root.join("hey-twin-fixture.wav"), stop.clone(), tx);
    }
    futures::executor::block_on(async {
        while let Some(event) = rx.next().await {
            match event {
                voice_worker::Event::Listening => {
                    println!("listening");
                    if mic_fixture {
                        let timer = stop.clone();
                        std::thread::spawn(move || {
                            std::thread::sleep(std::time::Duration::from_secs(60));
                            timer.store(true, std::sync::atomic::Ordering::SeqCst);
                        });
                    }
                }
                voice_worker::Event::Awake => println!("wake"),
                voice_worker::Event::Error(e) => println!("error: {e}"),
                voice_worker::Event::Transcript { text, asr_ms, wake_at } => {
                    if !mic_fixture {
                        println!("synthetic transcript: {text}; asr {asr_ms} ms; wake to text {} ms", wake_at.elapsed().as_millis());
                    } else {
                        println!("microphone speech decoded in {asr_ms} ms");
                    }
                    let targets =
                        vec![voice::Target { entity_id: "light.office".into(), name: "office light".into(), room: "office".into() }];
                    match voice::parse(&text, &targets, Some("office")) {
                        Ok(action) if action.domain == "light" && action.service == "turn_on" && action.data["brightness_pct"] == 20.0 => {
                            homeassistant::call_service(&base, "fixture-token", &action.domain, &action.service, &action.data).unwrap();
                            println!("fixture wake to response {} ms", wake_at.elapsed().as_millis());
                            if mic_fixture {
                                stop.store(true, std::sync::atomic::Ordering::SeqCst);
                            }
                        }
                        _ => println!("Command did not match fixture action"),
                    }
                }
            }
        }
    });
    stop.store(true, std::sync::atomic::Ordering::SeqCst);
    server.join().unwrap();
    assert_eq!(state.load(std::sync::atomic::Ordering::SeqCst), 20);
    println!("fixture state: brightness 20 percent");
}
