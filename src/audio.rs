//! Audio file I/O and sample-rate conversion, backed by mature crates:
//! - `hound` for WAV decoding/encoding
//! - `symphonia` for MP3/M4A/AAC/FLAC/OGG decoding
//! - `rubato` for high-quality FFT sample-rate conversion

use std::fs;
use std::path::Path;

use std::fs::File;

use anyhow::{anyhow, bail, ensure, Context, Result};
use hound::{SampleFormat, WavReader, WavSpec, WavWriter};
use rubato::audioadapter::Adapter;
use rubato::audioadapter_buffers::direct::SequentialSliceOfVecs;
use rubato::{Fft, FixedSync, Resampler};
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::DecoderOptions;
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

pub const DEFAULT_SAMPLE_RATE: u32 = 48_000;

/// Audio decoded at its native sample rate as stereo f32, for analysis.
#[derive(Clone, Debug)]
pub struct NativeAudio {
    pub sample_rate: u32,
    pub source_channels: u16,
    pub source_bits: u16,
    pub left: Vec<f32>,
    pub right: Vec<f32>,
}

/// Decode a WAV/MP3/M4A/AAC/FLAC/OGG file at its native rate for analysis.
/// WAV files use hound (also reporting exact bit depth); other formats fall back to symphonia.
pub fn load_audio_native(path: &Path) -> Result<NativeAudio> {
    if let Ok(reader) = WavReader::open(path) {
        let spec = reader.spec();
        drop(reader);
        if let Ok(decoded) = load_wav_resampled(path, spec.sample_rate) {
            return Ok(NativeAudio {
                sample_rate: spec.sample_rate,
                source_channels: spec.channels,
                source_bits: spec.bits_per_sample,
                left: decoded.left,
                right: decoded.right,
            });
        }
    }
    decode_with_symphonia(path)
}

