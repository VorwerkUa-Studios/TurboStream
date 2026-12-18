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
use ts_protocol::codec::AudioDecoder;

#[derive(Debug, Clone, Default)]
pub struct HostAudioDeviceList {
    pub outputs: Vec<String>,
    pub default_output: Option<String>,
}

pub fn enumerate_host_audio_devices() -> HostAudioDeviceList {
    let host = cpal::default_host();
    let outputs = host
        .output_devices()
        .map(|it| it.map(|d| d.to_string()).collect())
        .unwrap_or_default();
    let default_output = host.default_output_device().map(|d| d.to_string());
    HostAudioDeviceList {
        outputs,
        default_output,
    }
}

#[derive(Debug, Clone)]
pub struct HostAudioSettings {
    pub audio_device: String, // "auto", "default", or substring
    pub mic_device: String,   // default "CABLE Input"
    pub no_mic: bool,
}

#[derive(Clone)]
pub struct HostAudioController {
    settings: Arc<Mutex<HostAudioSettings>>,
    generation: Arc<AtomicU64>,
}

impl HostAudioController {
    pub fn set_audio_device(&self, dev: String) {
        self.settings.lock().unwrap().audio_device = dev;
        self.generation.fetch_add(1, Ordering::SeqCst);
    }

    pub fn set_mic_device(&self, dev: String) {
        self.settings.lock().unwrap().mic_device = dev;
        self.generation.fetch_add(1, Ordering::SeqCst);
    }

    pub fn set_no_mic(&self, no_mic: bool) {
        self.settings.lock().unwrap().no_mic = no_mic;
        self.generation.fetch_add(1, Ordering::SeqCst);
    }
}

pub struct AudioSystem {
    running: Arc<AtomicBool>,
    controller: HostAudioController,
}

impl Drop for AudioSystem {
    fn drop(&mut self) {
        self.running.store(false, Ordering::SeqCst);
    }
}

fn pick_game_device(host: &cpal::Host, filter: &str) -> Option<cpal::Device> {
    if !filter.eq_ignore_ascii_case("default") && !filter.is_empty() {
        if let Ok(devices) = host.output_devices() {
            let needle = filter.to_lowercase();
            for d in devices {
                let name = d.to_string();
                if filter.eq_ignore_ascii_case("auto") {
                    if name.contains("Steam Streaming Speakers") {
                        return Some(d);
                    }
                } else if name.to_lowercase().contains(&needle) {
                    return Some(d);
                }
            }
        }
    }
    host.default_output_device()
}

