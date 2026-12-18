//! Offline audio analysis for comparing muzic renders with reference recordings.
//!
//! The metrics are deliberately reference-free: loudness (`RMS`, crest factor), macro
//! dynamics, stereo correlation/width, spectral centroid/rolloff/flatness, and a ten-band
//! long-term spectrum. They are computed from FFT frames with Hann windows, so a later
//! comparison can use either raw WAV files or the JSON emitted by `mujic analyze --json`.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use rustfft::num_complex::Complex32;
use rustfft::FftPlanner;

use crate::audio::load_audio_native;

pub const BANDS: [(&str, f64, f64); 10] = [
    ("<63", 20.0, 63.0),
    ("63-125", 63.0, 125.0),
    ("125-250", 125.0, 250.0),
    ("250-500", 250.0, 500.0),
    ("500-1k", 500.0, 1_000.0),
    ("1k-2k", 1_000.0, 2_000.0),
    ("2k-4k", 2_000.0, 4_000.0),
    ("4k-8k", 4_000.0, 8_000.0),
    ("8k-16k", 8_000.0, 16_000.0),
    ("16k+", 16_000.0, 20_000.0),
];

#[derive(Clone, Debug)]
pub struct BandEnergy {
    pub name: &'static str,
    pub low_hz: f64,
    pub high_hz: f64,
    /// Fraction of total analyzed spectral power, 0..=1.
    pub share: f64,
    /// Band energy relative to total power, in dB (10 * log10(share)).
    pub db: f64,
}

#[derive(Clone, Debug)]
pub struct AudioAnalysis {
    pub path: Option<PathBuf>,
    pub sample_rate: u32,
    pub source_channels: u16,
    pub source_bits: u16,
    pub frames: usize,
    pub duration_seconds: f64,
    pub peak: f64,
    pub peak_dbfs: f64,
    pub rms: f64,
    pub rms_dbfs: f64,
    /// Peak above RMS, in dB. Higher = more transient/spiky.
    pub crest_db: f64,
    /// Difference between the 95th and 10th percentile of 400 ms short-term RMS windows.
    pub dynamic_range_db: f64,
    /// Left/right Pearson correlation; 1.0 mono, 0.0 unrelated, negative = out of phase.
    pub stereo_correlation: Option<f64>,
    /// Side/mid energy ratio in dB. More negative = narrower; None for mono/dual-mono.
    pub side_mid_db: Option<f64>,
    /// Left minus right energy in dB; positive = louder on the left.
    pub left_right_balance_db: Option<f64>,
    pub spectral_centroid_hz: f64,
    pub rolloff_85_hz: f64,
    pub rolloff_95_hz: f64,
    /// Wiener entropy-like flatness: ~0 for pure tones, higher for noise.
    pub spectral_flatness: f64,
    pub bands: Vec<BandEnergy>,
}

impl AudioAnalysis {
    pub fn to_json(&self) -> String {
        fn num(value: f64) -> String {
            if value.is_finite() {
                format!("{value:.6}")
            } else {
                "null".to_string()
            }
        }
        fn opt(value: Option<f64>) -> String {
            match value {
                Some(value) => num(value),
                None => "null".to_string(),
            }
        }
        let bands = self
            .bands
            .iter()
            .map(|band| {
                format!(
                    "{{\"name\":\"{}\",\"low_hz\":{},\"high_hz\":{},\"share\":{},\"db\":{}}}",
                    band.name,
                    num(band.low_hz),
                    num(band.high_hz),
                    num(band.share),
                    num(band.db)
                )
            })
            .collect::<Vec<_>>()
            .join(",");
        let path = self
            .path
            .as_ref()
            .map(|path| {
                let text = path.display().to_string().replace('\\', "/");
                text.replace('"', "\\\"")
            })
            .unwrap_or_default();
        format!(
            concat!(
                "{{",
                "\"path\":\"{}\",",
                "\"sample_rate\":{},",
                "\"channels\":{},",
                "\"bits\":{},",
                "\"frames\":{},",
                "\"duration_seconds\":{},",
                "\"peak\":{},\"peak_dbfs\":{},",
                "\"rms\":{},\"rms_dbfs\":{},",
                "\"crest_db\":{},",
                "\"dynamic_range_db\":{},",
                "\"stereo_correlation\":{},",
                "\"side_mid_db\":{},",
                "\"left_right_balance_db\":{},",
                "\"spectral_centroid_hz\":{},",
                "\"rolloff_85_hz\":{},",
                "\"rolloff_95_hz\":{},",
                "\"spectral_flatness\":{},",
                "\"bands\":[{}]",
                "}}"
            ),
            path,
            self.sample_rate,
            self.source_channels,
            self.source_bits,
            self.frames,
            num(self.duration_seconds),
            num(self.peak),
            num(self.peak_dbfs),
            num(self.rms),
            num(self.rms_dbfs),
            num(self.crest_db),
            num(self.dynamic_range_db),
            opt(self.stereo_correlation),
            opt(self.side_mid_db),
            opt(self.left_right_balance_db),
            num(self.spectral_centroid_hz),
            num(self.rolloff_85_hz),
            num(self.rolloff_95_hz),
            num(self.spectral_flatness),
            bands
        )
    }
}

