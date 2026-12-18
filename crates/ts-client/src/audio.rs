use anyhow::Result;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, StreamConfig};
use ringbuf::{
    traits::{Consumer, Producer, Split},
    HeapRb,
};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;
use ts_protocol::codec::{AudioDecoder, SAMPLE_RATE};

#[derive(Debug, Clone, Default)]
pub struct AudioDeviceList {
    pub outputs: Vec<String>,
    pub inputs: Vec<String>,
    pub default_output: Option<String>,
    pub default_input: Option<String>,
}

pub fn enumerate_audio_devices() -> AudioDeviceList {
    let host = cpal::default_host();
    let outputs = host
        .output_devices()
        .map(|it| it.map(|d| d.to_string()).collect())
        .unwrap_or_default();
    let inputs = host
        .input_devices()
        .map(|it| it.map(|d| d.to_string()).collect())
        .unwrap_or_default();
    let default_output = host.default_output_device().map(|d| d.to_string());
    let default_input = host.default_input_device().map(|d| d.to_string());
    AudioDeviceList {
        outputs,
        inputs,
        default_output,
        default_input,
    }
}

#[derive(Debug, Clone)]
pub struct AudioSettings {
    pub output_device: String, // "auto" or substring/name
    pub input_device: String,  // "auto" or substring/name
    pub auto_switch: bool,
    pub no_mic: bool,
}

#[derive(Clone)]
pub struct AudioController {
    settings: Arc<Mutex<AudioSettings>>,
    generation: Arc<AtomicU64>,
    active_output: Arc<Mutex<String>>,
    active_input: Arc<Mutex<String>>,
}

impl AudioController {
    pub fn update(&self, output_device: String, input_device: String, auto_switch: bool, no_mic: bool) {
        let mut s = self.settings.lock().unwrap();
        s.output_device = output_device;
        s.input_device = input_device;
        s.auto_switch = auto_switch;
        s.no_mic = no_mic;
        self.generation.fetch_add(1, Ordering::SeqCst);
    }

    pub fn set_output_device(&self, dev: String) {
        self.settings.lock().unwrap().output_device = dev;
        self.generation.fetch_add(1, Ordering::SeqCst);
    }

    pub fn set_input_device(&self, dev: String) {
        self.settings.lock().unwrap().input_device = dev;
        self.generation.fetch_add(1, Ordering::SeqCst);
    }

    pub fn set_no_mic(&self, no_mic: bool) {
        self.settings.lock().unwrap().no_mic = no_mic;
        self.generation.fetch_add(1, Ordering::SeqCst);
    }

    pub fn current_devices(&self) -> (String, String) {
        let out = self.active_output.lock().unwrap().clone();
        let inp = self.active_input.lock().unwrap().clone();
        (out, inp)
    }
}

pub struct AudioSystem {
    running: Arc<AtomicBool>,
    controller: AudioController,
}

impl Drop for AudioSystem {
    fn drop(&mut self) {
        self.running.store(false, Ordering::SeqCst);
    }
}

fn find_output_device(host: &cpal::Host, desired: &str) -> Option<cpal::Device> {
    if !desired.is_empty() && !desired.eq_ignore_ascii_case("auto") {
        let needle = desired.to_lowercase();
        if let Ok(mut devs) = host.output_devices() {
            if let Some(d) = devs.find(|d| d.to_string().to_lowercase().contains(&needle)) {
                return Some(d);
            }
        }
    }
    host.default_output_device()
}

fn find_input_device(host: &cpal::Host, desired: &str) -> Option<cpal::Device> {
    if !desired.is_empty() && !desired.eq_ignore_ascii_case("auto") {
        let needle = desired.to_lowercase();
        if let Ok(mut devs) = host.input_devices() {
            if let Some(d) = devs.find(|d| d.to_string().to_lowercase().contains(&needle)) {
                return Some(d);
            }
        }
    }
    host.default_input_device()
}

