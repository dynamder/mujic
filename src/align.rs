//! Locate an excerpt inside a longer recording using chroma cross-correlation.
//!
//! A candidate render and a reference recording are converted to normalized 12-bin
//! chroma frames. The candidate is slid over the reference across offsets and tempo
//! scale factors (reference seconds per candidate second); the best normalized
//! correlation identifies where the excerpt sits and how much slower/faster the
//! reference performance is.

use std::f64::consts::PI;

use anyhow::{anyhow, ensure, Result};
use rustfft::num_complex::Complex32;
use rustfft::FftPlanner;

use crate::audio::NativeAudio;

const MIN_CHROMA_HZ: f32 = 55.0;
const MAX_CHROMA_HZ: f32 = 2_000.0;
const FRAME_SECONDS: f64 = 0.1;

#[derive(Clone, Debug)]
pub struct Alignment {
    /// Start of the matching excerpt inside the reference, in seconds.
    pub offset_seconds: f64,
    /// Reference seconds per excerpt second (> 1 means the reference is slower).
    pub scale: f64,
    /// Mean chroma cosine similarity over active candidate frames (1.0 = identical).
    pub score: f32,
    /// Excerpt duration used for matching, in seconds.
    pub excerpt_seconds: f64,
    /// Length of the matched segment in the reference, in seconds.
    pub matched_reference_seconds: f64,
    pub reference_duration_seconds: f64,
}

struct ChromaFeatures {
    fps: f32,
    frames: Vec<[f32; 12]>,
}

fn extract_chroma(sample_rate: u32, audio: &NativeAudio) -> Result<ChromaFeatures> {
    ensure!(sample_rate > 0, "audio has a zero sample rate");
    let frames = audio.left.len().min(audio.right.len());
    if frames == 0 {
        return Err(anyhow!("audio contains no samples"));
    }
    let mono: Vec<f32> = audio.left[..frames]
        .iter()
        .zip(&audio.right[..frames])
        .map(|(l, r)| 0.5 * (l + r))
        .collect();

    // ~0.3 s window (next power of two) and a 0.1 s hop, independent of sample rate.
    let mut fft_len = 1024usize;
    while (fft_len as f64) < sample_rate as f64 * 0.30 {
        fft_len <<= 1;
    }
    let hop = ((sample_rate as f64 * FRAME_SECONDS).round() as usize).max(1);
    let window: Vec<f32> = (0..fft_len)
        .map(|index| 0.5 - 0.5 * (2.0 * PI * index as f64 / (fft_len - 1) as f64).cos() as f32)
        .collect();
    let mut planner = FftPlanner::<f32>::new();
    let fft = planner.plan_fft_forward(fft_len);

    let mut result = Vec::new();
    let mut start = 0usize;
    loop {
        let take = (mono.len() - start).min(fft_len);
        let energy: f32 = mono[start..start + take]
            .iter()
            .map(|sample| sample * sample)
            .sum::<f32>()
            / take as f32;
        let mut chroma = [0.0_f32; 12];
        if energy > 1e-10 {
            let mut buffer = vec![Complex32::new(0.0, 0.0); fft_len];
            for (index, slot) in buffer.iter_mut().enumerate().take(take) {
                *slot = Complex32::new(mono[start + index] * window[index], 0.0);
            }
            fft.process(&mut buffer);
            for (bin, value) in buffer.iter().enumerate().skip(1) {
                let frequency = bin as f32 * sample_rate as f32 / fft_len as f32;
                if !(MIN_CHROMA_HZ..=MAX_CHROMA_HZ).contains(&frequency) {
                    continue;
                }
                let midi = 69.0 + 12.0 * (frequency / 440.0).log2();
                let nearest = midi.round() as i32;
                if (midi - nearest as f32).abs() > 0.42 {
                    continue;
                }
                let pitch_class = nearest.rem_euclid(12) as usize;
                chroma[pitch_class] += value.norm() / frequency.sqrt();
            }
            let norm = chroma.iter().map(|value| value * value).sum::<f32>().sqrt();
            if norm > 0.0 {
                for value in &mut chroma {
                    *value /= norm;
                }
            }
        }
        result.push(chroma);
        if start + fft_len >= mono.len() {
            break;
        }
        start += hop;
    }

    Ok(ChromaFeatures {
        fps: sample_rate as f32 / hop as f32,
        frames: result,
    })
}

fn similarity(
    candidate: &[[f32; 12]],
    candidate_fps: f32,
    reference: &[[f32; 12]],
    reference_fps: f32,
    offset_seconds: f32,
    scale: f32,
) -> f32 {
    let candidate_duration = candidate.len() as f32 / candidate_fps;
    let step = 1.0 / candidate_fps;
    let mut sum = 0.0_f32;
    let mut count = 0usize;
    let mut t = 0.0_f32;
    while t < candidate_duration {
        let candidate_index = (t * candidate_fps).round() as usize;
        if candidate_index >= candidate.len() {
            break;
        }
        let candidate_frame = &candidate[candidate_index];
        let norm_squared: f32 = candidate_frame.iter().map(|value| value * value).sum();
        // Ignore silent frames in the candidate (rests, trailing tail).
        if norm_squared > 0.2 {
            let reference_time = offset_seconds + t * scale;
            let reference_index = (reference_time * reference_fps).round() as usize;
            if reference_index < reference.len() {
                let dot: f32 = candidate_frame
                    .iter()
                    .zip(&reference[reference_index])
                    .map(|(a, b)| a * b)
                    .sum();
                sum += dot;
                count += 1;
            }
        }
        t += step;
    }
    if count > 0 {
        sum / count as f32
    } else {
        0.0
    }
}