fn decode_with_symphonia(path: &Path) -> Result<NativeAudio> {
    let file = Box::new(
        File::open(path)
            .with_context(|| format!("failed to open audio file {}", path.display()))?,
    );
    let stream = MediaSourceStream::new(file, Default::default());
    let mut hint = Hint::new();
    if let Some(extension) = path.extension().and_then(|extension| extension.to_str()) {
        hint.with_extension(extension);
    }
    let probed = symphonia::default::get_probe()
        .format(
            &hint,
            stream,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .map_err(|error| anyhow!("failed to probe audio {}: {error}", path.display()))?;
    let mut format = probed.format;
    let track = format
        .default_track()
        .ok_or_else(|| anyhow!("audio {} has no default track", path.display()))?;
    let track_id = track.id;
    let codec_params = track.codec_params.clone();
    let mut decoder = symphonia::default::get_codecs()
        .make(&codec_params, &DecoderOptions::default())
        .map_err(|error| anyhow!("failed to create decoder for {}: {error}", path.display()))?;

    let mut sample_buffer: Option<SampleBuffer<f32>> = None;
    let mut sample_rate = codec_params.sample_rate.unwrap_or(0);
    let mut channels = 0usize;
    let mut interleaved = Vec::new();
    loop {
        let packet = match format.next_packet() {
            Ok(packet) => packet,
            Err(SymphoniaError::IoError(_)) => break,
            Err(error) => return Err(anyhow!("failed to read audio {}: {error}", path.display())),
        };
        if packet.track_id() != track_id {
            continue;
        }
        match decoder.decode(&packet) {
            Ok(buffer) => {
                if sample_buffer.is_none() {
                    let spec = *buffer.spec();
                    sample_rate = spec.rate;
                    channels = spec.channels.count();
                    sample_buffer = Some(SampleBuffer::<f32>::new(buffer.capacity() as u64, spec));
                }
                if let Some(target) = &mut sample_buffer {
                    target.copy_interleaved_ref(buffer);
                    interleaved.extend_from_slice(target.samples());
                }
            }
            Err(SymphoniaError::DecodeError(_)) => continue,
            Err(SymphoniaError::IoError(_)) => break,
            Err(error) => {
                return Err(anyhow!(
                    "failed to decode audio {}: {error}",
                    path.display()
                ))
            }
        }
    }

    if channels == 0 || sample_rate == 0 {
        bail!("audio {} contains no decodable samples", path.display());
    }
    let frames = interleaved.len() / channels;
    let (left, right) = if channels == 1 {
        (
            interleaved[..frames].to_vec(),
            interleaved[..frames].to_vec(),
        )
    } else {
        let mut left = Vec::with_capacity(frames);
        let mut right = Vec::with_capacity(frames);
        for frame in interleaved.chunks_exact(channels) {
            left.push(frame[0]);
            right.push(frame[1]);
        }
        (left, right)
    };
    Ok(NativeAudio {
        sample_rate,
        source_channels: channels as u16,
        source_bits: codec_params.bits_per_sample.unwrap_or(0) as u16,
        left,
        right,
    })
}

/// Decoded audio, always stereo and already resampled to the render sample rate.
#[derive(Clone, Debug)]
pub struct DecodedAudio {
    pub source_sample_rate: u32,
    pub source_channels: u16,
    pub source_bits: u16,
    pub left: Vec<f32>,
    pub right: Vec<f32>,
}

impl DecodedAudio {
    pub fn frames(&self) -> usize {
        self.left.len()
    }

    pub fn duration_seconds(&self, sample_rate: u32) -> f64 {
        self.frames() as f64 / sample_rate as f64
    }
}

/// Load any supported audio asset (WAV via hound; MP3/M4A/AAC/FLAC/OGG via symphonia)
/// as stereo f32 and resample it to `target_rate`. Audio clips use this entry point.
pub fn load_audio_resampled(path: &Path, target_rate: u32) -> Result<DecodedAudio> {
    if WavReader::open(path).is_ok() {
        return load_wav_resampled(path, target_rate);
    }
    let native = decode_with_symphonia(path)?;
    let (mut left, mut right) = (native.left, native.right);
    if native.sample_rate != target_rate {
        let (resampled_left, resampled_right) =
            resample_stereo(native.sample_rate, target_rate, &left, &right)?;
        left = resampled_left;
        right = resampled_right;
    }
    Ok(DecodedAudio {
        source_sample_rate: native.sample_rate,
        source_channels: native.source_channels,
        source_bits: native.source_bits,
        left,
        right,
    })
}

/// Load a WAV asset (mono or stereo PCM/float) and resample it to `target_rate`.
pub fn load_wav_resampled(path: &Path, target_rate: u32) -> Result<DecodedAudio> {
    let mut reader = WavReader::open(path)
        .with_context(|| format!("failed to open WAV asset {}", path.display()))?;
    let spec = reader.spec();

    if spec.channels == 0 || spec.channels > 2 {
        bail!(
            "audio asset {} has {} channels; only mono and stereo WAV files are supported",
            path.display(),
            spec.channels
        );
    }
    if spec.bits_per_sample == 0 || spec.bits_per_sample > 32 {
        bail!(
            "audio asset {} uses {} bits per sample; expected 1..=32",
            path.display(),
            spec.bits_per_sample
        );
    }

    let raw: Vec<f32> = match spec.sample_format {
        SampleFormat::Float => reader
            .samples::<f32>()
            .map(|sample| {
                sample.map_err(|error| anyhow!("failed to decode {}: {error}", path.display()))
            })
            .collect::<Result<Vec<f32>>>()?,
        SampleFormat::Int => {
            let scale = (1_i64 << (spec.bits_per_sample - 1)) as f32;
            reader
                .samples::<i32>()
                .map(|sample| {
                    sample
                        .map(|value| value as f32 / scale)
                        .map_err(|error| anyhow!("failed to decode {}: {error}", path.display()))
                })
                .collect::<Result<Vec<f32>>>()?
        }
    };

    let channels = spec.channels as usize;
    let frames = raw.len() / channels;
    let (mut left, mut right) = if channels == 1 {
        let mono = &raw[..frames];
        (mono.to_vec(), mono.to_vec())
    } else {
        let mut left = Vec::with_capacity(frames);
        let mut right = Vec::with_capacity(frames);
        let (frame_chunks, _) = raw.as_chunks::<2>();
        for frame in frame_chunks {
            left.push(frame[0]);
            right.push(frame[1]);
        }
        (left, right)
    };

    if spec.sample_rate != target_rate {
        let (resampled_left, resampled_right) =
            resample_stereo(spec.sample_rate, target_rate, &left, &right)?;
        left = resampled_left;
        right = resampled_right;
    }

    Ok(DecodedAudio {
        source_sample_rate: spec.sample_rate,
        source_channels: spec.channels,
        source_bits: spec.bits_per_sample,
        left,
        right,
    })
}

/// Resample stereo audio with rubato's synchronous FFT resampler.
fn resample_stereo(
    input_rate: u32,
    output_rate: u32,
    left: &[f32],
    right: &[f32],
) -> Result<(Vec<f32>, Vec<f32>)> {
    let frames = left.len();
    ensure!(
        frames == right.len(),
        "resampling received channels of different lengths"
    );
    if frames == 0 {
        return Ok((Vec::new(), Vec::new()));
    }

    let input_data = vec![
        left.iter()
            .map(|&sample| sample as f64)
            .collect::<Vec<f64>>(),
        right
            .iter()
            .map(|&sample| sample as f64)
            .collect::<Vec<f64>>(),
    ];
    let input = SequentialSliceOfVecs::new(&input_data, 2, frames)
        .map_err(|error| anyhow!("failed to prepare resampler input: {error}"))?;

    let mut resampler = Fft::<f64>::new(
        input_rate as usize,
        output_rate as usize,
        1024,
        2,
        FixedSync::Both,
    )
    .map_err(|error| anyhow!("failed to create FFT resampler: {error}"))?;

    let output = resampler
        .process_all(&input, frames, None)
        .map_err(|error| anyhow!("failed to resample audio: {error}"))?;
    let output_frames = output.frames();

    let mut out_left = Vec::with_capacity(output_frames);
    let mut out_right = Vec::with_capacity(output_frames);
    for frame in 0..output_frames {
        let l = output
            .read_sample(0, frame)
            .ok_or_else(|| anyhow!("failed to read resampled left channel at frame {frame}"))?;
        let r = output
            .read_sample(1, frame)
            .ok_or_else(|| anyhow!("failed to read resampled right channel at frame {frame}"))?;
        out_left.push(l as f32);
        out_right.push(r as f32);
    }

    Ok((out_left, out_right))
}

/// Write stereo `f32` audio as a 16-bit PCM WAV using hound.
pub fn write_wav_stereo(path: &Path, sample_rate: u32, left: &[f32], right: &[f32]) -> Result<()> {
    ensure!(
        left.len() == right.len(),
        "left and right channels have different lengths"
    );
    ensure!(sample_rate > 0, "sample rate must be positive");

    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .with_context(|| format!("failed to create {}", parent.display()))?;
        }
    }

    let spec = WavSpec {
        channels: 2,
        sample_rate,
        bits_per_sample: 16,
        sample_format: SampleFormat::Int,
    };
    let mut writer = WavWriter::create(path, spec)
        .with_context(|| format!("failed to create WAV file {}", path.display()))?;
    for (&l, &r) in left.iter().zip(right) {
        writer
            .write_sample(to_i16(l))
            .with_context(|| format!("failed to write {}", path.display()))?;
        writer
            .write_sample(to_i16(r))
            .with_context(|| format!("failed to write {}", path.display()))?;
    }
    writer
        .finalize()
        .with_context(|| format!("failed to finalize WAV file {}", path.display()))?;
    Ok(())
}