impl AudioSystem {
    pub fn start(
        game_tx: mpsc::Sender<Vec<f32>>,
        mic_rx: mpsc::Receiver<Vec<u8>>,
        audio_device_filter: Option<&str>,
        mic_device_filter: Option<&str>,
        no_mic: bool,
    ) -> Result<Self> {
        let running = Arc::new(AtomicBool::new(true));
        let generation = Arc::new(AtomicU64::new(1));
        let settings = Arc::new(Mutex::new(HostAudioSettings {
            audio_device: audio_device_filter.unwrap_or("auto").to_string(),
            mic_device: mic_device_filter.unwrap_or("CABLE Input").to_string(),
            no_mic,
        }));

        let controller = HostAudioController {
            settings: settings.clone(),
            generation: generation.clone(),
        };

        // --- 1. Game Audio (WASAPI Loopback with auto-switch & hot-swap) ---
        let running_out = running.clone();
        let settings_out = settings.clone();
        let gen_out = generation.clone();
        std::thread::Builder::new()
            .name("ts-host-audio-loopback".into())
            .spawn(move || {
                let host = cpal::default_host();
                while running_out.load(Ordering::SeqCst) {
                    let cur_gen = gen_out.load(Ordering::SeqCst);
                    let cfg = settings_out.lock().unwrap().clone();

                    let Some(game_device) = pick_game_device(&host, &cfg.audio_device) else {
                        std::thread::sleep(std::time::Duration::from_millis(500));
                        continue;
                    };
                    let dev_name = game_device.to_string();
                    tracing::info!("Capturing game audio from: {}", dev_name);

                    let Ok(supported_config) = game_device.default_output_config() else {
                        std::thread::sleep(std::time::Duration::from_millis(500));
                        continue;
                    };

                    let native_channels = supported_config.channels();
                    let native_sample_rate = supported_config.sample_rate();
                    let native_format = supported_config.sample_format();

                    let game_config = StreamConfig {
                        channels: native_channels,
                        sample_rate: native_sample_rate,
                        buffer_size: cpal::BufferSize::Default,
                    };

                    let need_resample = native_sample_rate != 48000;
                    let src_channels = native_channels as usize;
                    let src_rate_u32 = native_sample_rate;
                    let game_tx_clone = game_tx.clone();

                    let (err_tx, err_rx) = std::sync::mpsc::channel::<()>();
                    let err_tx_clone = err_tx.clone();

                    let stream_res = match native_format {
                        SampleFormat::F32 => {
                            let tx = game_tx_clone;
                            game_device.build_input_stream(
                                game_config,
                                move |data: &[f32], _: &_| {
                                    let converted = convert_to_stereo_48k(data, src_channels, src_rate_u32, need_resample);
                                    let _ = tx.try_send(converted);
                                },
                                move |err| {
                                    let s = err.to_string();
                                    if !s.contains("underrun") && !s.contains("overrun") {
                                        let _ = err_tx_clone.send(());
                                    }
                                },
                                None,
                            )
                        }
                        SampleFormat::I16 => {
                            let tx = game_tx_clone;
                            game_device.build_input_stream(
                                game_config,
                                move |data: &[i16], _: &_| {
                                    let f32_data: Vec<f32> = data.iter().map(|&s| s as f32 / 32768.0).collect();
                                    let converted = convert_to_stereo_48k(&f32_data, src_channels, src_rate_u32, need_resample);
                                    let _ = tx.try_send(converted);
                                },
                                move |err| {
                                    let s = err.to_string();
                                    if !s.contains("underrun") && !s.contains("overrun") {
                                        let _ = err_tx_clone.send(());
                                    }
                                },
                                None,
                            )
                        }
                        SampleFormat::U16 => {
                            let tx = game_tx_clone;
                            game_device.build_input_stream(
                                game_config,
                                move |data: &[u16], _: &_| {
                                    let f32_data: Vec<f32> = data.iter().map(|&s| (s as f32 / 32768.0) - 1.0).collect();
                                    let converted = convert_to_stereo_48k(&f32_data, src_channels, src_rate_u32, need_resample);
                                    let _ = tx.try_send(converted);
                                },
                                move |err| {
                                    let s = err.to_string();
                                    if !s.contains("underrun") && !s.contains("overrun") {
                                        let _ = err_tx_clone.send(());
                                    }
                                },
                                None,
                            )
                        }
                        _ => {
                            std::thread::sleep(std::time::Duration::from_millis(1000));
                            continue;
                        }
                    };

                    if let Ok(stream) = stream_res {
                        if stream.play().is_ok() {
                            let mut last_default_check = std::time::Instant::now();
                            while running_out.load(Ordering::SeqCst) {
                                if err_rx.try_recv().is_ok() {
                                    break;
                                }
                                if gen_out.load(Ordering::SeqCst) != cur_gen {
                                    break;
                                }
                                // Follow Windows default output device changes at low polling frequency (every 3s)
                                if last_default_check.elapsed() >= std::time::Duration::from_secs(3) {
                                    last_default_check = std::time::Instant::now();
                                    let latest = settings_out.lock().unwrap().clone();
                                    if latest.audio_device.eq_ignore_ascii_case("auto")
                                        || latest.audio_device.eq_ignore_ascii_case("default")
                                    {
                                        if let Some(now_dev) = pick_game_device(&host, &latest.audio_device) {
                                            if now_dev.to_string() != dev_name {
                                                tracing::info!(
                                                    "Host default audio changed: {} -> {}",
                                                    dev_name,
                                                    now_dev.to_string()
                                                );
                                                break;
                                            }
                                        }
                                    }
                                }
                                std::thread::sleep(std::time::Duration::from_millis(300));
                            }
                        }
                        drop(stream);
                    }
                    std::thread::sleep(std::time::Duration::from_millis(250));
                }
            })?;

        // --- 2. Mic Audio (VB-CABLE Output with hot-swap) ---
        let mic_ring = HeapRb::<f32>::new(48000 * 2);
        let (mut mic_prod, mic_cons) = mic_ring.split();
        let mic_cons_shared = Arc::new(Mutex::new(mic_cons));

        let mut mic_rx = mic_rx;
        tokio::spawn(async move {
            let mut decoder = AudioDecoder::new(1).unwrap();
            while let Some(packet) = mic_rx.recv().await {
                if let Ok(pcm_i16) = decoder.decode(Some(&packet), false) {
                    for sample in pcm_i16 {
                        let f32_sample = (sample as f32) / 32768.0;
                        let _ = mic_prod.try_push(f32_sample);
                    }
                }
            }
        });

        let running_mic = running.clone();
        let settings_mic = settings;
        let gen_mic = generation;
        std::thread::Builder::new()
            .name("ts-host-mic-out".into())
            .spawn(move || {
                let host = cpal::default_host();
                while running_mic.load(Ordering::SeqCst) {
                    let cur_gen = gen_mic.load(Ordering::SeqCst);
                    let cfg = settings_mic.lock().unwrap().clone();

                    if cfg.no_mic {
                        while running_mic.load(Ordering::SeqCst)
                            && gen_mic.load(Ordering::SeqCst) == cur_gen
                            && settings_mic.lock().unwrap().no_mic
                        {
                            std::thread::sleep(std::time::Duration::from_millis(400));
                        }
                        continue;
                    }

                    let target_lower = cfg.mic_device.to_lowercase();
                    let mic_device_opt = host
                        .output_devices()
                        .ok()
                        .and_then(|mut devs| devs.find(|d| d.to_string().to_lowercase().contains(&target_lower)));

                    let Some(mic_device) = mic_device_opt else {
                        std::thread::sleep(std::time::Duration::from_millis(1000));
                        continue;
                    };

                    let Ok(mic_supported) = mic_device.default_output_config() else {
                        std::thread::sleep(std::time::Duration::from_millis(800));
                        continue;
                    };

                    let mic_channels = mic_supported.channels() as usize;
                    let mic_rate = mic_supported.sample_rate();
                    let mic_config = StreamConfig {
                        channels: mic_supported.channels(),
                        sample_rate: mic_rate,
                        buffer_size: cpal::BufferSize::Default,
                    };

                    let (err_tx, err_rx) = std::sync::mpsc::channel::<()>();
                    let cons_cb = mic_cons_shared.clone();
                    let step = 48_000.0f64 / mic_rate.max(1) as f64;
                    let mut phase = 0.0f64;
                    let mut cur_sample = 0.0f32;
                    let stream_res = mic_device.build_output_stream(
                        mic_config,
                        move |data: &mut [f32], _: &_| {
                            if let Ok(mut c) = cons_cb.try_lock() {
                                for frame in data.chunks_mut(mic_channels) {
                                    if mic_rate == 48_000 {
                                        cur_sample = c.try_pop().unwrap_or(0.0);
                                    } else {
                                        while phase >= 1.0 {
                                            cur_sample = c.try_pop().unwrap_or(0.0);
                                            phase -= 1.0;
                                        }
                                        phase += step;
                                    }
                                    for ch in frame.iter_mut() {
                                        *ch = cur_sample;
                                    }
                                }
                            } else {
                                data.fill(0.0);
                            }
                        },
                        move |_| {
                            let _ = err_tx.send(());
                        },
                        None,
                    );

                    if let Ok(stream) = stream_res {
                        if stream.play().is_ok() {
                            tracing::info!("Outputting client mic to: {}", mic_device.to_string());
                            while running_mic.load(Ordering::SeqCst) {
                                if err_rx.try_recv().is_ok() || gen_mic.load(Ordering::SeqCst) != cur_gen {
                                    break;
                                }
                                std::thread::sleep(std::time::Duration::from_millis(400));
                            }
                        }
                        drop(stream);
                    }
                    std::thread::sleep(std::time::Duration::from_millis(400));
                }
            })?;

        Ok(Self { running, controller })
    }