/// Analyze a WAV/MP3/M4A/AAC/FLAC/OGG file at its native sample rate.
/// Mono files are analyzed as dual-mono.
pub fn analyze_file(path: &Path) -> Result<AudioAnalysis> {
    let decoded = load_audio_native(path)
        .with_context(|| format!("failed to decode audio file {}", path.display()))?;
    Ok(analyze_samples(
        Some(path.to_path_buf()),
        decoded.sample_rate,
        decoded.source_channels,
        decoded.source_bits,
        &decoded.left,
        &decoded.right,
    ))
}

/// Analyze stereo sample buffers at `sample_rate`; `left` and `right` must have equal length.
pub fn analyze_samples(
    path: Option<PathBuf>,
    sample_rate: u32,
    source_channels: u16,
    source_bits: u16,
    left: &[f32],
    right: &[f32],
) -> AudioAnalysis {
    assert_eq!(
        left.len(),
        right.len(),
        "analysis channels differ in length"
    );
    let frames = left.len();
    let duration_seconds = if sample_rate > 0 {
        frames as f64 / sample_rate as f64
    } else {
        0.0
    };

    let mut sum_l2 = 0.0_f64;
    let mut sum_r2 = 0.0_f64;
    let mut sum_lr = 0.0_f64;
    let mut peak = 0.0_f64;
    let mut mono = Vec::with_capacity(frames);
    for (&l, &r) in left.iter().zip(right) {
        let lf = l as f64;
        let rf = r as f64;
        sum_l2 += lf * lf;
        sum_r2 += rf * rf;
        sum_lr += lf * rf;
        peak = peak.max(lf.abs()).max(rf.abs());
        mono.push(0.5 * (l + r));
    }

    let rms = if frames > 0 {
        ((sum_l2 + sum_r2) / (2.0 * frames as f64)).sqrt()
    } else {
        0.0
    };
    let peak_dbfs = linear_to_db(peak);
    let rms_dbfs = linear_to_db(rms);
    let crest_db = if peak > 0.0 && rms > 0.0 {
        20.0 * (peak / rms).log10()
    } else {
        0.0
    };

    let stereo_correlation = if sum_l2 > 1e-20 && sum_r2 > 1e-20 {
        Some((sum_lr / (sum_l2.sqrt() * sum_r2.sqrt())).clamp(-1.0, 1.0))
    } else {
        None
    };
    let left_right_balance_db = if sum_l2 > 1e-20 && sum_r2 > 1e-20 {
        Some(10.0 * (sum_l2 / sum_r2).log10())
    } else {
        None
    };
    let side_energy = ((sum_l2 + sum_r2 - 2.0 * sum_lr) / 4.0).max(0.0);
    let mid_energy = ((sum_l2 + sum_r2 + 2.0 * sum_lr) / 4.0).max(0.0);
    let side_mid_db = if mid_energy > 1e-20 && side_energy > 1e-20 {
        Some(10.0 * (side_energy / mid_energy).log10())
    } else {
        None
    };

    let dynamic_range_db = short_term_dynamic_range(&mono, sample_rate);
    let spectrum = analyze_spectrum(&mono, sample_rate);

    AudioAnalysis {
        path,
        sample_rate,
        source_channels,
        source_bits,
        frames,
        duration_seconds,
        peak,
        peak_dbfs,
        rms,
        rms_dbfs,
        crest_db,
        dynamic_range_db,
        stereo_correlation,
        side_mid_db,
        left_right_balance_db,
        spectral_centroid_hz: spectrum.centroid_hz,
        rolloff_85_hz: spectrum.rolloff_85_hz,
        rolloff_95_hz: spectrum.rolloff_95_hz,
        spectral_flatness: spectrum.flatness,
        bands: spectrum.bands,
    }
}