fn to_i16(sample: f32) -> i16 {
    (sample.clamp(-1.0, 1.0) * i16::MAX as f32).round() as i16
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_ID: AtomicU64 = AtomicU64::new(0);

    fn temp_wav(label: &str) -> std::path::PathBuf {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "mujic-audio-{}-{}-{}.wav",
            std::process::id(),
            label,
            id
        ))
    }

    #[test]
    fn writes_and_reads_back_stereo_wav() {
        let path = temp_wav("roundtrip");
        let left = [0.0_f32, 0.5, -0.5, 0.25];
        let right = [0.0_f32, -0.25, 0.25, -0.5];
        write_wav_stereo(&path, 48_000, &left, &right).unwrap();

        let mut reader = WavReader::open(&path).unwrap();
        let spec = reader.spec();
        assert_eq!(spec.channels, 2);
        assert_eq!(spec.sample_rate, 48_000);
        assert_eq!(spec.bits_per_sample, 16);
        assert_eq!(spec.sample_format, SampleFormat::Int);
        let samples: Vec<i16> = reader.samples::<i16>().map(|s| s.unwrap()).collect();
        assert_eq!(samples.len(), 8);
        assert_eq!(samples[2], (0.5_f32 * i16::MAX as f32).round() as i16);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn symphonia_fallback_decodes_audio_to_stereo() {
        let path = temp_wav("symphonia");
        let frames = 400usize;
        {
            let spec = WavSpec {
                channels: 2,
                sample_rate: 16_000,
                bits_per_sample: 16,
                sample_format: SampleFormat::Int,
            };
            let mut writer = WavWriter::create(&path, spec).unwrap();
            for index in 0..frames {
                let sample = ((index as f32) * 0.08).sin() * 0.4;
                writer
                    .write_sample((sample * i16::MAX as f32) as i16)
                    .unwrap();
                writer
                    .write_sample((-sample * i16::MAX as f32) as i16)
                    .unwrap();
            }
            writer.finalize().unwrap();
        }
        let decoded = decode_with_symphonia(&path).unwrap();
        assert_eq!(decoded.sample_rate, 16_000);
        assert_eq!(decoded.source_channels, 2);
        assert_eq!(decoded.left.len(), frames);
        assert_eq!(decoded.right.len(), frames);
        assert!(decoded.left.iter().any(|sample| sample.abs() > 0.1));
        assert!(decoded
            .left
            .iter()
            .zip(&decoded.right)
            .any(|(l, r)| (*l - *r).abs() > 0.1));
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn resamples_44k1_to_48k() {
        let path = temp_wav("resample");
        let input_rate = 44_100_u32;
        let seconds = 0.25_f64;
        let frames = (input_rate as f64 * seconds) as usize;
        {
            let spec = WavSpec {
                channels: 1,
                sample_rate: input_rate,
                bits_per_sample: 16,
                sample_format: SampleFormat::Int,
            };
            let mut writer = WavWriter::create(&path, spec).unwrap();
            for index in 0..frames {
                let t = index as f32 / input_rate as f32;
                let value = (t * 440.0 * std::f32::consts::TAU).sin() * 0.5;
                writer
                    .write_sample((value * i16::MAX as f32) as i16)
                    .unwrap();
            }
            writer.finalize().unwrap();
        }

        let decoded = load_audio_resampled(&path, 48_000).unwrap();
        let expected = (frames as f64 * 48_000.0 / 44_100.0) as usize;
        assert_eq!(decoded.source_sample_rate, 44_100);
        assert_eq!(decoded.frames(), decoded.right.len());
        assert!(
            (decoded.frames() as i64 - expected as i64).abs() <= 4,
            "expected about {expected} frames, got {}",
            decoded.frames()
        );
        assert!(decoded.left.iter().any(|sample| sample.abs() > 0.05));
        let _ = fs::remove_file(&path);
    }
}