impl AudioSystem {
    pub fn start(
        mic_tx: mpsc::Sender<Vec<f32>>,
        mut game_rx: mpsc::Receiver<Vec<u8>>,
        initial: AudioSettings,
    ) -> Result<Self> {
        let running = Arc::new(AtomicBool::new(true));
        let generation = Arc::new(AtomicU64::new(1));
        let settings = Arc::new(Mutex::new(initial));
        let active_output = Arc::new(Mutex::new("Initializing...".to_string()));
        let active_input = Arc::new(Mutex::new("Initializing...".to_string()));

        let controller = AudioController {
            settings: settings.clone(),
            generation: generation.clone(),
            active_output: active_output.clone(),
            active_input: active_input.clone(),
        };

        // Shared decoded audio ring buffer so output hot-swaps lose zero decoder state
        let game_ring = HeapRb::<f32>::new(48000 * 2 * 2);
        let (mut game_prod, game_cons) = game_ring.split();
        let game_cons_shared = Arc::new(Mutex::new(game_cons));

        tokio::spawn(async move {
            let mut decoder = AudioDecoder::new(2).unwrap();
            while let Some(packet) = game_rx.recv().await {
                if let Ok(pcm_i16) = decoder.decode(Some(&packet), false) {
                    for sample in pcm_i16 {
                        let f32_sample = (sample as f32) / 32768.0;
                        let _ = game_prod.try_push(f32_sample);
                    }
                }
            }
        });

        // --- 1. Output Playback Hot-Swap Thread ---
        let running_out = running.clone();
        let settings_out = settings.clone();
        let gen_out = generation.clone();
        let active_out_label = active_output.clone();
        let cons_out = game_cons_shared.clone();

        std::thread::Builder::new()
            .name("ts-client-audio-out".into())
            .spawn(move || {
                let host = cpal::default_host();
                while running_out.load(Ordering::SeqCst) {
                    let cur_gen = gen_out.load(Ordering::SeqCst);
                    let cfg = settings_out.lock().unwrap().clone();

                    let Some(device) = find_output_device(&host, &cfg.output_device) else {
                        *active_out_label.lock().unwrap() = "No output device".to_string();
                        std::thread::sleep(std::time::Duration::from_millis(500));
                        continue;
                    };
                    let dev_name = device.to_string();
                    *active_out_label.lock().unwrap() = dev_name.clone();
                    tracing::info!("Playing game audio on: {}", dev_name);

                    let supported_out = device.default_output_config().ok();
                    let (out_channels, out_rate) = match supported_out {
                        Some(ref c) => (c.channels().max(1), c.sample_rate().max(8000)),
                        None => (2, SAMPLE_RATE),
                    };
                    let game_config = StreamConfig {
                        channels: out_channels,
                        sample_rate: out_rate,
                        buffer_size: cpal::BufferSize::Default,
                    };

                    let (err_tx, err_rx) = std::sync::mpsc::channel::<()>();
                    let cons_cb = cons_out.clone();
                    let out_ch = out_channels as usize;
                    let step = SAMPLE_RATE as f64 / out_rate as f64;
                    let mut phase = 0.0f64;
                    let mut cur_l = 0.0f32;
                    let mut cur_r = 0.0f32;
                    let stream_res = device.build_output_stream(
                        game_config,
                        move |data: &mut [f32], _: &_| {
                            if let Ok(mut c) = cons_cb.try_lock() {
                                for frame in data.chunks_mut(out_ch) {
                                    if out_rate == SAMPLE_RATE {
                                        cur_l = c.try_pop().unwrap_or(0.0);
                                        cur_r = c.try_pop().unwrap_or(0.0);
                                    } else {
                                        while phase >= 1.0 {
                                            cur_l = c.try_pop().unwrap_or(0.0);
                                            cur_r = c.try_pop().unwrap_or(0.0);
                                            phase -= 1.0;
                                        }
                                        phase += step;
                                    }
                                    if out_ch == 1 {
                                        frame[0] = (cur_l + cur_r) * 0.5;
                                    } else {
                                        frame[0] = cur_l;
                                        frame[1] = cur_r;
                                        for extra in &mut frame[2..] {
                                            *extra = 0.0;
                                        }
                                    }
                                }
                            } else {
                                data.fill(0.0);
                            }
                        },
                        move |err| {
                            let s = err.to_string();
                            if !s.contains("5") && !s.contains("underrun") && !s.contains("32") {
                                tracing::warn!("Audio output error ({}), restarting...", s);
                                let _ = err_tx.send(());
                            }
                        },
                        None,
                    );

                    match stream_res {
                        Ok(stream) => {
                            if let Err(e) = stream.play() {
                                tracing::warn!("Audio output play failed: {}", e);
                                std::thread::sleep(std::time::Duration::from_millis(400));
                                continue;
                            }
                            let mut last_default_check = std::time::Instant::now();
                            while running_out.load(Ordering::SeqCst) {
                                if err_rx.try_recv().is_ok() {
                                    break;
                                }
                                if gen_out.load(Ordering::SeqCst) != cur_gen {
                                    break;
                                }
                                if last_default_check.elapsed() >= std::time::Duration::from_secs(3) {
                                    last_default_check = std::time::Instant::now();
                                    let latest = settings_out.lock().unwrap().clone();
                                    if latest.auto_switch && latest.output_device.eq_ignore_ascii_case("auto") {
                                        if let Some(sys_def) = host.default_output_device() {
                                            if sys_def.to_string() != dev_name {
                                                tracing::info!(
                                                    "System default output changed: {} -> {}",
                                                    dev_name,
                                                    sys_def.to_string()
                                                );
                                                break;
                                            }
                                        }
                                    }
                                }
                                std::thread::sleep(std::time::Duration::from_millis(250));
                            }
                            drop(stream);
                            std::thread::sleep(std::time::Duration::from_millis(100));
                        }
                        Err(e) => {
                            tracing::warn!("Failed to open audio output {}: {}", dev_name, e);
                            std::thread::sleep(std::time::Duration::from_millis(600));
                        }
                    }
                }
            })?;

        // --- 2. Mic Capture Hot-Swap Thread ---
        let running_in = running.clone();
        let settings_in = settings;
        let gen_in = generation;
        let active_in_label = active_input;

        std::thread::Builder::new()
            .name("ts-client-audio-in".into())
            .spawn(move || {
                let host = cpal::default_host();
                while running_in.load(Ordering::SeqCst) {
                    let cur_gen = gen_in.load(Ordering::SeqCst);
                    let cfg = settings_in.lock().unwrap().clone();

                    if cfg.no_mic {
                        *active_in_label.lock().unwrap() = "Disabled".to_string();
                        while running_in.load(Ordering::SeqCst)
                            && gen_in.load(Ordering::SeqCst) == cur_gen
                            && settings_in.lock().unwrap().no_mic
                        {
                            std::thread::sleep(std::time::Duration::from_millis(300));
                        }
                        continue;
                    }

                    let Some(mic_device) = find_input_device(&host, &cfg.input_device) else {
                        *active_in_label.lock().unwrap() = "No mic device".to_string();
                        std::thread::sleep(std::time::Duration::from_millis(600));
                        continue;
                    };
                    let dev_name = mic_device.to_string();
                    *active_in_label.lock().unwrap() = dev_name.clone();
                    tracing::info!("Capturing mic audio from: {}", dev_name);

                    let supported_config = mic_device.default_input_config().ok();
                    let (native_channels, native_rate, native_format) = match supported_config {
                        Some(ref c) => (c.channels() as usize, c.sample_rate(), c.sample_format()),
                        None => (1, SAMPLE_RATE, SampleFormat::F32),
                    };

                    let mic_config = StreamConfig {
                        channels: native_channels as u16,
                        sample_rate: native_rate,
                        buffer_size: cpal::BufferSize::Default,
                    };

                    let need_resample = native_rate != 48000;
                    let mic_tx_clone = mic_tx.clone();
                    let (err_tx, err_rx) = std::sync::mpsc::channel::<()>();
                    let err_tx_cb = err_tx.clone();

                    let stream_res = match native_format {
                        SampleFormat::F32 => {
                            let tx = mic_tx_clone;
                            mic_device.build_input_stream(
                                mic_config,
                                move |data: &[f32], _: &_| {
                                    let mono = convert_to_mono_48k(data, native_channels, native_rate, need_resample);
                                    let _ = tx.try_send(mono);
                                },
                                move |err| {
                                    tracing::warn!("Mic capture error: {}", err);
                                    let _ = err_tx_cb.send(());
                                },
                                None,
                            )
                        }
                        SampleFormat::I16 => {
                            let tx = mic_tx_clone;
                            mic_device.build_input_stream(
                                mic_config,
                                move |data: &[i16], _: &_| {
                                    let f32_data: Vec<f32> = data.iter().map(|&s| s as f32 / 32768.0).collect();
                                    let mono = convert_to_mono_48k(&f32_data, native_channels, native_rate, need_resample);
                                    let _ = tx.try_send(mono);
                                },
                                move |err| {
                                    tracing::warn!("Mic capture error: {}", err);
                                    let _ = err_tx_cb.send(());
                                },
                                None,
                            )
                        }
                        _ => {
                            let tx = mic_tx_clone;
                            mic_device.build_input_stream(
                                mic_config,
                                move |data: &[f32], _: &_| {
                                    let mono = convert_to_mono_48k(data, native_channels, native_rate, need_resample);
                                    let _ = tx.try_send(mono);
                                },
                                move |err| {
                                    tracing::warn!("Mic capture error: {}", err);
                                    let _ = err_tx_cb.send(());
                                },
                                None,
                            )
                        }
                    };

                    match stream_res {
                        Ok(stream) => {
                            if stream.play().is_err() {
                                std::thread::sleep(std::time::Duration::from_millis(500));
                                continue;
                            }
                            let mut last_default_check = std::time::Instant::now();
                            while running_in.load(Ordering::SeqCst) {
                                if err_rx.try_recv().is_ok() {
                                    break;
                                }
                                if gen_in.load(Ordering::SeqCst) != cur_gen {
                                    break;
                                }
                                if last_default_check.elapsed() >= std::time::Duration::from_secs(3) {
                                    last_default_check = std::time::Instant::now();
                                    let latest = settings_in.lock().unwrap().clone();
                                    if latest.auto_switch && latest.input_device.eq_ignore_ascii_case("auto") {
                                        if let Some(sys_def) = host.default_input_device() {
                                            if sys_def.to_string() != dev_name {
                                                tracing::info!(
                                                    "System default mic changed: {} -> {}",
                                                    dev_name,
                                                    sys_def.to_string()
                                                );
                                                break;
                                            }
                                        }
                                    }
                                }
                                std::thread::sleep(std::time::Duration::from_millis(300));
                            }
                            drop(stream);
                            std::thread::sleep(std::time::Duration::from_millis(100));
                        }
                        Err(e) => {
                            tracing::warn!("Failed to open mic {}: {}", dev_name, e);
                            std::thread::sleep(std::time::Duration::from_millis(600));
                        }
                    }
                }
            })?;

        Ok(Self {
            running,
            controller,
        })
    }

    pub fn controller(&self) -> AudioController {
        self.controller.clone()
    }
}

/// Converts audio from any channel count and sample rate to mono @ 48kHz f32
fn convert_to_mono_48k(
    data: &[f32],
    src_channels: usize,
    src_rate: u32,
    need_resample: bool,
) -> Vec<f32> {
    let mono: Vec<f32> = if src_channels <= 1 {
        data.to_vec()
    } else {
        data.chunks_exact(src_channels)
            .map(|frame| frame.iter().sum::<f32>() / (src_channels as f32))
            .collect()
    };

    if !need_resample || src_rate == 48000 || src_rate == 0 {
        return mono;
    }

    let src_frames = mono.len();
    let ratio = 48000.0 / src_rate as f64;
    let dst_frames = (src_frames as f64 * ratio) as usize;
    let mut out = Vec::with_capacity(dst_frames);

    for i in 0..dst_frames {
        let src_pos = i as f64 / ratio;
        let idx = src_pos as usize;
        let frac = (src_pos - idx as f64) as f32;

        if idx + 1 < src_frames {
            let s = mono[idx] * (1.0 - frac) + mono[idx + 1] * frac;
            out.push(s);
        } else if idx < src_frames {
            out.push(mono[idx]);
        }
    }

    out
}