fn linear_to_db(value: f64) -> f64 {
    if value > 0.0 {
        20.0 * value.log10()
    } else {
        f64::NEG_INFINITY
    }
}

fn short_term_dynamic_range(mono: &[f32], sample_rate: u32) -> f64 {
    if mono.is_empty() || sample_rate == 0 {
        return 0.0;
    }
    let window = ((sample_rate as f64 * 0.4).round() as usize).max(1);
    let hop = ((sample_rate as f64 * 0.1).round() as usize).max(1);
    let mut levels = Vec::new();
    let mut start = 0usize;
    loop {
        let end = (start + window).min(mono.len());
        if end <= start {
            break;
        }
        let energy: f64 = mono[start..end]
            .iter()
            .map(|&sample| (sample as f64) * (sample as f64))
            .sum::<f64>()
            / (end - start) as f64;
        let db = 10.0 * energy.log10();
        // Ignore digital/near-silence windows (e.g. pauses between phrases).
        if db.is_finite() && db > -70.0 {
            levels.push(db);
        }
        if end == mono.len() {
            break;
        }
        start += hop;
    }
    if levels.is_empty() {
        return 0.0;
    }
    levels.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let low = percentile(&levels, 0.10);
    let high = percentile(&levels, 0.95);
    (high - low).max(0.0)
}

fn percentile(sorted: &[f64], fraction: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let index = ((sorted.len() - 1) as f64 * fraction).round() as usize;
    sorted[index.min(sorted.len() - 1)]
}

struct Spectrum {
    centroid_hz: f64,
    rolloff_85_hz: f64,
    rolloff_95_hz: f64,
    flatness: f64,
    bands: Vec<BandEnergy>,
}