/// Find `excerpt` inside `reference`; optionally only use the first
/// `excerpt_seconds` seconds of the excerpt (for example its score span without tail).
pub fn align_audio(
    reference: &NativeAudio,
    excerpt: &NativeAudio,
    excerpt_seconds: Option<f64>,
) -> Result<Alignment> {
    ensure!(
        reference.sample_rate > 0 && excerpt.sample_rate > 0,
        "audio has a zero sample rate"
    );
    let reference_duration = reference.left.len() as f64 / reference.sample_rate as f64;
    let full_excerpt_duration = excerpt.left.len() as f64 / excerpt.sample_rate as f64;
    let excerpt_duration = match excerpt_seconds {
        Some(seconds) => {
            ensure!(
                seconds.is_finite() && seconds > 0.0 && seconds <= full_excerpt_duration + 0.01,
                "excerpt duration {seconds} is outside 0..={full_excerpt_duration:.3}s"
            );
            seconds.min(full_excerpt_duration)
        }
        None => full_excerpt_duration,
    };
    if excerpt_duration <= 0.0 {
        return Err(anyhow!("excerpt contains no audio"));
    }

    let reference_features = extract_chroma(reference.sample_rate, reference)?;
    let mut excerpt_audio = excerpt.clone();
    let max_frames = ((excerpt_duration * excerpt.sample_rate as f64).round() as usize)
        .min(excerpt_audio.left.len());
    excerpt_audio.left.truncate(max_frames);
    excerpt_audio.right.truncate(max_frames);
    let excerpt_features = extract_chroma(excerpt.sample_rate, &excerpt_audio)?;

    // Coarse search at half frame rate.
    let reference_coarse: Vec<[f32; 12]> = reference_features
        .frames
        .iter()
        .step_by(2)
        .cloned()
        .collect();
    let excerpt_coarse: Vec<[f32; 12]> =
        excerpt_features.frames.iter().step_by(2).cloned().collect();
    let reference_fps_coarse = reference_features.fps / 2.0;
    let excerpt_fps_coarse = excerpt_features.fps / 2.0;
    let excerpt_duration_coarse = excerpt_coarse.len() as f32 / excerpt_fps_coarse;
    let reference_duration_coarse = reference_coarse.len() as f32 / reference_fps_coarse;

    let mut best = (f32::NEG_INFINITY, 0.0_f32, 1.0_f32);
    let mut scale = 0.50_f32;
    while scale <= 1.80 {
        let mut offset = 0.0_f32;
        while offset + excerpt_duration_coarse * scale <= reference_duration_coarse + 0.05 {
            let score = similarity(
                &excerpt_coarse,
                excerpt_fps_coarse,
                &reference_coarse,
                reference_fps_coarse,
                offset,
                scale,
            );
            if score > best.0 {
                best = (score, offset, scale);
            }
            offset += 0.1;
        }
        scale += 0.02;
    }
    if !best.0.is_finite() {
        return Err(anyhow!(
            "reference is too short to contain the excerpt at any searched tempo scale"
        ));
    }

    // Fine search with full-rate features around the coarse winner.
    let mut fine = best;
    for scale_step in -15..=15 {
        let candidate_scale = best.2 + scale_step as f32 * 0.002;
        if candidate_scale < 0.3 {
            continue;
        }
        for offset_step in -20..=20 {
            let candidate_offset = best.1 + offset_step as f32 * 0.01;
            if candidate_offset < 0.0 {
                continue;
            }
            let score = similarity(
                &excerpt_features.frames,
                excerpt_features.fps,
                &reference_features.frames,
                reference_features.fps,
                candidate_offset,
                candidate_scale,
            );
            if score > fine.0 {
                fine = (score, candidate_offset, candidate_scale);
            }
        }
    }

    Ok(Alignment {
        offset_seconds: fine.1 as f64,
        scale: fine.2 as f64,
        score: fine.0,
        excerpt_seconds: excerpt_duration,
        matched_reference_seconds: excerpt_duration * fine.2 as f64,
        reference_duration_seconds: reference_duration,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::TAU;

    fn tone_sequence(sample_rate: u32, offset_seconds: f64, note_seconds: f64) -> NativeAudio {
        // Short melodic sequence long enough for chroma frames.
        let notes = [
            261.63_f64, 329.63, 392.0, 440.0, 493.88, 523.25, 587.33, 659.25,
        ];
        let total = offset_seconds + note_seconds * notes.len() as f64 + 0.2;
        let frames = (total * sample_rate as f64) as usize;
        let mut left = vec![0.0_f32; frames];
        for (index, sample) in left.iter_mut().enumerate() {
            let time = index as f64 / sample_rate as f64;
            if time < offset_seconds {
                continue;
            }
            let note_index = ((time - offset_seconds) / note_seconds).floor() as usize;
            if note_index < notes.len() {
                let local = time - offset_seconds - note_index as f64 * note_seconds;
                *sample = (local * notes[note_index] * TAU).sin() as f32 * 0.2;
            }
        }
        NativeAudio {
            sample_rate,
            source_channels: 2,
            source_bits: 16,
            right: left.clone(),
            left,
        }
    }

    #[test]
    fn finds_offset_and_slower_tempo_in_reference() {
        let sample_rate = 16_000;
        let excerpt = tone_sequence(sample_rate, 0.0, 0.4);
        let reference = tone_sequence(sample_rate, 1.0, 0.6); // offset 1 s, scale 1.5
        let alignment = align_audio(&reference, &excerpt, None).unwrap();
        assert!(
            (alignment.offset_seconds - 1.0).abs() < 0.3,
            "offset {}",
            alignment.offset_seconds
        );
        assert!(
            (alignment.scale - 1.5).abs() < 0.08,
            "scale {}",
            alignment.scale
        );
        assert!(alignment.score > 0.5, "score {}", alignment.score);
    }
}