    pub fn controller(&self) -> HostAudioController {
        self.controller.clone()
    }
}

fn convert_to_stereo_48k(
    data: &[f32],
    src_channels: usize,
    src_rate: u32,
    need_resample: bool,
) -> Vec<f32> {
    let stereo: Vec<f32> = if src_channels == 2 {
        data.to_vec()
    } else if src_channels == 1 {
        data.iter().flat_map(|&s| [s, s]).collect()
    } else {
        let frames = data.len() / src_channels;
        let mut out = Vec::with_capacity(frames * 2);
        for i in 0..frames {
            out.push(data[i * src_channels]);
            out.push(data[i * src_channels + 1]);
        }
        out
    };

    if !need_resample || src_rate == 48000 {
        return stereo;
    }

    let src_frames = stereo.len() / 2;
    let ratio = 48000.0 / src_rate as f64;
    let dst_frames = (src_frames as f64 * ratio) as usize;
    let mut out = Vec::with_capacity(dst_frames * 2);

    for i in 0..dst_frames {
        let src_pos = i as f64 / ratio;
        let idx = src_pos as usize;
        let frac = (src_pos - idx as f64) as f32;

        if idx + 1 < src_frames {
            let l = stereo[idx * 2] * (1.0 - frac) + stereo[(idx + 1) * 2] * frac;
            let r = stereo[idx * 2 + 1] * (1.0 - frac) + stereo[(idx + 1) * 2 + 1] * frac;
            out.push(l);
            out.push(r);
        } else if idx < src_frames {
            out.push(stereo[idx * 2]);
            out.push(stereo[idx * 2 + 1]);
        }
    }

    out
}