fn analyze_spectrum(mono: &[f32], sample_rate: u32) -> Spectrum {
    const FFT_LEN: usize = 4096;
    let empty_bands = || {
        BANDS
            .iter()
            .map(|&(name, low_hz, high_hz)| BandEnergy {
                name,
                low_hz,
                high_hz,
                share: 0.0,
                db: f64::NEG_INFINITY,
            })
            .collect::<Vec<_>>()
    };
    if mono.is_empty() || sample_rate == 0 {
        return Spectrum {
            centroid_hz: 0.0,
            rolloff_85_hz: 0.0,
            rolloff_95_hz: 0.0,
            flatness: 0.0,
            bands: empty_bands(),
        };
    }

    let window: Vec<f32> = (0..FFT_LEN)
        .map(|index| {
            0.5 - 0.5 * (2.0 * std::f64::consts::PI * index as f64 / (FFT_LEN - 1) as f64).cos()
        })
        .map(|value| value as f32)
        .collect();
    let mut planner = FftPlanner::<f32>::new();
    let fft = planner.plan_fft_forward(FFT_LEN);
    let mut accumulated = vec![0.0_f64; FFT_LEN / 2 + 1];
    let mut frames_used = 0usize;
    let hop = FFT_LEN / 2;
    let mut start = 0usize;
    loop {
        if start >= mono.len() {
            break;
        }
        let take = (mono.len() - start).min(FFT_LEN);
        let frame_energy: f64 = mono[start..start + take]
            .iter()
            .map(|&sample| (sample as f64) * (sample as f64))
            .sum::<f64>()
            / take as f64;
        if frame_energy > 1e-10 {
            let mut buffer = vec![Complex32::new(0.0, 0.0); FFT_LEN];
            for (index, sample) in buffer.iter_mut().enumerate().take(take) {
                *sample = Complex32::new(mono[start + index] * window[index], 0.0);
            }
            fft.process(&mut buffer);
            for (bin, slot) in accumulated.iter_mut().enumerate().skip(1) {
                *slot += buffer[bin].norm_sqr() as f64;
            }
            frames_used += 1;
        }
        if start + FFT_LEN >= mono.len() {
            break;
        }
        start += hop;
    }

    if frames_used == 0 {
        return Spectrum {
            centroid_hz: 0.0,
            rolloff_85_hz: 0.0,
            rolloff_95_hz: 0.0,
            flatness: 0.0,
            bands: empty_bands(),
        };
    }

    let nyquist = sample_rate as f64 / 2.0;
    let bin_hz = sample_rate as f64 / FFT_LEN as f64;
    let mut total_power = 0.0_f64;
    let mut weighted_frequency = 0.0_f64;
    let mut band_power = vec![0.0_f64; BANDS.len()];
    let mut powers = Vec::new();
    let mut frequencies = Vec::new();
    for (bin, &power) in accumulated.iter().enumerate().skip(1) {
        let frequency = bin as f64 * bin_hz;
        if frequency < 20.0 || frequency > 20_000.0_f64.min(nyquist) {
            continue;
        }
        total_power += power;
        weighted_frequency += power * frequency;
        powers.push(power);
        frequencies.push(frequency);
        for (band_index, &(_, low_hz, high_hz)) in BANDS.iter().enumerate() {
            if frequency >= low_hz && frequency < high_hz {
                band_power[band_index] += power;
                break;
            }
        }
    }

    let centroid_hz = if total_power > 0.0 {
        weighted_frequency / total_power
    } else {
        0.0
    };
    let (rolloff_85_hz, rolloff_95_hz) = if total_power > 0.0 {
        let mut cumulative = 0.0;
        let mut roll85 = 0.0;
        let mut roll95 = 0.0;
        let mut got85 = false;
        for (&frequency, &power) in frequencies.iter().zip(&powers) {
            cumulative += power;
            if !got85 && cumulative >= total_power * 0.85 {
                roll85 = frequency;
                got85 = true;
            }
            if cumulative >= total_power * 0.95 {
                roll95 = frequency;
                break;
            }
        }
        (roll85, roll95)
    } else {
        (0.0, 0.0)
    };

    let flatness = if !powers.is_empty() {
        let arithmetic = powers.iter().sum::<f64>() / powers.len() as f64;
        if arithmetic > 0.0 {
            let ln_mean = powers
                .iter()
                .map(|&power| (power + 1e-20).ln())
                .sum::<f64>()
                / powers.len() as f64;
            (ln_mean.exp() / arithmetic).clamp(0.0, 1.0)
        } else {
            0.0
        }
    } else {
        0.0
    };

    let band_total: f64 = band_power.iter().sum();
    let bands = BANDS
        .iter()
        .enumerate()
        .map(|(index, &(name, low_hz, high_hz))| {
            let share = if band_total > 0.0 {
                band_power[index] / band_total
            } else {
                0.0
            };
            BandEnergy {
                name,
                low_hz,
                high_hz,
                share,
                db: if share > 0.0 {
                    10.0 * share.log10()
                } else {
                    f64::NEG_INFINITY
                },
            }
        })
        .collect();

    Spectrum {
        centroid_hz,
        rolloff_85_hz,
        rolloff_95_hz,
        flatness,
        bands,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::TAU;

    fn sine_stereo(
        sample_rate: u32,
        seconds: f64,
        frequency: f64,
        amplitude: f32,
    ) -> (Vec<f32>, Vec<f32>) {
        let frames = (sample_rate as f64 * seconds) as usize;
        let mut left = Vec::with_capacity(frames);
        let mut right = Vec::with_capacity(frames);
        for index in 0..frames {
            let phase = TAU * frequency * index as f64 / sample_rate as f64;
            let sample = (phase.sin() as f32) * amplitude;
            left.push(sample);
            right.push(sample);
        }
        (left, right)
    }

    #[test]
    fn sine_has_expected_level_centroid_and_bands() {
        let (left, right) = sine_stereo(16_000, 1.0, 440.0, 0.5);
        let analysis = analyze_samples(None, 16_000, 2, 16, &left, &right);
        assert!((analysis.peak - 0.5).abs() < 0.01, "peak {}", analysis.peak);
        assert!(
            (analysis.rms - 0.353_553).abs() < 0.01,
            "rms {}",
            analysis.rms
        );
        assert!((analysis.spectral_centroid_hz - 440.0).abs() < 15.0);
        assert!(analysis.rolloff_95_hz >= 400.0 && analysis.rolloff_95_hz <= 500.0);
        assert!(analysis.spectral_flatness < 0.01);
        let dominant = analysis
            .bands
            .iter()
            .max_by(|a, b| a.share.partial_cmp(&b.share).unwrap())
            .unwrap();
        assert_eq!(dominant.name, "250-500");
        assert!(dominant.share > 0.9);
        // Dual-mono: fully correlated and no side energy.
        assert!((analysis.stereo_correlation.unwrap() - 1.0).abs() < 1e-4);
        assert!(analysis.side_mid_db.is_none());
        assert_eq!(analysis.duration_seconds, 1.0);
    }

    #[test]
    fn out_of_phase_channels_have_negative_correlation_and_side_energy() {
        let (left, right) = sine_stereo(16_000, 0.5, 200.0, 0.3);
        let inverted_half: Vec<f32> = right.iter().map(|sample| -sample * 0.5).collect();
        let analysis = analyze_samples(None, 16_000, 2, 16, &left, &inverted_half);
        assert!(analysis.stereo_correlation.unwrap() < -0.99);
        // side > mid because right is inverted and lower level than left.
        assert!(analysis.side_mid_db.unwrap() > 9.0);
        assert!((analysis.spectral_centroid_hz - 200.0).abs() < 15.0);
        assert!(analysis.rms > 0.15);
    }

    #[test]
    fn high_frequency_content_raises_centroid_and_flatness() {
        let (low_l, low_r) = sine_stereo(16_000, 0.5, 200.0, 0.3);
        let low = analyze_samples(None, 16_000, 2, 16, &low_l, &low_r);
        let frames = low_l.len();
        let mut high_l = Vec::with_capacity(frames);
        let mut high_r = Vec::with_capacity(frames);
        let mut noise_l = Vec::with_capacity(frames);
        let mut noise_r = Vec::with_capacity(frames);
        let mut state = 0x1234_5678_u32;
        for index in 0..frames {
            let phase = TAU * 6_000.0 * index as f64 / 16_000.0;
            high_l.push((phase.sin() as f32) * 0.2);
            high_r.push((phase.sin() as f32) * 0.2);
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let noise = ((state >> 8) as f32 / 8_388_608.0 - 1.0) * 0.2;
            noise_l.push(noise);
            noise_r.push(noise);
        }
        let high = analyze_samples(None, 16_000, 2, 16, &high_l, &high_r);
        let noise = analyze_samples(None, 16_000, 2, 16, &noise_l, &noise_r);
        assert!(high.spectral_centroid_hz > low.spectral_centroid_hz * 5.0);
        assert!(high.rolloff_95_hz > low.rolloff_95_hz);
        assert!(noise.spectral_flatness > high.spectral_flatness);
        assert!(high
            .bands
            .iter()
            .any(|band| band.name == "4k-8k" && band.share > 0.5));
        assert!(noise.spectral_flatness > 0.2);
    }

    #[test]
    fn analysis_json_contains_expected_fields() {
        let (left, right) = sine_stereo(16_000, 0.25, 440.0, 0.25);
        let analysis = analyze_samples(None, 16_000, 2, 16, &left, &right);
        let json = analysis.to_json();
        assert!(json.starts_with('{') && json.ends_with('}'));
        for field in [
            "\"duration_seconds\"",
            "\"rms_dbfs\"",
            "\"spectral_centroid_hz\"",
            "\"bands\"",
            "\"side_mid_db\":null",
        ] {
            assert!(json.contains(field), "missing {field} in {json}");
        }
    }
}
