//! 单一物理输出线程：统一状态、原生触觉、音频与序号。
use crate::{
    audio::{self, OpusEncoder, HAPTICS_BYTES, OPUS_BYTES},
    config::Config,
    hid::HidDevice,
    opus::LibOpusEncoder,
    output::valid0::{ALLOW_HEADPHONE_VOLUME, ALLOW_SPEAKER_VOLUME},
};
use std::{
    collections::VecDeque,
    sync::{
        atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering},
        Arc, Mutex, OnceLock,
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

struct Queue {
    generation: u64,
    samples: VecDeque<i16>,
    sustained_excess_reads: u16,
    #[cfg(feature = "hid-drop-experiment")]
    arrivals: VecDeque<(Instant, usize)>,
}
impl Queue {
    fn discard(&mut self, count: usize) {
        self.samples.drain(..count);
        #[cfg(feature = "hid-drop-experiment")]
        {
            let mut remaining = count;
            while remaining > 0 {
                let (_, length) = self
                    .arrivals
                    .front_mut()
                    .expect("queued samples have an arrival timestamp");
                if remaining < *length {
                    *length -= remaining;
                    break;
                }
                remaining -= *length;
                self.arrivals.pop_front();
            }
        }
    }
    fn clear(&mut self) {
        self.samples.clear();
        self.sustained_excess_reads = 0;
        #[cfg(feature = "hid-drop-experiment")]
        self.arrivals.clear();
    }
}
pub struct PcmBuffer {
    inner: Mutex<Queue>,
    channels: usize,
    limit: usize,
    last_push_gen: AtomicU64,
    pub contention_drops: AtomicU64,
    pub overflow_drops: AtomicU64,
    pub overflow_frames: AtomicU64,
    pub trimmed_frames: AtomicU64,
    pub max_queued_frames: AtomicU64,
}
impl PcmBuffer {
    fn new(blocks: usize, channels: usize) -> Self {
        // Allow 12 blocks (6,144 frames, 128 ms) for USB bursts around the
        // eight warmup ticks. Playback still starts with one available block.
        let limit = blocks.clamp(12, 128) * audio::FRAMES_PER_BLOCK * channels;
        Self {
            inner: Mutex::new(Queue {
                generation: 0,
                samples: VecDeque::with_capacity(limit),
                sustained_excess_reads: 0,
                #[cfg(feature = "hid-drop-experiment")]
                arrivals: VecDeque::new(),
            }),
            channels,
            limit,
            last_push_gen: AtomicU64::new(u64::MAX),
            contention_drops: AtomicU64::new(0),
            overflow_drops: AtomicU64::new(0),
            overflow_frames: AtomicU64::new(0),
            trimmed_frames: AtomicU64::new(0),
            max_queued_frames: AtomicU64::new(0),
        }
    }
    fn has_data_for_generation(&self, generation: u64) -> bool {
        self.last_push_gen.load(Ordering::Acquire) == generation
    }
    pub fn push_bytes(&self, bytes: &[u8], generation: u64) {
        if bytes.is_empty() || bytes.len() % (self.channels * 2) != 0 {
            return;
        }
        let Ok(mut q) = self.inner.lock() else {
            return;
        };
        if generation < q.generation {
            return;
        }
        if generation != q.generation {
            q.clear();
            q.generation = generation;
        }
        self.last_push_gen.store(generation, Ordering::Release);
        let count = bytes.len() / 2;
        let skip = count.saturating_sub(self.limit);
        let excess = (q.samples.len() + count - skip).saturating_sub(self.limit);
        if excess > 0 {
            q.discard(excess);
        }
        if excess > 0 || skip > 0 {
            self.overflow_drops.fetch_add(1, Ordering::Relaxed);
            self.overflow_frames
                .fetch_add(((excess + skip) / self.channels) as u64, Ordering::Relaxed);
        }
        #[cfg(feature = "hid-drop-experiment")]
        q.arrivals.push_back((Instant::now(), count - skip));
        q.samples.extend(
            bytes[skip * 2..]
                .chunks_exact(2)
                .map(|b| i16::from_le_bytes([b[0], b[1]])),
        );
    }
    #[cfg(feature = "hid-drop-experiment")]
    fn drop_expired(&self, generation: u64, now: Instant, missed_blocks: usize) -> usize {
        let Ok(mut queue) = self.inner.lock() else {
            return 0;
        };
        if queue.generation != generation {
            return 0;
        }
        let budget = missed_blocks.saturating_mul(audio::FRAMES_PER_BLOCK * self.channels);
        let mut drop = 0;
        for (arrival, samples) in &queue.arrivals {
            if now.saturating_duration_since(*arrival) < OUTPUT_PERIOD || drop == budget {
                break;
            }
            drop += (*samples).min(budget - drop);
        }
        queue.discard(drop);
        drop / self.channels
    }
    #[cfg(test)]
    pub(crate) fn take(&self, generation: u64) -> Option<Vec<i16>> {
        let mut block = vec![0; audio::FRAMES_PER_BLOCK * self.channels];
        self.read_into(generation, &mut block).then_some(block)
    }
    fn leading_silent_frames(samples: &VecDeque<i16>, channels: usize, max_frames: usize) -> usize {
        let mut silent = 0usize;
        while silent < max_frames {
            let base = silent * channels;
            let mut all_zero = true;
            for ch in 0..channels {
                if samples[base + ch] != 0 {
                    all_zero = false;
                    break;
                }
            }
            if !all_zero {
                break;
            }
            silent += 1;
        }
        silent
    }

    fn frames_for_trim(&self, q: &mut Queue, generation: u64) -> usize {
        if generation > q.generation {
            q.clear();
            q.generation = generation;
        }
        if q.generation != generation {
            return 0;
        }
        let frames = q.samples.len() / self.channels;
        if frames > 0 {
            self.max_queued_frames
                .fetch_max(frames as u64, Ordering::Relaxed);
        }
        frames
    }

    fn discard_trimmed(&self, q: &mut Queue, frames: usize) {
        if frames > 0 {
            q.discard(frames * self.channels);
            self.trimmed_frames
                .fetch_add(frames as u64, Ordering::Relaxed);
        }
    }

    // When trimming both queues, frames and silence_limit are bounded by the peer.
    fn trim_backlog(
        &self,
        q: &mut Queue,
        frames: usize,
        block: usize,
        silence_limit: usize,
    ) -> usize {
        let mut trim = Self::leading_silent_frames(&q.samples, self.channels, silence_limit);
        // Drop one extra block after 32 ticks with at least three blocks queued.
        if frames - trim >= 3 * block {
            q.sustained_excess_reads += 1;
            if q.sustained_excess_reads == 32 {
                trim += block;
                q.sustained_excess_reads = 0;
            }
        } else {
            q.sustained_excess_reads = 0;
        }
        self.discard_trimmed(q, trim);
        trim
    }

    /// 跨扬声器与触觉双队列协同裁剪陈旧积压，确保两路帧位置始终对齐，
    /// 避免触觉独自跳过前导静音而抢跑于扬声器音频之前。
    ///
    /// 前导静音裁剪仅在 `trim_leading_silence == true`（预热刚结束时一次性执行）生效，
    /// 稳态连续流期间完整保留节拍间的静音时序，避免排空队列诱发欠载与节拍漂移。
    fn trim_coordinated(
        pcm: &PcmBuffer,
        haptics: &PcmBuffer,
        generation: u64,
        block_frames: usize,
        expect_pcm: bool,
        expect_haptics: bool,
        trim_leading_silence: bool,
    ) {
        let Ok(mut qp) = pcm.inner.lock() else { return };
        let pcm_frames = pcm.frames_for_trim(&mut qp, generation);
        let silence_limit = |frames: usize| {
            if trim_leading_silence {
                frames.saturating_sub(block_frames)
            } else {
                0
            }
        };
        if !expect_haptics && !haptics.has_data_for_generation(generation) {
            pcm.trim_backlog(&mut qp, pcm_frames, block_frames, silence_limit(pcm_frames));
            return;
        }

        let Ok(mut qh) = haptics.inner.lock() else {
            return;
        };
        let hap_frames = haptics.frames_for_trim(&mut qh, generation);
        if pcm_frames >= block_frames && hap_frames >= block_frames {
            qh.sustained_excess_reads = 0;
            let common_frames = pcm_frames.min(hap_frames);
            let common_limit = Self::leading_silent_frames(
                &qh.samples,
                haptics.channels,
                silence_limit(common_frames),
            );
            let trim = pcm.trim_backlog(&mut qp, common_frames, block_frames, common_limit);
            haptics.discard_trimmed(&mut qh, trim);
        } else if hap_frames == 0 && !expect_haptics {
            qh.sustained_excess_reads = 0;
            pcm.trim_backlog(&mut qp, pcm_frames, block_frames, silence_limit(pcm_frames));
        } else if pcm_frames == 0 && !expect_pcm {
            qp.sustained_excess_reads = 0;
            haptics.trim_backlog(&mut qh, hap_frames, block_frames, silence_limit(hap_frames));
        } else {
            qp.sustained_excess_reads = 0;
            qh.sustained_excess_reads = 0;
        }
    }

    fn read_into(&self, generation: u64, block: &mut [i16]) -> bool {
        let Ok(mut q) = self.inner.lock() else {
            return false;
        };
        if generation != q.generation {
            if generation > q.generation {
                q.clear();
                q.generation = generation;
            }
            return false;
        }
        let n = block.len();
        if q.samples.len() < n {
            return false;
        }
        let (first, second) = q.samples.as_slices();
        let split = first.len().min(n);
        block[..split].copy_from_slice(&first[..split]);
        block[split..].copy_from_slice(&second[..n - split]);
        q.discard(n);
        true
    }
}

#[derive(Default)]
pub struct AudioStats {
    pub light_requests: AtomicU64,
    pub last_light_request: AtomicU64,
    pub light_writes: AtomicU64,
    pub received_output: AtomicU64,
    pub rumble_updates: AtomicU64,
    pub haptics_nonzero: AtomicU64,
    pub pcm_callbacks: AtomicU64,
    pub pcm_rejected: AtomicU64,
    pub pcm_max_bytes: AtomicU64,
    pub pcm_nonzero: AtomicU64,
    pub last_output: AtomicU64,
    pub merged_audio_meta: std::sync::atomic::AtomicU32,
    pub blocks: AtomicU64,
    pub output_frames: AtomicU64,
    pub write_fail: AtomicU64,
    pub encode_fail: AtomicU64,
    pub underruns: AtomicU64,
    pub wake_max_us: AtomicU64,
    pub encode_max_us: AtomicU64,
    pub write_max_us: AtomicU64,
    pub slow_control_writes: AtomicU64,
    pub slow_audio_writes: AtomicU64,
    #[cfg(feature = "hid-drop-experiment")]
    pub expired_reports: AtomicU64,
    #[cfg(feature = "hid-drop-experiment")]
    pub skipped_pcm_frames: AtomicU64,
    #[cfg(feature = "hid-drop-experiment")]
    pub skipped_haptic_frames: AtomicU64,
    #[cfg(feature = "idle-feedback-experiment")]
    pub idle_reports_elided: AtomicU64,
    #[cfg(feature = "idle-feedback-experiment")]
    pub idle_data_resumes: AtomicU64,
    #[cfg(feature = "paired-feedback-experiment")]
    pub paired_reports: AtomicU64,
    #[cfg(feature = "paired-feedback-experiment")]
    pub completed_sweeps: AtomicU64,
    #[cfg(feature = "paired-feedback-experiment")]
    pub last_sweep_pairs: AtomicU64,
    pub mmcss_active: AtomicBool,
    pub resets: AtomicU64,
    pub last_write_id: AtomicU8,
    pub ready: AtomicBool,
    pub failed: AtomicBool,
}
#[derive(Clone, Copy)]
#[repr(u8)]
pub enum FeedbackTest {
    NativeHaptics = 1,
    ClassicRumble = 2,
}

#[cfg(feature = "feedback-timing-trace")]
#[derive(Debug, Default)]
pub struct SweepTrace {
    pub number: u64,
    pub attempts: u32,
    pub paired: u32,
    pub failed: u32,
    pub write_over_budget: u32,
    pub gap_over_budget: u32,
    pub max_write_us: u64,
    pub max_write_report: u32,
    pub max_write_id: u8,
    pub max_gap_us: u64,
    pub max_gap_late_us: u64,
    pub max_gap_expected_us: u64,
    pub max_gap_after_report: u32,
    intentionally_skipped: u32,
    previous_write: Option<Instant>,
}

#[cfg(feature = "feedback-timing-trace")]
impl SweepTrace {
    fn observe(&mut self, report: u8, started: Instant, elapsed: Duration, ok: bool) {
        let budget = OUTPUT_PERIOD * if report == 0x39 { 2 } else { 1 };
        if let Some(previous) = self.previous_write.replace(started) {
            let gap = started.duration_since(previous);
            let expected = OUTPUT_PERIOD * (1 + self.intentionally_skipped);
            let late = gap.saturating_sub(expected);
            self.max_gap_us = self.max_gap_us.max(gap.as_micros() as u64);
            // Ignore normal scheduler jitter when counting audible-size gaps.
            self.gap_over_budget += u32::from(late > Duration::from_millis(1));
            if late.as_micros() as u64 > self.max_gap_late_us {
                self.max_gap_late_us = late.as_micros() as u64;
                self.max_gap_expected_us = expected.as_micros() as u64;
                self.max_gap_after_report = self.attempts;
            }
        }
        self.intentionally_skipped = 0;
        self.attempts += 1;
        self.paired += u32::from(report == 0x39 && ok);
        self.failed += u32::from(!ok);
        self.write_over_budget += u32::from(elapsed > budget);
        let write = elapsed.as_micros() as u64;
        if write > self.max_write_us {
            self.max_write_us = write;
            self.max_write_report = self.attempts;
            self.max_write_id = report;
        }
    }
}

pub struct AudioSession {
    #[cfg(feature = "paired-feedback-experiment")]
    pub paired_device_buffer: OnceLock<Arc<AtomicU8>>,
    #[cfg(feature = "feedback-timing-trace")]
    pub sweep_trace: Mutex<Option<SweepTrace>>,
    #[cfg(test)]
    bench_warmup: AtomicU8,
    #[cfg(test)]
    bench_wakes: OnceLock<Mutex<Vec<u32>>>,
    pub monitor: OnceLock<Arc<crate::monitor::Monitor>>,
    pub forward_pcm: AtomicBool,
    pub pcm: PcmBuffer,
    pub haptics: PcmBuffer,
    pub generation: AtomicU64,
    output: Mutex<[u8; 47]>,
    revision: AtomicU64,
    light_reset: AtomicBool,
    feedback_test: AtomicU8,
    speaker_test_until: Mutex<Option<Instant>>,
    pub headset: AtomicBool,
    pub vibration_v2: AtomicBool,
    pub stats: Arc<AudioStats>,
}
impl AudioSession {
    pub fn set_speaker_test(&self, active: bool) {
        if let Ok(mut deadline) = self.speaker_test_until.lock() {
            *deadline = active.then(|| Instant::now() + Duration::from_secs(3));
        }
    }

    fn speaker_test_active(&self) -> bool {
        self.speaker_test_until
            .lock()
            .is_ok_and(|deadline| deadline.is_some_and(|end| Instant::now() < end))
    }

    pub fn new(blocks: usize) -> Arc<Self> {
        Arc::new(Self {
            #[cfg(test)]
            bench_warmup: AtomicU8::new(8),
            #[cfg(test)]
            bench_wakes: OnceLock::new(),
            monitor: OnceLock::new(),
            #[cfg(feature = "paired-feedback-experiment")]
            paired_device_buffer: OnceLock::new(),
            #[cfg(feature = "feedback-timing-trace")]
            sweep_trace: Mutex::new(None),
            forward_pcm: AtomicBool::new(true),
            pcm: PcmBuffer::new(blocks, 4),
            haptics: PcmBuffer::new(blocks, 2),
            generation: AtomicU64::new(0),
            output: Mutex::new([0; 47]),
            revision: AtomicU64::new(0),
            light_reset: AtomicBool::new(false),
            feedback_test: AtomicU8::new(0),
            speaker_test_until: Mutex::new(None),
            headset: AtomicBool::new(false),
            vibration_v2: AtomicBool::new(false),
            stats: Arc::new(AudioStats::default()),
        })
    }
    pub fn feedback_test_options(&self) -> (bool, bool) {
        let idle = self.feedback_test.load(Ordering::Acquire) == 0
            && !self.stats.failed.load(Ordering::Acquire);
        (idle && self.stats.ready.load(Ordering::Acquire), idle)
    }
    pub fn request_feedback_test(&self, test: FeedbackTest) {
        let (native, classic) = self.feedback_test_options();
        if match test {
            FeedbackTest::NativeHaptics => native,
            FeedbackTest::ClassicRumble => classic,
        } {
            let _ = self.feedback_test.compare_exchange(
                0,
                test as u8,
                Ordering::AcqRel,
                Ordering::Relaxed,
            );
        }
    }
    pub fn update_output(&self, p: [u8; 47]) {
        self.stats.received_output.fetch_add(1, Ordering::Relaxed);
        self.stats.last_output.store(
            u64::from_le_bytes(p[..8].try_into().unwrap()),
            Ordering::Relaxed,
        );
        if (p[0] & 1 != 0 || p[38] & 4 != 0) && (p[2] != 0 || p[3] != 0) {
            self.stats.rumble_updates.fetch_add(1, Ordering::Relaxed);
        }
        // The writer only waits for the state copy, never a Bluetooth write.
        // A stop report may arrive only once, so it must survive contention.
        if let Ok(mut s) = self.output.lock() {
            use crate::output::valid1::{ALLOW_LED_COLOR, RESET_LIGHTS};

            let before = *s;
            if p[1] & 12 != 0 || p[38] & 3 != 0 {
                self.stats.last_light_request.store(
                    u64::from_le_bytes([p[1], p[38], p[41], p[42], p[44], p[45], p[46], 0]),
                    Ordering::Relaxed,
                );
                self.stats.light_requests.fetch_add(1, Ordering::Release);
            }
            if p[1] & RESET_LIGHTS != 0 && p[1] & ALLOW_LED_COLOR == 0 {
                // A reset without replacement RGB extinguishes the lightbar.
                s[1] |= ALLOW_LED_COLOR;
                s[44..47].fill(0);
            }
            if p[1] & RESET_LIGHTS != 0 || p[38] & 2 != 0 {
                self.light_reset.store(true, Ordering::Release);
            }
            merge_output(&mut s, &p);
            self.stats
                .merged_audio_meta
                .store(u32::from_le_bytes([s[0], s[5], s[7], 0]), Ordering::Relaxed);
            if self.revision.load(Ordering::Relaxed) == 0 || !same_effective_state(&before, &s) {
                self.revision.fetch_add(1, Ordering::Release);
            }
        }
    }
    pub fn reset(&self) {
        self.generation.fetch_add(1, Ordering::AcqRel);
        self.stats.resets.fetch_add(1, Ordering::Relaxed);
    }
}

// HostTimestamp is metadata and does not change controller feedback.
fn same_effective_state(a: &[u8; 47], b: &[u8; 47]) -> bool {
    a[..32] == b[..32] && a[36..] == b[36..]
}

// Lightbar reports are sent separately before control-only output, so ignore
// HostTimestamp and lightbar payload bytes when comparing non-light control state.
fn same_control_state(a: &[u8; 47], b: &[u8; 47]) -> bool {
    a[..32] == b[..32] && a[36..41] == b[36..41] && a[43] == b[43]
}

/// LED 等局部更新不能清除之前有效的扳机、音量与路由。
pub fn merge_output(old: &mut [u8; 47], new: &[u8; 47]) {
    old[0] |= new[0] & !3;
    if new[0] & 1 != 0 || new[38] & 4 != 0 {
        old[0] = (old[0] & !3) | (new[0] & 3);
        old[2..4].copy_from_slice(&new[2..4]);
        old[38] = (old[38] & !4) | (new[38] & 4);
    } else if new[0] & 2 != 0 || *new == [0; 47] {
        // SDL sends an all-zero payload when rumble ends. Keep the previous
        // selector so the physical controller accepts the zero motor values.
        old[0] |= new[0] & 2;
        old[2..4].fill(0);
    }
    old[1] |= new[1] & !8; // reset-lights 不在每个音频 tick 重复。
    old[38] |= new[38];
    for (flag, start, end) in [
        (4, 4, 5),
        (5, 5, 6),
        (6, 6, 7),
        (7, 7, 8),
        (2, 10, 21),
        (3, 21, 32),
    ] {
        if new[0] & (1 << flag) != 0 {
            old[start..end].copy_from_slice(&new[start..end]);
        }
    }
    for (flag, start, end) in [
        (0, 8, 9),
        (1, 9, 10),
        (4, 43, 44),
        (5, 39, 40),
        (6, 36, 37),
        (7, 37, 38),
        (2, 44, 47),
    ] {
        if new[1] & (1 << flag) != 0 {
            old[start..end].copy_from_slice(&new[start..end]);
        }
    }
    if new[38] & 1 != 0 {
        old[42] = new[42];
    }
    if new[38] & 2 != 0 {
        old[41] = new[41];
    }
    old[32..36].copy_from_slice(&new[32..36]);
}
pub fn audio_state(game: &[u8; 47], cfg: &Config, headset: bool) -> ([u8; 47], u8) {
    let mut s = *game;
    if cfg.headphone_volume_override {
        s[4] = cfg.headphone_override_volume;
    } else if game[0] & ALLOW_HEADPHONE_VOLUME == 0 {
        s[4] = cfg.headphone_fallback_volume;
    }
    let path = match cfg.audio_route {
        1 => 0x30,
        2 => 0,
        _ if game[0] & 0x80 != 0 => game[7] & 0x30,
        _ if headset => 0,
        _ => 0x30,
    };
    let speaker_volume = if game[0] & ALLOW_SPEAKER_VOLUME == 0
        || (path == 0x30 && cfg.override_game_speaker_volume)
    {
        255
    } else {
        game[5]
    };
    let speaker_percent = u16::from(cfg.speaker_volume_percent.min(100));
    s[5] = ((u16::from(speaker_volume) * speaker_percent + 50) / 100) as u8;
    s[7] = (s[7] & !0x30) | path;
    s[0] |= 0xB0;
    for value in &mut s[2..4] {
        *value = (*value as f32 * cfg.rumble_gain as f32 / 10.0).min(255.0) as u8;
    }
    (
        s,
        if path == 0x30 {
            audio::route::SPEAKER
        } else {
            audio::route::HEADSET
        },
    )
}
fn encode_block(
    encoder: &mut impl OpusEncoder,
    block: &[i16],
    route: u8,
) -> Option<[u8; OPUS_BYTES]> {
    encode_observed(encoder, block, route, 1.0, |_| {})
}
fn encode_observed(
    encoder: &mut impl OpusEncoder,
    block: &[i16],
    route: u8,
    speaker_gain: f32,
    mut observe: impl FnMut(&[i16]),
) -> Option<[u8; OPUS_BYTES]> {
    let frames = block.len() / 4;
    if frames == 0 {
        return None;
    }
    let mut pcm = [0i16; audio::OPUS_FRAMES * 2];
    let step = frames as f32 / audio::OPUS_FRAMES as f32;
    let gain = if route == audio::route::SPEAKER {
        speaker_gain
    } else {
        1.0
    };
    let sample = |frame: usize, channel: usize| {
        let pair = &block[frame * 4..frame * 4 + 2];
        if route == audio::route::SPEAKER {
            ((pair[0] as i32 + pair[1] as i32) / 2) as f32
        } else {
            pair[channel] as f32
        }
    };
    for (i, pair) in pcm.chunks_exact_mut(2).enumerate() {
        let position = i as f32 * step;
        let index = position as usize;
        let next = (index + 1).min(frames - 1);
        let fraction = position - index as f32;
        for (channel, out) in pair.iter_mut().enumerate() {
            let interpolated =
                sample(index, channel) * (1.0 - fraction) + sample(next, channel) * fraction;
            *out = (interpolated * gain) as i16;
        }
    }
    let mut packet = [0; OPUS_BYTES];
    // 不给短 Opus 包补零；短于 200B 的 CBR 包代表配置或编码错误。
    if encoder.encode(&pcm, &mut packet) == OPUS_BYTES {
        observe(&pcm);
        Some(packet)
    } else {
        None
    }
}

/// 音频打开后保持固定节拍：欠载发静音，同时继续发送灯光和扳机状态。
trait OutputSink: Send + Sync + 'static {
    fn write(&self, data: &[u8]) -> bool;
    #[cfg(feature = "hid-drop-experiment")]
    fn write_realtime(&self, data: &[u8]) -> std::io::Result<()> {
        if self.write(data) {
            Ok(())
        } else {
            Err(std::io::Error::other("output write failed"))
        }
    }
}
impl OutputSink for HidDevice {
    fn write(&self, data: &[u8]) -> bool {
        HidDevice::write(self, data)
    }
    #[cfg(feature = "hid-drop-experiment")]
    fn write_realtime(&self, data: &[u8]) -> std::io::Result<()> {
        self.write_result(data, 15)
    }
}

const OUTPUT_PERIOD: Duration = Duration::from_nanos(10_666_667); // 512 frames at 48 kHz
#[cfg(feature = "idle-feedback-experiment")]
const IDLE_REPORT_TICKS: u8 = 4;

#[cfg(feature = "idle-feedback-experiment")]
#[derive(Default)]
struct IdleFeedback {
    last_state: Option<[u8; 47]>,
    quiet_ticks: u8,
    ticks_since_write: u8,
    throttled: bool,
}

#[cfg(feature = "idle-feedback-experiment")]
impl IdleFeedback {
    fn should_send(&mut self, state: &[u8; 47], quiet: bool) -> bool {
        self.ticks_since_write = self.ticks_since_write.saturating_add(1);
        if !quiet
            || self
                .last_state
                .as_ref()
                .is_none_or(|s| !same_effective_state(s, state))
        {
            self.quiet_ticks = 0;
            return true;
        }
        self.quiet_ticks = self.quiet_ticks.saturating_add(1);
        let send =
            self.quiet_ticks < IDLE_REPORT_TICKS || self.ticks_since_write >= IDLE_REPORT_TICKS;
        self.throttled |= !send;
        send
    }

    fn sent(&mut self, state: [u8; 47], has_data: bool) -> bool {
        self.last_state = Some(state);
        self.ticks_since_write = 0;
        has_data && std::mem::take(&mut self.throttled)
    }
}

#[cfg(feature = "paired-feedback-experiment")]
struct PairedFrame {
    opus: [u8; OPUS_BYTES],
    haptics: [u8; HAPTICS_BYTES],
    front: [i16; audio::OPUS_FRAMES * 2],
    has_speaker: bool,
    has_haptics: bool,
}

const FEEDBACK_TEST_DURATION: Duration = Duration::from_secs(1);
const HAPTICS_TEST_FRAMES: usize = audio::SAMPLE_RATE as usize / audio::HAPTICS_DECIMATION;

fn haptics_test_sweep(first_frame: usize) -> [u8; HAPTICS_BYTES] {
    let mut block = [0; HAPTICS_BYTES];
    for (offset, stereo) in block.chunks_exact_mut(2).enumerate() {
        let frame = first_frame + offset;
        if frame >= HAPTICS_TEST_FRAMES {
            break;
        }
        let t = frame as f64 / HAPTICS_TEST_FRAMES as f64;
        // Linear 50–250 Hz sweep with a 20 ms fade at each end.
        let phase = std::f64::consts::TAU * (50.0 * t + 100.0 * t * t);
        let fade = (t.min(1.0 - t) / 0.02).min(1.0);
        stereo.fill((64.0 * fade * phase.sin()).round() as i8 as u8);
    }
    block
}

fn write_hid_state(sink: &impl OutputSink, state: &[u8; 47], seq: u8) -> bool {
    let mut usb = [0; 48];
    usb[0] = crate::output::USB_REPORT_ID;
    usb[1..].copy_from_slice(state);
    crate::output::usb_to_bluetooth(&usb, seq).is_some_and(|report| sink.write(&report))
}

pub fn spawn(
    session: Arc<AudioSession>,
    physical: Arc<HidDevice>,
    running: Arc<AtomicBool>,
    cfg: Config,
) -> std::io::Result<JoinHandle<()>> {
    session.light_reset.store(true, Ordering::Release);
    spawn_with_sink(session, physical, running, cfg)
}
#[cfg(windows)]
#[link(name = "avrt")]
extern "system" {
    fn AvSetMmThreadCharacteristicsW(task: *const u16, index: *mut u32) -> *mut std::ffi::c_void;
    fn AvRevertMmThreadCharacteristics(handle: *mut std::ffi::c_void) -> i32;
}
#[cfg(windows)]
struct AudioPriority(std::ptr::NonNull<std::ffi::c_void>);
#[cfg(windows)]
impl AudioPriority {
    fn register() -> Option<Self> {
        let task = [65, 117, 100, 105, 111, 0]; // L"Audio"
        let mut index = 0;
        std::ptr::NonNull::new(unsafe { AvSetMmThreadCharacteristicsW(task.as_ptr(), &mut index) })
            .map(Self)
    }
}
#[cfg(windows)]
impl Drop for AudioPriority {
    fn drop(&mut self) {
        unsafe {
            AvRevertMmThreadCharacteristics(self.0.as_ptr());
        }
    }
}
struct TimedSink<S> {
    sink: Arc<S>,
    stats: Arc<AudioStats>,
}
impl<S: OutputSink> OutputSink for TimedSink<S> {
    fn write(&self, report: &[u8]) -> bool {
        let start = Instant::now();
        let ok = self.sink.write(report);
        self.record_write(report, start.elapsed());
        ok
    }
}
impl<S: OutputSink> TimedSink<S> {
    #[cfg(feature = "hid-drop-experiment")]
    fn write_realtime(&self, report: &[u8]) -> std::io::Result<()> {
        let start = Instant::now();
        let result = self.sink.write_realtime(report);
        self.record_write(report, start.elapsed());
        result
    }
    fn record_write(&self, report: &[u8], elapsed: Duration) {
        if let Some(&id) = report.first() {
            self.stats.last_write_id.store(id, Ordering::Relaxed);
        }
        self.stats
            .write_max_us
            .fetch_max(elapsed.as_micros() as u64, Ordering::Relaxed);
        if elapsed >= OUTPUT_PERIOD {
            let audio_report = report.first() == Some(&audio::REPORT_ID_COMBINED)
                || (cfg!(feature = "paired-feedback-experiment") && report.first() == Some(&0x39));
            let counter = if audio_report {
                &self.stats.slow_audio_writes
            } else {
                &self.stats.slow_control_writes
            };
            counter.fetch_add(1, Ordering::Relaxed);
        }
    }
}
/// 输出节拍：在固定周期上递增基准并睡眠到点；若已超期（唤醒迟到），
/// 直接把基准拉回到现在，避免后续每一拍都去追赶积压。
fn advance_output_tick(tick: &mut Instant, period: Duration) {
    *tick += period;
    let now = Instant::now();
    if *tick > now {
        std::thread::sleep(*tick - now);
    } else {
        *tick = now;
    }
}

fn spawn_with_sink<S: OutputSink>(
    session: Arc<AudioSession>,
    physical: Arc<S>,
    running: Arc<AtomicBool>,
    cfg: Config,
) -> std::io::Result<JoinHandle<()>> {
    std::thread::Builder::new()
        .name("opends-output".into())
        .spawn(move || {
            let stats = session.stats.clone();
            #[cfg(windows)]
            let _priority = cfg
                .multimedia_priority
                .then(AudioPriority::register)
                .flatten();
            #[cfg(windows)]
            stats
                .mmcss_active
                .store(_priority.is_some(), Ordering::Relaxed);
            let physical = TimedSink {
                sink: physical,
                stats: stats.clone(),
            };
            let mut encoder = LibOpusEncoder::with_complexity(cfg.opus_complexity);
            if encoder.is_none()
                && (cfg.audio_enabled || cfg.haptics_enabled || cfg.microphone_enabled)
            {
                stats.encode_fail.fetch_add(1, Ordering::Relaxed);
            }
            let period = OUTPUT_PERIOD;
            let speaker_gain = f32::from(cfg.speaker_volume_percent.max(100)) / 100.0;
            let mut tick = Instant::now();
            let (mut seq, mut counter) = (1u8, 0u8);
            let (mut primed, mut needs_prime) = (false, true);
            let mut leave_audio = false;
            let mut warmup = 0u8;
            let (mut generation, mut revision) = (0, 0);
            let mut sent_control_state: Option<[u8; 47]> = None;
            let mut control_ticks_since_write: u8 = 0;
            let mut game = [0u8; 47];
            let mut failures = 0;
            let mut pcm_block = [0; audio::FRAMES_PER_BLOCK * 4];
            let mut haptic_block = [0; audio::FRAMES_PER_BLOCK * 2];
            let mut pending_pcm = false;
            let mut pending_haptics = false;
            let mut warmup_just_ended = false;
            let mut stream_active = false;
            let mut gap_ticks = 0u8;
            let mut light_reset = false;
            let mut last_light = None;
            let mut rumble = audio::RumbleMixer::default();
            let mut haptics_dsp = audio::HapticsDsp::new();
            let mut haptics_idle_ticks = 0u8;
            let silence = vec![0i16; audio::FRAMES_PER_BLOCK * 4];
            let mut silent_packet = encoder
                .as_mut()
                .and_then(|e| encode_block(e, &silence, audio::route::SPEAKER));
            stats
                .ready
                .store(silent_packet.is_some(), Ordering::Release);
            let mut test_start = None;
            let mut test_frame = 0;
            #[cfg(feature = "feedback-timing-trace")]
            let mut sweep_trace = SweepTrace {
                number: 1,
                ..SweepTrace::default()
            };
            #[cfg(feature = "paired-feedback-experiment")]
            let mut sweep_pair_due = false;
            #[cfg(feature = "paired-feedback-experiment")]
            let mut sweep_pairs = 0;
            let mut test_primed_audio = false;
            let mut resume_audio = false;
            #[cfg(feature = "idle-feedback-experiment")]
            let mut idle_feedback = IdleFeedback::default();
            #[cfg(feature = "paired-feedback-experiment")]
            let mut waiting_pair: Option<PairedFrame> = None;
            #[cfg(feature = "paired-feedback-experiment")]
            let mut previous_media = false;
            #[cfg(feature = "paired-feedback-experiment")]
            let mut previous_state = [0; 47];
            #[cfg(feature = "paired-feedback-experiment")]
            let mut previous_route = audio::route::SPEAKER;
            let mut speaker_test_phase = 0;
            while running.load(Ordering::Acquire) {
                let woke_late = tick.elapsed().as_micros() as u64;
                stats.wake_max_us.fetch_max(woke_late, Ordering::Relaxed);
                #[cfg(test)]
                if let Some(samples) = session.bench_wakes.get() {
                    samples.lock().unwrap().push(woke_late as u32);
                }
                let test = session.feedback_test.load(Ordering::Acquire);
                let native_test = test == FeedbackTest::NativeHaptics as u8;
                let classic_test = test == FeedbackTest::ClassicRumble as u8;
                let mut test_finished = false;
                let next_gen = session.generation.load(Ordering::Acquire);
                if next_gen != generation {
                    #[cfg(feature = "idle-feedback-experiment")]
                    {
                        idle_feedback = IdleFeedback::default();
                    }
                    #[cfg(feature = "paired-feedback-experiment")]
                    {
                        waiting_pair = None;
                        previous_media = false;
                    }
                    generation = next_gen;
                    // 流重置对应 USB 音频接口切换或关闭：退出音频空转并回到按需 HID 状态发送，
                    // 等待新世代 PCM 到达再重新 prime，避免无源信号时持续发静音 0x36 并伪造监视器转发线。
                    leave_audio |= primed;
                    primed = false;
                    needs_prime = true;
                    resume_audio = false;
                    warmup = 0;
                    pending_pcm = false;
                    pending_haptics = false;
                    warmup_just_ended = false;
                    stream_active = false;
                    gap_ticks = 0;
                    rumble = audio::RumbleMixer::default();
                    haptics_dsp.reset();
                    haptics_idle_ticks = 0;
                    if let Some(e) = encoder.as_mut() {
                        e.reset();
                        silent_packet = encode_block(e, &silence, audio::route::SPEAKER);
                        stats
                            .ready
                            .store(silent_packet.is_some(), Ordering::Release);
                    }
                }
                let rev = session.revision.load(Ordering::Acquire);
                if rev != revision || session.light_reset.load(Ordering::Relaxed) {
                    if let Ok(s) = session.output.try_lock() {
                        game = *s;
                        revision = rev;
                        light_reset |= session.light_reset.swap(false, Ordering::AcqRel);
                    }
                }
                let mut light = [0; 47];
                light[1] = crate::output::valid1::ALLOW_LED_COLOR;
                light[38] = game[38] & crate::output::valid2::ALLOW_BRIGHTNESS_CHANGE;
                light[42] = game[42];
                if game[1] & crate::output::valid1::ALLOW_LED_COLOR != 0 {
                    light[44..47].copy_from_slice(&game[44..47]);
                } else {
                    light[46] = 128;
                }
                let wants_light = light_reset || game[1] & 4 != 0 || game[38] & 1 != 0;
                light_reset |= wants_light && last_light.is_none();
                if light_reset {
                    // The Bluetooth setup command fades the current light out. Send it
                    // separately so the following RGB report can take effect.
                    let mut setup = [0; 47];
                    setup[38] = crate::output::valid2::ALLOW_COLOR_FADE_ANIM;
                    setup[41] = 2;
                    if write_hid_state(&physical, &setup, seq) {
                        seq = seq.wrapping_add(1);
                        light_reset = false;
                        last_light = None;
                    } else {
                        stats.write_fail.fetch_add(1, Ordering::Relaxed);
                    }
                }
                if wants_light && !light_reset && last_light != Some(light) {
                    if write_hid_state(&physical, &light, seq) {
                        seq = seq.wrapping_add(1);
                        last_light = Some(light);
                        stats.light_writes.fetch_add(1, Ordering::Relaxed);
                    } else {
                        stats.write_fail.fetch_add(1, Ordering::Relaxed);
                        // Retry fallback colour even if the game has not sent any RGB.
                        light_reset = game[1] & 4 == 0 && game[38] & 1 == 0;
                    }
                }
                let consume = warmup == 0 || classic_test;
                if consume && (pending_pcm || pending_haptics) {
                    // 若预热留存的首块本身已包含非零音频/触觉，播放已开始，不能在下一拍裁掉后续节拍间的静音。
                    let retained_nonzero = (pending_pcm && pcm_block.iter().any(|&v| v != 0))
                        || (pending_haptics && haptic_block.iter().any(|&v| v != 0));
                    if retained_nonzero {
                        warmup_just_ended = false;
                    }
                }
                if consume && !pending_pcm && !pending_haptics {
                    let trim_leading = std::mem::take(&mut warmup_just_ended);
                    let expect_pcm = (cfg.audio_enabled || cfg.haptics_enabled)
                        && session.pcm.has_data_for_generation(generation);
                    let expect_haptics =
                        cfg.haptics_enabled && session.haptics.has_data_for_generation(generation);
                    PcmBuffer::trim_coordinated(
                        &session.pcm,
                        &session.haptics,
                        generation,
                        audio::FRAMES_PER_BLOCK,
                        expect_pcm,
                        expect_haptics,
                        trim_leading,
                    );
                }
                let has_pcm = consume
                    && (std::mem::take(&mut pending_pcm)
                        || session.pcm.read_into(generation, &mut pcm_block));
                let speaker_test = cfg.audio_enabled
                    && !native_test
                    && !classic_test
                    && session.speaker_test_active();
                let mut test_pcm_block = [0; audio::FRAMES_PER_BLOCK * 4];
                let pcm = if speaker_test && consume {
                    if has_pcm {
                        test_pcm_block.copy_from_slice(&pcm_block);
                    }
                    for samples in test_pcm_block.chunks_exact_mut(4) {
                        let phase = std::f32::consts::TAU * speaker_test_phase as f32 / 48.0;
                        let sample = (phase.sin() * 1800.0) as i16;
                        samples[..2].fill(sample);
                        speaker_test_phase = (speaker_test_phase + 1) % 48;
                    }
                    Some(&test_pcm_block[..])
                } else {
                    has_pcm.then_some(&pcm_block[..])
                };
                let native = (consume
                    && (std::mem::take(&mut pending_haptics)
                        || (session.haptics.has_data_for_generation(generation)
                            && session.haptics.read_into(generation, &mut haptic_block))))
                .then_some(&haptic_block[..]);
                let has_data = pcm.is_some() || native.is_some();
                let (mut state, mut route) =
                    audio_state(&game, &cfg, session.headset.load(Ordering::Relaxed));
                if speaker_test {
                    route = audio::route::SPEAKER;
                    state[7] = (state[7] & !0x30) | 0x30;
                    state[5] =
                        ((85 * u16::from(cfg.speaker_volume_percent.min(100)) + 50) / 100) as u8;
                }
                if let Some(m) = session.monitor.get() {
                    m.route.store(route as u32, Ordering::Relaxed);
                    m.volume.store(state[5] as u32, Ordering::Relaxed);
                }
                crate::output::adapt_rumble(
                    &mut state,
                    session.vibration_v2.load(Ordering::Relaxed),
                );
                state[1] &= !crate::output::valid1::ALLOW_LED_COLOR;
                state[38] &= !(crate::output::valid2::ALLOW_COLOR_FADE_ANIM
                    | crate::output::valid2::ALLOW_BRIGHTNESS_CHANGE);
                #[cfg(feature = "paired-feedback-experiment")]
                let mut paired_wire = false;
                let mut ok = true;
                let mut wrote_wire = false;
                #[cfg(feature = "paired-feedback-experiment")]
                if classic_test {
                    if let Some(frame) = waiting_pair.take() {
                        let mut report = audio::build_combined_report(
                            seq,
                            counter,
                            &previous_state,
                            &frame.opus,
                            &frame.haptics,
                            previous_route,
                        );
                        if cfg.microphone_enabled {
                            audio::enable_microphone(&mut report);
                        }
                        if physical.write_realtime(&report).is_ok() {
                            seq = seq.wrapping_add(1);
                            counter = counter.wrapping_add(1);
                            stats.output_frames.fetch_add(1, Ordering::Relaxed);
                            stats.blocks.fetch_add(1, Ordering::Relaxed);
                        } else {
                            stats.write_fail.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                    previous_media = false;
                }
                if classic_test {
                    stream_active = false;
                    gap_ticks = 0;
                }
                if !classic_test
                    && (cfg.audio_enabled
                        || cfg.haptics_enabled
                        || cfg.microphone_enabled
                        || native_test)
                    && encoder.is_some()
                    && silent_packet.is_some()
                    && (primed || has_data || cfg.microphone_enabled || native_test)
                {
                    // 音频/原生触觉模式必须清除传统马达选择器，震动改走 PCM 混合。
                    state[0] &= !3;
                    state[38] &= !4;
                    state[1] |= 0x80;
                    state[37] = (state[37] & !7) | 2;
                    if resume_audio
                        || (needs_prime && (has_data || cfg.microphone_enabled || native_test))
                    {
                        ok = physical.write(&audio::build_init_prime(&state));
                        if ok && cfg.microphone_enabled {
                            ok = physical.write(&audio::microphone_control(seq, true));
                            if ok {
                                seq = seq.wrapping_add(1);
                            }
                        }
                        if ok {
                            test_primed_audio |= native_test && !primed;
                            primed = true;
                            needs_prime = false;
                            leave_audio = false;
                            resume_audio = false;
                            warmup_just_ended = false;
                            stream_active = false;
                            gap_ticks = 0;
                            haptics_dsp.reset();
                            haptics_idle_ticks = 0;
                            #[cfg(test)]
                            {
                                warmup = session.bench_warmup.load(Ordering::Relaxed);
                            }
                            #[cfg(not(test))]
                            {
                                warmup = 8;
                            }
                            if consume {
                                pending_pcm = warmup > 0 && has_pcm;
                                pending_haptics = warmup > 0 && native.is_some();
                            }
                        } else if consume {
                            // The payload has not been sent yet. Retry priming with the same first block.
                            pending_pcm = has_pcm;
                            pending_haptics = native.is_some();
                        }
                    }
                    if ok && primed {
                        let warm = warmup > 0;

                        let mut h = if native_test {
                            haptics_dsp.reset();
                            haptics_idle_ticks = 0;
                            if warm {
                                [0; HAPTICS_BYTES]
                            } else {
                                if test_frame >= HAPTICS_TEST_FRAMES {
                                    [0; HAPTICS_BYTES]
                                } else {
                                    haptics_test_sweep(test_frame)
                                }
                            }
                        } else if cfg.haptics_enabled && !warm {
                            let mut extract = |samples: &[i16], channels: usize| {
                                haptics_idle_ticks = 0;
                                haptics_dsp.process_stereo(samples, channels, cfg.haptics_scale())
                            };
                            // 优先直接从同一 4 声道块提取后两路触觉，与扬声器严格帧同步，
                            // 杜绝双回调队列错位重放；仅在无 4 声道块时回退独立 2 声道触觉队列。
                            if let Some(p) = pcm.as_ref() {
                                extract(p, 4)
                            } else if let Some(p) = native.as_ref() {
                                extract(p, 2)
                            } else if haptics_idle_ticks < 4 {
                                // 短暂欠载时喂静音块推进滤波器自然衰减，避免把尾音延迟到恢复后重放。
                                haptics_idle_ticks += 1;
                                let out = haptics_dsp.process_stereo(
                                    &silence[..audio::FRAMES_PER_BLOCK * 2],
                                    2,
                                    cfg.haptics_scale(),
                                );
                                if haptics_idle_ticks == 4 {
                                    haptics_dsp.reset();
                                }
                                out
                            } else {
                                [0; HAPTICS_BYTES]
                            }
                        } else {
                            if warm {
                                haptics_dsp.reset();
                                haptics_idle_ticks = 0;
                            }
                            [0; HAPTICS_BYTES]
                        };
                        if !warm && !native_test {
                            let selected = game[0] & 1 != 0 || game[38] & 4 != 0;
                            rumble.mix(
                                &mut h,
                                if selected { state[3] } else { 0 },
                                if selected { state[2] } else { 0 },
                            );
                        }
                        let mut front = [0i16; audio::OPUS_FRAMES * 2];
                        let packet = if cfg.audio_enabled && !warm {
                            pcm.as_ref().and_then(|p| {
                                encoder.as_mut().and_then(|e| {
                                    let start = Instant::now();
                                    let encoded =
                                        encode_observed(e, p, route, speaker_gain, |samples| {
                                            if session.monitor.get().is_some_and(|m| m.wants(1)) {
                                                front.copy_from_slice(samples);
                                            }
                                        });
                                    stats.encode_max_us.fetch_max(
                                        start.elapsed().as_micros() as u64,
                                        Ordering::Relaxed,
                                    );
                                    encoded
                                })
                            })
                        } else {
                            None
                        };
                        if cfg.audio_enabled && pcm.is_some() && !warm && packet.is_none() {
                            stats.encode_fail.fetch_add(1, Ordering::Relaxed);
                        }
                        if !warm && !native_test {
                            if has_data {
                                if stream_active && (1..=4).contains(&gap_ticks) {
                                    stats.underruns.fetch_add(1, Ordering::Relaxed);
                                }
                                stream_active = true;
                                gap_ticks = 0;
                            } else if stream_active {
                                gap_ticks = gap_ticks.saturating_add(1);
                                if gap_ticks > 4 {
                                    // 连续静默超过 4 拍属于音频流正常停止，不再误计欠载。
                                    stream_active = false;
                                }
                            }
                        } else {
                            stream_active = false;
                            gap_ticks = 0;
                        }
                        let has_speaker_mon = packet.is_some();
                        let has_haptics_mon = (!warm
                            && (native_test || (cfg.haptics_enabled && has_data)))
                            || h.iter().any(|&v| v != 0);
                        #[cfg(feature = "paired-feedback-experiment")]
                        let unchanged = same_effective_state(&state, &previous_state)
                            && route == previous_route;
                        #[cfg(feature = "paired-feedback-experiment")]
                        let mut pair_first = {
                            let eligible =
                                has_data && !warm && !native_test && !light_reset && failures == 0;
                            let mut first = waiting_pair.take();
                            if let Some(frame) = first.take_if(|_| !eligible || !unchanged) {
                                let mut report = audio::build_combined_report(
                                    seq,
                                    counter,
                                    &previous_state,
                                    &frame.opus,
                                    &frame.haptics,
                                    previous_route,
                                );
                                if cfg.microphone_enabled {
                                    audio::enable_microphone(&mut report);
                                }
                                if physical.write_realtime(&report).is_ok() {
                                    seq = seq.wrapping_add(1);
                                    counter = counter.wrapping_add(1);
                                    stats.output_frames.fetch_add(1, Ordering::Relaxed);
                                    stats.blocks.fetch_add(1, Ordering::Relaxed);
                                    if let Some(m) = session.monitor.get() {
                                        if frame.has_speaker {
                                            m.speaker_forwarded(&frame.front);
                                        }
                                        if frame.has_haptics {
                                            m.haptics(&frame.haptics);
                                        }
                                    }
                                    if !has_data
                                        && unchanged
                                        && !native_test
                                        && !warm
                                        && !light_reset
                                    {
                                        previous_media = false;
                                        idle_feedback.sent(state, false);
                                        advance_output_tick(&mut tick, period);
                                        continue;
                                    }
                                } else {
                                    stats.write_fail.fetch_add(1, Ordering::Relaxed);
                                }
                            } else if first.is_none() && eligible && previous_media && unchanged {
                                if let Some(opus) = packet.or(silent_packet) {
                                    waiting_pair = Some(PairedFrame {
                                        opus,
                                        haptics: h,
                                        front,
                                        has_speaker: has_speaker_mon,
                                        has_haptics: has_haptics_mon,
                                    });
                                    advance_output_tick(&mut tick, period);
                                    continue;
                                }
                            }
                            previous_media = eligible;
                            first
                        };
                        #[cfg(feature = "paired-feedback-experiment")]
                        if native_test
                            && !warm
                            && !light_reset
                            && pcm.is_none_or(|samples| samples.iter().all(|&sample| sample == 0))
                            && unchanged
                            && test_frame > 0
                            && test_frame + audio::HAPTICS_FRAMES < HAPTICS_TEST_FRAMES
                        {
                            if !sweep_pair_due {
                                sweep_pair_due = true;
                                #[cfg(feature = "feedback-timing-trace")]
                                {
                                    sweep_trace.intentionally_skipped += 1;
                                }
                                advance_output_tick(&mut tick, period);
                                continue;
                            }
                            if let Some(opus) = silent_packet {
                                pair_first = Some(PairedFrame {
                                    opus,
                                    haptics: h,
                                    front,
                                    has_speaker: has_speaker_mon,
                                    has_haptics: true,
                                });
                                h = haptics_test_sweep(test_frame + audio::HAPTICS_FRAMES);
                            }
                        }
                        #[cfg(feature = "idle-feedback-experiment")]
                        let suppress_idle = !idle_feedback.should_send(
                            &state,
                            !has_data
                                && !warm
                                && !native_test
                                && !cfg.microphone_enabled
                                && !light_reset
                                && failures == 0
                                && h.iter().all(|&v| v == 0),
                        );
                        #[cfg(not(feature = "idle-feedback-experiment"))]
                        let suppress_idle = false;
                        if suppress_idle {
                            #[cfg(feature = "idle-feedback-experiment")]
                            stats.idle_reports_elided.fetch_add(1, Ordering::Relaxed);
                            // No report was issued, so the next report must retain the wire counters.
                            advance_output_tick(&mut tick, period);
                            continue;
                        }
                        if let Some(p) = packet.as_ref().or(silent_packet.as_ref()) {
                            let mut report =
                                audio::build_combined_report(seq, counter, &state, p, &h, route);
                            if cfg.microphone_enabled {
                                audio::enable_microphone(&mut report);
                            }
                            let wire_report: &[u8] = &report;
                            #[cfg(feature = "paired-feedback-experiment")]
                            let paired = pair_first.as_ref().map(|first| {
                                audio::build_paired_report(
                                    seq,
                                    counter,
                                    [&first.opus, p],
                                    [&first.haptics, &h],
                                    route,
                                    cfg.microphone_enabled,
                                    session
                                        .paired_device_buffer
                                        .get()
                                        .map_or(cfg.paired_device_buffer, |value| {
                                            value.load(Ordering::Relaxed)
                                        }),
                                )
                            });
                            #[cfg(feature = "paired-feedback-experiment")]
                            let wire_report = if let Some(paired) = paired.as_ref() {
                                paired_wire = true;
                                paired
                            } else {
                                wire_report
                            };
                            #[cfg(feature = "feedback-timing-trace")]
                            let sweep_started = native_test.then(Instant::now);
                            #[cfg(feature = "hid-drop-experiment")]
                            {
                                if !warm && !native_test && !light_reset {
                                    let result = physical.write_realtime(wire_report);
                                    ok = result.is_ok();
                                    if result.is_err_and(|err| {
                                        err.kind() == std::io::ErrorKind::TimedOut
                                    }) {
                                        let now = Instant::now();
                                        let missed =
                                            (now.saturating_duration_since(tick).as_nanos()
                                                / OUTPUT_PERIOD.as_nanos())
                                                as usize;
                                        stats.skipped_pcm_frames.fetch_add(
                                            session.pcm.drop_expired(generation, now, missed)
                                                as u64,
                                            Ordering::Relaxed,
                                        );
                                        stats.skipped_haptic_frames.fetch_add(
                                            session.haptics.drop_expired(generation, now, missed)
                                                as u64,
                                            Ordering::Relaxed,
                                        );
                                        stats.expired_reports.fetch_add(1, Ordering::Release);
                                    }
                                } else {
                                    ok = physical.write(wire_report);
                                }
                            }
                            #[cfg(not(feature = "hid-drop-experiment"))]
                            {
                                ok = physical.write(wire_report);
                            }
                            #[cfg(feature = "feedback-timing-trace")]
                            if let Some(started) = sweep_started {
                                sweep_trace.observe(wire_report[0], started, started.elapsed(), ok);
                            }
                            if ok {
                                #[cfg(feature = "paired-feedback-experiment")]
                                {
                                    previous_state = state;
                                    previous_route = route;
                                    if let Some(frame) = pair_first.as_ref() {
                                        stats.paired_reports.fetch_add(1, Ordering::Relaxed);
                                        stats.blocks.fetch_add(1, Ordering::Relaxed);
                                        if let Some(m) = session.monitor.get() {
                                            if frame.has_speaker {
                                                m.speaker_forwarded(&frame.front);
                                            }
                                            if frame.has_haptics {
                                                m.haptics(&frame.haptics);
                                            }
                                        }
                                    }
                                }
                                #[cfg(feature = "idle-feedback-experiment")]
                                if idle_feedback.sent(state, has_data) {
                                    stats.idle_data_resumes.fetch_add(1, Ordering::Relaxed);
                                }
                                let prev_warmup = warmup;
                                warmup = warmup.saturating_sub(1);
                                if prev_warmup > 0 && warmup == 0 {
                                    warmup_just_ended = true;
                                }
                                if native_test && !warm {
                                    if test_frame < HAPTICS_TEST_FRAMES {
                                        test_frame += audio::HAPTICS_FRAMES;
                                        #[cfg(feature = "paired-feedback-experiment")]
                                        {
                                            sweep_pair_due = false;
                                            if paired_wire {
                                                test_frame += audio::HAPTICS_FRAMES;
                                                sweep_pairs += 1;
                                            }
                                        }
                                    } else {
                                        test_finished = true;
                                    }
                                }
                                if let Some(m) = session.monitor.get() {
                                    if has_speaker_mon {
                                        m.speaker_forwarded(&front);
                                    }
                                    if has_haptics_mon {
                                        m.haptics(&h);
                                    }
                                }
                                stats.blocks.fetch_add(1, Ordering::Relaxed);
                                stats.output_frames.fetch_add(1, Ordering::Relaxed);
                                wrote_wire = true;
                                if !native_test {
                                    sent_control_state = Some(state);
                                }
                                control_ticks_since_write = 0;
                            }
                        }
                    }
                } else {
                    let mut adapted = game;
                    if cfg.headphone_volume_override {
                        adapted[0] |= ALLOW_HEADPHONE_VOLUME;
                        adapted[4] = state[4];
                    }
                    if classic_test {
                        let start = test_start.get_or_insert_with(Instant::now);
                        test_finished = start.elapsed() >= FEEDBACK_TEST_DURATION;
                        adapted[0] |= 1;
                        adapted[2..4].fill(if test_finished { 0 } else { 96 });
                        // Resume an interrupted PCM stream through its normal priming path.
                        resume_audio |= primed;
                        warmup = 0;
                    }
                    crate::output::adapt_rumble(
                        &mut adapted,
                        session.vibration_v2.load(Ordering::Relaxed),
                    );
                    adapted[1] &= !crate::output::valid1::ALLOW_LED_COLOR;
                    adapted[38] &= !(crate::output::valid2::ALLOW_COLOR_FADE_ANIM
                        | crate::output::valid2::ALLOW_BRIGHTNESS_CHANGE);
                    let baseline = sent_control_state.as_ref().unwrap_or(&[0u8; 47]);
                    let control_changed = revision != 0 && !same_control_state(&adapted, baseline);
                    let rumble_active =
                        (game[0] & 1 != 0 || game[38] & 4 != 0) && (game[2] != 0 || game[3] != 0);
                    let rumble_keepalive = rumble_active && control_ticks_since_write >= 90;
                    if leave_audio || classic_test || control_changed || rumble_keepalive {
                        #[cfg(feature = "idle-feedback-experiment")]
                        {
                            idle_feedback = IdleFeedback::default();
                        }
                        ok = write_hid_state(&physical, &adapted, seq);
                        if ok {
                            stats.output_frames.fetch_add(1, Ordering::Relaxed);
                            wrote_wire = true;
                            control_ticks_since_write = 0;
                            if !classic_test {
                                sent_control_state = Some(adapted);
                            }
                        }
                    } else {
                        control_ticks_since_write = control_ticks_since_write.saturating_add(1);
                    }
                }
                if ok {
                    if wrote_wire {
                        leave_audio = false;
                        failures = 0;
                        seq = seq.wrapping_add(1);
                        counter = counter.wrapping_add(1);
                        #[cfg(feature = "paired-feedback-experiment")]
                        if paired_wire {
                            counter = counter.wrapping_add(1);
                        }
                    }
                    if test_finished || (native_test && silent_packet.is_none()) {
                        if test_primed_audio {
                            leave_audio = true;
                            primed = false;
                            needs_prime = true;
                        }
                        test_start = None;
                        test_frame = 0;
                        sent_control_state = None;
                        #[cfg(feature = "feedback-timing-trace")]
                        if native_test {
                            let next = sweep_trace.number + 1;
                            if let Ok(mut trace) = session.sweep_trace.lock() {
                                *trace = Some(std::mem::replace(
                                    &mut sweep_trace,
                                    SweepTrace {
                                        number: next,
                                        ..SweepTrace::default()
                                    },
                                ));
                            }
                        }
                        #[cfg(feature = "paired-feedback-experiment")]
                        if native_test {
                            sweep_pair_due = false;
                            stats.last_sweep_pairs.store(sweep_pairs, Ordering::Relaxed);
                            stats.completed_sweeps.fetch_add(1, Ordering::Release);
                            sweep_pairs = 0;
                        }
                        test_primed_audio = false;
                        rumble = audio::RumbleMixer::default();
                        session.feedback_test.store(0, Ordering::Release);
                    }
                } else {
                    #[cfg(feature = "paired-feedback-experiment")]
                    {
                        previous_media = false;
                    }
                    stream_active = false;
                    gap_ticks = 0;
                    failures += 1;
                    stats.write_fail.fetch_add(1, Ordering::Relaxed);
                }
                if failures >= 5 {
                    stats.failed.store(true, Ordering::Release);
                    break;
                }
                advance_output_tick(&mut tick, period);
            }
            let mut off = [0u8; 47];
            off[0] = 0x0F;
            crate::output::adapt_rumble(&mut off, session.vibration_v2.load(Ordering::Relaxed));
            let mut blue = [0; 47];
            blue[1] = crate::output::valid1::ALLOW_LED_COLOR;
            blue[46] = 128;
            if !primed
                || silent_packet.is_none()
                || session.feedback_test.load(Ordering::Acquire)
                    == FeedbackTest::ClassicRumble as u8
            {
                blue[0] = off[0];
                blue[38] = off[38];
            }
            let _ = write_hid_state(&physical, &blue, seq);
            seq = seq.wrapping_add(1);
            if primed {
                if let Some(p) = silent_packet {
                    let _ = physical.write(&audio::build_combined_report(
                        seq,
                        counter,
                        &off,
                        &p,
                        &[0; HAPTICS_BYTES],
                        audio::route::SPEAKER,
                    ));
                }
            }
            if cfg.microphone_enabled {
                let _ = physical.write(&audio::microphone_control(seq.wrapping_add(1), false));
            }
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn bytes(p: &[i16]) -> Vec<u8> {
        p.iter().flat_map(|s| s.to_le_bytes()).collect()
    }

    #[derive(Default)]
    struct PulseSink(Mutex<Vec<Vec<u8>>>);
    impl OutputSink for PulseSink {
        fn write(&self, report: &[u8]) -> bool {
            self.0.lock().unwrap().push(report.to_vec());
            true
        }
    }

    #[cfg(feature = "paired-feedback-experiment")]
    struct TimestampSink {
        session: Arc<AudioSession>,
        reports: Arc<PulseSink>,
    }

    #[cfg(feature = "paired-feedback-experiment")]
    impl OutputSink for TimestampSink {
        fn write(&self, report: &[u8]) -> bool {
            if report[0] == 0x36 && report[78..142].iter().any(|&v| v != 0) {
                // The first USB update makes the worker load a new timestamp
                // between the single onset report and the first eligible pair.
                let mut p = [0; 47];
                p[32..36].copy_from_slice(&1234u32.to_le_bytes());
                self.session.update_output(p);
            }
            self.reports.write(report)
        }
    }

    fn wait_for_output(condition: impl Fn() -> bool) -> bool {
        let deadline = Instant::now() + Duration::from_secs(4);
        while !condition() {
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        true
    }

    #[test]
    fn speaker_volume_scales_the_hardware_level_and_boosts_only_speaker_pcm() {
        let mut config = Config {
            speaker_volume_percent: 50,
            ..Config::default()
        };
        let mut game = [0; 47];
        game[0] = 1 << 5;
        game[5] = 120;
        assert_eq!(audio_state(&game, &config, false).0[5], 60);
        config.speaker_volume_percent = 0;
        assert_eq!(audio_state(&game, &config, false).0[5], 0);
        config.speaker_volume_percent = 175;
        assert_eq!(audio_state(&game, &config, false).0[5], 120);
        let block = [30_000, 10_000, 500, 500];
        for (route, expected) in [
            (audio::route::SPEAKER, [i16::MAX, i16::MAX]),
            (audio::route::HEADSET, [30_000, 10_000]),
        ] {
            encode_observed(&mut audio::NullEncoder, &block, route, 1.75, |samples| {
                assert_eq!(samples[..2], expected);
            })
            .unwrap();
        }
    }

    #[test]
    fn lightbar_setup_and_rgb_are_sent_in_separate_reports() {
        let session = AudioSession::new(1);
        let running = Arc::new(AtomicBool::new(true));
        let sink = Arc::new(PulseSink::default());
        let worker = spawn_with_sink(
            session.clone(),
            sink.clone(),
            running.clone(),
            Config::default(),
        )
        .unwrap();
        let mut report = [0; 47];
        report[0] = 1;
        report[2] = 50;
        session.update_output(report);
        assert!(wait_for_output(|| !sink.0.lock().unwrap().is_empty()));
        assert!(sink
            .0
            .lock()
            .unwrap()
            .iter()
            .all(|report| report[4] & 8 == 0));
        report = [0; 47];
        report[1] = 4;
        report[44] = 100;
        session.update_output(report);
        let wrote = wait_for_output(|| {
            sink.0
                .lock()
                .unwrap()
                .iter()
                .any(|report| report[0] == 0x31 && report[4] & 4 != 0 && report[47] == 100)
        });
        running.store(false, Ordering::Release);
        worker.join().unwrap();
        let reports = sink.0.lock().unwrap();
        assert!(wrote);
        let setup = reports
            .iter()
            .position(|r| r[0] == 0x31 && r[41] & 2 != 0)
            .unwrap();
        assert_eq!(reports[setup][44], 2);
        assert_eq!(reports[setup][4] & 4, 0);
        let rgb = &reports[setup + 1];
        assert_eq!(
            (rgb[0], rgb[4] & 4, rgb[41] & 2, rgb[47]),
            (0x31, 4, 0, 100)
        );
    }

    #[test]
    fn lightbar_stays_off_after_a_reset_without_rgb_until_game_sets_color() {
        let session = AudioSession::new(1);
        let running = Arc::new(AtomicBool::new(true));
        let sink = Arc::new(PulseSink::default());
        let worker = spawn_with_sink(
            session.clone(),
            sink.clone(),
            running.clone(),
            Config::default(),
        )
        .unwrap();
        let wrote_color = |rgb: [u8; 3], count| {
            wait_for_output(|| {
                sink.0
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|report| {
                        report[0] == 0x31 && report[4] & 4 != 0 && report[47..50] == rgb
                    })
                    .count()
                    >= count
            })
        };

        let rgb = [255, 200, 0];
        let mut color = [0; 47];
        color[1] = 4;
        color[44..47].copy_from_slice(&rgb);
        session.update_output(color);
        let initially_lit = wrote_color(rgb, 1);

        let mut focus_lost = [0; 47];
        focus_lost[0] = 0x8d;
        focus_lost[1] = 0x5b;
        focus_lost[44..47].copy_from_slice(&[255, 255, 255]); // RGB bytes are invalid in this report.
        session.update_output(focus_lost);
        let went_dark = wrote_color([0; 3], 1);
        let unrelated = [0; 47];
        session.update_output(unrelated);
        let stayed_dark = session.output.lock().unwrap()[44..47] == [0; 3];

        session.update_output(color);
        let relit = wrote_color(rgb, 2);
        running.store(false, Ordering::Release);
        worker.join().unwrap();
        assert!(initially_lit, "initial game color was not sent");
        assert!(
            went_dark,
            "the focus-loss report did not turn off the lightbar"
        );
        assert!(stayed_dark, "unrelated output changed the cached color");
        assert!(relit, "the next game color did not relight the lightbar");
    }

    #[test]
    fn control_only_mode_sends_on_change_retries_failure_and_avoids_idle_flood() {
        struct FlakyControlSink {
            fail_next: AtomicBool,
            reports: Mutex<Vec<Vec<u8>>>,
        }
        impl OutputSink for FlakyControlSink {
            fn write(&self, report: &[u8]) -> bool {
                if self.fail_next.swap(false, Ordering::AcqRel) {
                    return false;
                }
                self.reports.lock().unwrap().push(report.to_vec());
                true
            }
        }
        let session = AudioSession::new(1);
        let running = Arc::new(AtomicBool::new(true));
        let sink = Arc::new(FlakyControlSink {
            fail_next: AtomicBool::new(false),
            reports: Mutex::new(Vec::new()),
        });
        let cfg = Config {
            audio_enabled: false,
            haptics_enabled: false,
            microphone_enabled: false,
            ..Config::default()
        };
        let worker = spawn_with_sink(session.clone(), sink.clone(), running.clone(), cfg).unwrap();

        // Fail the first attempt for lightbar setup; the next tick must retry setup and send RGB without a redundant empty control report.
        sink.fail_next.store(true, Ordering::Release);
        let mut led = [0u8; 47];
        led[1] = 0x04;
        led[44] = 200;
        session.update_output(led);
        assert!(wait_for_output(|| sink.reports.lock().unwrap().len() >= 2));

        for timestamp in 0..30u32 {
            led[32..36].copy_from_slice(&timestamp.to_le_bytes());
            session.update_output(led);
            std::thread::sleep(Duration::from_millis(4));
        }
        let count_after_idle = sink.reports.lock().unwrap().len();
        assert_eq!(
            count_after_idle, 2,
            "unchanged control state should not resend 0x31 at 94 Hz"
        );

        // Next RGB change must retry after a failed write and emit only the RGB report.
        sink.fail_next.store(true, Ordering::Release);
        led[44] = 10;
        led[46] = 250;
        session.update_output(led);
        assert!(wait_for_output(|| sink.reports.lock().unwrap().len() >= 3));

        // Non-light control change must retry after failure and send exactly once.
        sink.fail_next.store(true, Ordering::Release);
        let mut rumble = [0; 47];
        rumble[0] = 1;
        rumble[2..4].copy_from_slice(&[20, 40]);
        session.update_output(rumble);
        assert!(wait_for_output(|| sink.reports.lock().unwrap().len() >= 4));
        session.update_output([0; 47]);
        assert!(wait_for_output(|| sink.reports.lock().unwrap().len() >= 5));

        // Light reset without RGB emits setup + dark RGB; repeating it while already dark still runs via light_reset.
        let mut reset = [0; 47];
        reset[1] = 8;
        session.update_output(reset);
        assert!(wait_for_output(|| sink.reports.lock().unwrap().len() >= 7));
        let revision = session.revision.load(Ordering::Relaxed);
        session.update_output(reset);
        assert!(wait_for_output(|| sink.reports.lock().unwrap().len() >= 9));
        assert_eq!(session.revision.load(Ordering::Relaxed), revision);

        running.store(false, Ordering::Release);
        worker.join().unwrap();
        let reports = sink.reports.lock().unwrap();
        assert_eq!((reports[0][41] & 2, reports[0][44]), (2, 2));
        assert_eq!((reports[1][4] & 4, reports[1][47]), (4, 200));
        assert_eq!(
            (reports[2][4] & 4, reports[2][47], reports[2][49]),
            (4, 10, 250)
        );
        assert_eq!(&reports[3][5..7], &[20, 40]);
        assert_eq!(&reports[4][5..7], &[0, 0]);
        assert_eq!((reports[5][41] & 2, reports[5][44]), (2, 2));
        assert_eq!(
            (reports[6][4] & 4, &reports[6][47..50]),
            (4, &[0, 0, 0][..])
        );
        assert_eq!((reports[7][41] & 2, reports[7][44]), (2, 2));
        assert_eq!(
            (reports[8][4] & 4, &reports[8][47..50]),
            (4, &[0, 0, 0][..])
        );
        assert!(reports[..9].iter().all(|r| r[0] == 0x31));
    }

    #[test]
    fn failed_audio_prime_preserves_the_first_haptic_block() {
        if !crate::opus::is_available() {
            return;
        }
        struct PrimeSink {
            primes: AtomicU64,
            running: Arc<AtomicBool>,
            received_haptics: AtomicBool,
        }
        impl OutputSink for PrimeSink {
            fn write(&self, report: &[u8]) -> bool {
                if report[0] == audio::REPORT_ID_HAPTICS {
                    return self.primes.fetch_add(1, Ordering::Relaxed) != 0;
                }
                if report[0] == audio::REPORT_ID_COMBINED && report[78..142].iter().any(|&v| v != 0)
                {
                    self.received_haptics.store(true, Ordering::Release);
                    self.running.store(false, Ordering::Release);
                }
                true
            }
        }
        let session = AudioSession::new(1);
        session
            .haptics
            .push_bytes(&bytes(&[4096; audio::FRAMES_PER_BLOCK * 2]), 0);
        let running = Arc::new(AtomicBool::new(true));
        let sink = Arc::new(PrimeSink {
            primes: AtomicU64::new(0),
            running: running.clone(),
            received_haptics: AtomicBool::new(false),
        });
        let worker =
            spawn_with_sink(session, sink.clone(), running.clone(), Config::default()).unwrap();
        let received = wait_for_output(|| sink.received_haptics.load(Ordering::Acquire));
        running.store(false, Ordering::Release);
        worker.join().unwrap();
        assert!(received);
        assert_eq!(sink.primes.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn sweep_keeps_every_block_after_a_slow_failed_write() {
        if !crate::opus::is_available() {
            return;
        }
        #[derive(Default)]
        struct SweepSink {
            rejected: AtomicBool,
            blocks: Mutex<Vec<[u8; HAPTICS_BYTES]>>,
        }
        impl OutputSink for SweepSink {
            fn write(&self, report: &[u8]) -> bool {
                let haptics = match report[0] {
                    0x36 => &report[78..142],
                    0x39 => &report[12..140],
                    _ => return true,
                };
                if haptics.iter().all(|&v| v == 0) {
                    return true;
                }
                if !self.rejected.swap(true, Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(110));
                    return false;
                }
                self.blocks.lock().unwrap().extend(
                    haptics
                        .chunks_exact(HAPTICS_BYTES)
                        .map(|block| <[u8; HAPTICS_BYTES]>::try_from(block).unwrap()),
                );
                true
            }
        }
        let session = AudioSession::new(1);
        let running = Arc::new(AtomicBool::new(true));
        let sink = Arc::new(SweepSink::default());
        let worker = spawn_with_sink(
            session.clone(),
            sink.clone(),
            running.clone(),
            Config::default(),
        )
        .unwrap();
        let ready = wait_for_output(|| session.feedback_test_options().0);
        session.request_feedback_test(FeedbackTest::NativeHaptics);
        let finished = wait_for_output(|| session.feedback_test_options().0);
        running.store(false, Ordering::Release);
        worker.join().unwrap();
        assert!(ready && finished);
        let expected: Vec<_> = (0..HAPTICS_TEST_FRAMES)
            .step_by(audio::HAPTICS_FRAMES)
            .map(haptics_test_sweep)
            .collect();
        assert_eq!(*sink.blocks.lock().unwrap(), expected);
        assert_eq!(session.stats.write_fail.load(Ordering::Relaxed), 1);
        #[cfg(feature = "feedback-timing-trace")]
        {
            let trace = session.sweep_trace.lock().unwrap();
            let trace = trace.as_ref().unwrap();
            assert_eq!(trace.number, 1);
            assert_eq!(trace.failed, 1);
            assert_eq!(trace.max_write_report, 9);
            assert_eq!(trace.max_gap_after_report, 9);
            assert!(trace.write_over_budget >= 1);
            assert!(trace.max_gap_late_us >= 90_000);
        }
        #[cfg(feature = "paired-feedback-experiment")]
        {
            assert_eq!(session.stats.completed_sweeps.load(Ordering::Relaxed), 1);
            assert_eq!(session.stats.last_sweep_pairs.load(Ordering::Relaxed), 46);
        }
    }

    #[test]
    fn feedback_tests_use_distinct_bluetooth_paths_and_stop() {
        if !crate::opus::is_available() {
            return;
        }
        for (test, competing, prime_audio) in [
            (
                FeedbackTest::NativeHaptics,
                FeedbackTest::ClassicRumble,
                false,
            ),
            (
                FeedbackTest::ClassicRumble,
                FeedbackTest::NativeHaptics,
                true,
            ),
        ] {
            let session = AudioSession::new(1);
            session.vibration_v2.store(true, Ordering::Relaxed);
            let running = Arc::new(AtomicBool::new(true));
            let sink = Arc::new(PulseSink::default());
            let cfg = Config {
                audio_enabled: false,
                haptics_enabled: false,
                microphone_enabled: prime_audio,
                ..Config::default()
            };
            let worker =
                spawn_with_sink(session.clone(), sink.clone(), running.clone(), cfg).unwrap();
            let ready = wait_for_output(|| {
                session.feedback_test_options().0
                    && (!prime_audio || session.stats.blocks.load(Ordering::Relaxed) >= 9)
            });
            session.request_feedback_test(test);
            session.request_feedback_test(competing);
            let accepted = session.feedback_test.load(Ordering::Acquire) == test as u8;
            let finished = wait_for_output(|| session.feedback_test_options().0);
            // With revision zero the native test still owes one HID exit before teardown.
            let expected_id = if prime_audio {
                audio::REPORT_ID_COMBINED
            } else {
                0x31
            };
            let resumed = wait_for_output(|| {
                let reports = sink.0.lock().unwrap();
                reports.last().is_some_and(|r| r[0] == expected_id)
            });
            running.store(false, Ordering::Release);
            worker.join().unwrap();
            assert!(ready && accepted && finished && resumed);

            let reports = sink.0.lock().unwrap();
            if prime_audio {
                let start = reports.iter().position(|r| r[0] == 0x31).unwrap();
                let pulse = &reports[start..];
                assert!(start > 0 && reports[start - 1][0] == audio::REPORT_ID_COMBINED);
                assert_eq!(&pulse[0][5..7], &[96, 96]);
                let stop = pulse
                    .iter()
                    .position(|r| r[0] == 0x31 && r[5..7] == [0, 0])
                    .unwrap();
                assert!(pulse[..=stop]
                    .iter()
                    .all(|r| r[0] == 0x31 && r[41] & 4 != 0));
                assert!(pulse[stop + 1..]
                    .iter()
                    .any(|r| r[0] == audio::REPORT_ID_COMBINED));
            } else {
                let last = reports
                    .iter()
                    .rposition(|r| {
                        r[0] == audio::REPORT_ID_COMBINED && r[78..142].iter().any(|&v| v != 0)
                    })
                    .unwrap();
                let stop = &reports[last + 1];
                assert_eq!(stop[0], audio::REPORT_ID_COMBINED);
                assert!(stop[78..142].iter().all(|&v| v == 0));
                assert!(reports[..=last]
                    .iter()
                    .filter(|r| r[0] == 0x31)
                    .all(|r| r[4] & 8 != 0 && r[5..7] == [0, 0]));
            }
        }
    }
    #[test]
    fn optimized_resampler_matches_original_for_both_routes() {
        let block: Vec<i16> = (0..audio::FRAMES_PER_BLOCK * 4)
            .map(|i| (i as u32 * 3749) as i16)
            .collect();
        for route in [audio::route::SPEAKER, audio::route::HEADSET] {
            let front = if route == audio::route::SPEAKER {
                audio::downmix_4_to_2(&block, audio::FRAMES_PER_BLOCK)
            } else {
                block.chunks_exact(4).flat_map(|p| [p[0], p[1]]).collect()
            };
            let channel = |c: usize| {
                audio::resample_linear(
                    &front.iter().skip(c).step_by(2).copied().collect::<Vec<_>>(),
                    audio::OPUS_FRAMES,
                )
            };
            let expected: Vec<_> = channel(0)
                .into_iter()
                .zip(channel(1))
                .flat_map(|(l, r)| [l, r])
                .collect();
            encode_observed(&mut audio::NullEncoder, &block, route, 1.0, |actual| {
                assert_eq!(actual, expected)
            })
            .unwrap();
        }
    }
    #[cfg(feature = "paired-feedback-experiment")]
    #[test]
    fn paired_sweep_preserves_microphone_and_automatic_headphone_route() {
        if !crate::opus::is_available() {
            return;
        }
        let session = AudioSession::new(2);
        session.headset.store(true, Ordering::Relaxed);
        let depth = Arc::new(AtomicU8::new(Config::DEFAULT_PAIRED_DEVICE_BUFFER));
        session.paired_device_buffer.set(depth.clone()).unwrap();
        let running = Arc::new(AtomicBool::new(true));
        let sink = Arc::new(PulseSink::default());
        let cfg = Config {
            microphone_enabled: true,
            ..Config::default()
        };
        let timestamp_sink = Arc::new(TimestampSink {
            session: session.clone(),
            reports: sink.clone(),
        });
        let worker =
            spawn_with_sink(session.clone(), timestamp_sink, running.clone(), cfg).unwrap();
        let ready = wait_for_output(|| session.feedback_test_options().0);
        session.request_feedback_test(FeedbackTest::NativeHaptics);
        let completed =
            wait_for_output(|| session.stats.completed_sweeps.load(Ordering::Acquire) == 1);
        let idle = wait_for_output(|| session.feedback_test_options().0);
        depth.store(48, Ordering::Relaxed);
        session.request_feedback_test(FeedbackTest::NativeHaptics);
        let completed_again =
            wait_for_output(|| session.stats.completed_sweeps.load(Ordering::Acquire) == 2);
        running.store(false, Ordering::Release);
        worker.join().unwrap();
        assert!(ready && completed && idle && completed_again);
        assert_eq!(session.stats.last_sweep_pairs.load(Ordering::Relaxed), 46);
        let reports = sink.0.lock().unwrap();
        let pairs: Vec<_> = reports.iter().filter(|report| report[0] == 0x39).collect();
        assert_eq!(pairs.len(), 92);
        assert!(pairs[..46]
            .iter()
            .all(|report| report[8] == Config::DEFAULT_PAIRED_DEVICE_BUFFER));
        assert!(pairs[46..].iter().all(|report| report[8] == 48));
        assert!(pairs
            .iter()
            .all(|report| report[4] == 0x7f && report[140] == 0xd6));
    }

    #[cfg(feature = "paired-feedback-experiment")]
    #[test]
    fn paired_output_keeps_single_onset_and_flushes_the_final_unpaired_block() {
        if !crate::opus::is_available() {
            return;
        }
        let session = AudioSession::new(4);
        let block = audio::FRAMES_PER_BLOCK * 2;
        let mut samples = Vec::with_capacity(block * 4);
        for (blk, amp) in [1024.0f64, 2048.0, 3072.0, 4096.0].into_iter().enumerate() {
            for f in 0..audio::FRAMES_PER_BLOCK {
                let t = (blk * audio::FRAMES_PER_BLOCK + f) as f64 / audio::SAMPLE_RATE as f64;
                let s = (amp * (std::f64::consts::TAU * 120.0 * t).sin()).round() as i16;
                samples.push(s);
                samples.push(s);
            }
        }
        session.haptics.push_bytes(&bytes(&samples), 0);
        let running = Arc::new(AtomicBool::new(true));
        let sink = Arc::new(PulseSink::default());
        let timestamp_sink = Arc::new(TimestampSink {
            session: session.clone(),
            reports: sink.clone(),
        });
        let worker =
            spawn_with_sink(session, timestamp_sink, running.clone(), Config::default()).unwrap();
        let sent = wait_for_output(|| {
            sink.0
                .lock()
                .unwrap()
                .iter()
                .filter(|r| match r[0] {
                    0x36 => r[78..142].iter().any(|&x| x != 0),
                    0x39 => true,
                    _ => false,
                })
                .count()
                >= 3
        });
        running.store(false, Ordering::Release);
        worker.join().unwrap();
        assert!(sent);
        let reports = sink.0.lock().unwrap();
        let media: Vec<_> = reports
            .iter()
            .filter(|r| match r[0] {
                0x36 => r[78..142].iter().any(|&x| x != 0),
                0x39 => true,
                _ => false,
            })
            .collect();
        assert_eq!(
            media.iter().map(|r| r[0]).collect::<Vec<_>>(),
            [0x36, 0x39, 0x36]
        );
        let pair = media[1];
        let peak = |slice: &[u8]| {
            slice
                .iter()
                .map(|&b| (b as i8).saturating_abs())
                .max()
                .unwrap_or(0)
        };
        let p0 = peak(&media[0][78..142]);
        let p1 = peak(&pair[12..76]);
        let p2 = peak(&pair[76..140]);
        let p3 = peak(&media[2][78..142]);
        assert!(
            p0 < p1 && p1 < p2 && p2 < p3,
            "expected strictly rising block peaks across 0x36->0x39->0x36, got [{p0}, {p1}, {p2}, {p3}]"
        );
        assert_eq!(pair[8], Config::DEFAULT_PAIRED_DEVICE_BUFFER);
        assert_eq!(pair[9], media[0][10].wrapping_add(3));
        assert_eq!(pair[9], media[2][10]);
        assert_eq!(
            &pair[543..],
            &crate::report::bt_output_crc32(&pair[..543]).to_le_bytes()
        );
    }

    #[test]
    fn pcm_buffer_trims_leading_silent_backlog_losslessly() {
        let pcm = PcmBuffer::new(4, 4);
        let hap = PcmBuffer::new(4, 2);
        // 模拟预热期积压 3 块全零静音，紧接着到达 1 块非零受击触觉脉冲。
        let silence = vec![0i16; audio::FRAMES_PER_BLOCK * 2 * 3];
        let hit = vec![4096i16; audio::FRAMES_PER_BLOCK * 2];
        hap.push_bytes(&bytes(&silence), 0);
        hap.push_bytes(&bytes(&hit), 0);
        PcmBuffer::trim_coordinated(&pcm, &hap, 0, audio::FRAMES_PER_BLOCK, false, true, true);
        let mut out = vec![0i16; audio::FRAMES_PER_BLOCK * 2];
        assert!(hap.read_into(0, &mut out));
        assert!(
            out.iter().all(|&v| v == 4096),
            "leading silent warmup backlog should be trimmed so the hit plays immediately"
        );
        assert_eq!(
            hap.trimmed_frames.load(Ordering::Relaxed),
            (audio::FRAMES_PER_BLOCK * 3) as u64
        );
    }

    #[test]
    fn steady_state_trim_preserves_inter_beat_silence() {
        let pcm = PcmBuffer::new(4, 4);
        let hap = PcmBuffer::new(4, 2);
        let silence_pcm = vec![0i16; audio::FRAMES_PER_BLOCK * 4 * 2];
        let silence_hap = vec![0i16; audio::FRAMES_PER_BLOCK * 2 * 2];
        pcm.push_bytes(&bytes(&silence_pcm), 0);
        hap.push_bytes(&bytes(&silence_hap), 0);
        PcmBuffer::trim_coordinated(&pcm, &hap, 0, audio::FRAMES_PER_BLOCK, true, true, false);
        assert_eq!(pcm.trimmed_frames.load(Ordering::Relaxed), 0);
        assert_eq!(hap.trimmed_frames.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn coordinated_trim_preserves_speaker_and_haptics_alignment() {
        let pcm = PcmBuffer::new(4, 4);
        let hap = PcmBuffer::new(4, 2);
        // 扬声器 4 块全是非零音频，触觉前 3 块静音第 4 块冲击：不能让触觉独自跳过 3 块抢跑。
        let audio_blocks = vec![1000i16; audio::FRAMES_PER_BLOCK * 4 * 4];
        let hap_silence = vec![0i16; audio::FRAMES_PER_BLOCK * 2 * 3];
        let hap_hit = vec![4096i16; audio::FRAMES_PER_BLOCK * 2];
        pcm.push_bytes(&bytes(&audio_blocks), 0);
        hap.push_bytes(&bytes(&hap_silence), 0);
        hap.push_bytes(&bytes(&hap_hit), 0);

        PcmBuffer::trim_coordinated(&pcm, &hap, 0, audio::FRAMES_PER_BLOCK, true, true, true);
        assert_eq!(pcm.trimmed_frames.load(Ordering::Relaxed), 0);
        assert_eq!(hap.trimmed_frames.load(Ordering::Relaxed), 0);
        let mut out_h = vec![0i16; audio::FRAMES_PER_BLOCK * 2];
        assert!(hap.read_into(0, &mut out_h));
        assert!(
            out_h.iter().all(|&v| v == 0),
            "haptics must stay aligned with active speaker audio instead of jumping 32 ms early"
        );
    }

    #[test]
    fn pcm_buffer_drains_sustained_nonzero_backlog_without_clipping_short_bursts() {
        let pcm = PcmBuffer::new(4, 4);
        let hap = PcmBuffer::new(4, 2);
        // 持续 48 kHz 同频供给且初始已积压 3 块非零数据：持续 32 拍后应自动削减 1 块陈旧积压。
        let mut seq = 1i16;
        let push_block = |tag: i16| {
            let block = vec![tag; audio::FRAMES_PER_BLOCK * 2];
            hap.push_bytes(&bytes(&block), 0);
        };
        for _ in 0..3 {
            push_block(seq);
            seq += 1;
        }
        let mut out = vec![0i16; audio::FRAMES_PER_BLOCK * 2];
        for _ in 0..32 {
            PcmBuffer::trim_coordinated(&pcm, &hap, 0, audio::FRAMES_PER_BLOCK, false, true, false);
            assert!(hap.read_into(0, &mut out));
            push_block(seq);
            seq += 1;
        }
        assert!(
            hap.trimmed_frames.load(Ordering::Relaxed) >= audio::FRAMES_PER_BLOCK as u64,
            "sustained >=3-block backlog should trim stale frames"
        );
    }

    #[test]
    fn warmup_holds_eleven_usb_batches_without_overflow() {
        let q = PcmBuffer::new(2, 4);
        let batch = bytes(&[1; 480 * 4]);
        for _ in 0..11 {
            q.push_bytes(&batch, 1);
        }
        assert_eq!(q.inner.lock().unwrap().samples.len(), 5280 * 4);
        assert_eq!(q.overflow_drops.load(Ordering::Relaxed), 0);
        assert_eq!(q.overflow_frames.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn steady_480_vs_512_stream_never_overflows_even_with_low_buffer_setting() {
        // 模拟配置 buffer=2 下 10 ms (480 帧) 生产者与 10.667 ms (512 帧) 消费者长期运行并带 2 ms 唤醒抖动。
        let q = PcmBuffer::new(2, 4);
        let batch = vec![123i16; 480 * 4];
        let raw = bytes(&batch);
        let mut out = vec![0i16; audio::FRAMES_PER_BLOCK * 4];
        let mut next_prod_us = 0u64;
        let mut next_cons_us = 10_667u64;
        for step in 0..300u64 {
            let jitter_us = if step % 7 == 0 { 2_500 } else { 0 };
            let cons_at = next_cons_us + jitter_us;
            while next_prod_us <= cons_at {
                q.push_bytes(&raw, 0);
                next_prod_us += 10_000;
            }
            let _ = q.read_into(0, &mut out);
            next_cons_us += 10_667;
        }
        assert_eq!(q.overflow_drops.load(Ordering::Relaxed), 0);
        assert_eq!(q.overflow_frames.load(Ordering::Relaxed), 0);
    }

    #[cfg(feature = "paired-feedback-experiment")]
    #[test]
    fn steady_stream_keeps_0x39_pairing_across_haptic_onsets() {
        if !crate::opus::is_available() {
            return;
        }
        // 稳态 4 声道流从静音触觉进入触觉起振时保持 0x39 配对不切回 0x36，避免重复 counter 与缓冲模式跳变。
        let session = AudioSession::new(8);
        session.bench_warmup.store(0, Ordering::Relaxed);
        let make_4ch = |spk: i16, hap: i16| -> Vec<i16> {
            (0..audio::FRAMES_PER_BLOCK)
                .flat_map(|_| [spk, spk, hap, hap])
                .collect()
        };
        let silent_hap = make_4ch(500, 0);
        let hit1 = make_4ch(500, 4096);
        let hit2 = make_4ch(500, 8192);
        for _ in 0..4 {
            session.pcm.push_bytes(&bytes(&silent_hap), 0);
        }
        session.pcm.push_bytes(&bytes(&hit1), 0);
        session.pcm.push_bytes(&bytes(&hit2), 0);

        let running = Arc::new(AtomicBool::new(true));
        let sink = Arc::new(PulseSink::default());
        let worker = spawn_with_sink(
            session.clone(),
            sink.clone(),
            running.clone(),
            Config::default(),
        )
        .unwrap();

        let done = wait_for_output(|| {
            let reports = sink.0.lock().unwrap();
            let saw_silent_pair = reports.iter().any(|r| r[0] == 0x39);
            let saw_hit = reports.iter().any(|r| match r[0] {
                0x36 => r[78..142].iter().any(|&x| x != 0),
                0x39 => r[12..140].iter().any(|&x| x != 0),
                _ => false,
            });
            saw_silent_pair && saw_hit
        });
        running.store(false, Ordering::Release);
        worker.join().unwrap();
        assert!(done);

        let reports = sink.0.lock().unwrap();
        let first_pair_idx = reports
            .iter()
            .position(|r| r[0] == 0x39)
            .expect("expected a silent 0x39 pair before the onset");
        let first_hit = reports[first_pair_idx + 1..]
            .iter()
            .find(|r| match r[0] {
                0x36 => r[78..142].iter().any(|&x| x != 0),
                0x39 => r[12..140].iter().any(|&x| x != 0),
                _ => false,
            })
            .expect("expected a nonzero haptic report after the silent pair");
        assert_eq!(
            first_hit[0], 0x39,
            "steady stream should remain in 0x39 paired mode across haptic onsets"
        );
    }

    #[cfg(feature = "idle-feedback-experiment")]
    #[test]
    fn idle_gate_keeps_control_changes_and_every_fourth_quiet_tick() {
        let mut idle = IdleFeedback::default();
        let mut state = [0; 47];
        for _ in 0..4 {
            assert!(idle.should_send(&state, true));
            assert!(!idle.sent(state, false));
        }
        for timestamp in 1..=3u32 {
            state[32..36].copy_from_slice(&timestamp.to_le_bytes());
            assert!(!idle.should_send(&state, true));
        }
        assert!(idle.should_send(&state, true));
        assert!(!idle.sent(state, false));
        assert!(!idle.should_send(&state, true));
        state[44] = 255;
        assert!(idle.should_send(&state, true));
        assert!(!idle.sent(state, false));
        assert!(idle.should_send(&state, false));
        assert!(idle.sent(state, true));
    }

    #[cfg(feature = "idle-feedback-experiment")]
    #[test]
    fn idle_resume_sends_the_first_audio_or_haptics_block() {
        if !crate::opus::is_available() {
            return;
        }
        for audio in [false, true] {
            let session = AudioSession::new(4);
            let running = Arc::new(AtomicBool::new(true));
            let sink = Arc::new(PulseSink::default());
            session
                .pcm
                .push_bytes(&bytes(&[0; audio::FRAMES_PER_BLOCK * 4]), 0);
            let worker = spawn_with_sink(
                session.clone(),
                sink.clone(),
                running.clone(),
                Config::default(),
            )
            .unwrap();
            let throttled =
                wait_for_output(|| session.stats.idle_reports_elided.load(Ordering::Relaxed) >= 3);
            let from = sink.0.lock().unwrap().len();
            let queue = if audio {
                &session.pcm
            } else {
                &session.haptics
            };
            let pulse: Vec<_> = (0..audio::FRAMES_PER_BLOCK)
                .flat_map(|frame| {
                    std::iter::repeat_n(if frame % 16 < 8 { 12000 } else { 4000 }, queue.channels)
                })
                .collect();
            queue.push_bytes(&bytes(&pulse), 0);
            let resumed =
                wait_for_output(|| session.stats.idle_data_resumes.load(Ordering::Relaxed) != 0);
            running.store(false, Ordering::Release);
            worker.join().unwrap();
            assert!(throttled && resumed);
            let reports = sink.0.lock().unwrap();
            let idle = reports[..from]
                .iter()
                .rfind(|r| r[0] == audio::REPORT_ID_COMBINED)
                .unwrap();
            assert!(reports[from..]
                .iter()
                .any(|r| r[0] == audio::REPORT_ID_COMBINED
                    && if audio {
                        r[144..344] != idle[144..344]
                    } else {
                        r[78..142].iter().any(|&v| v != 0)
                    }));
            let combined: Vec<_> = reports
                .iter()
                .filter(|r| r[0] == audio::REPORT_ID_COMBINED)
                .collect();
            assert!(combined
                .windows(2)
                .all(|pair| pair[1][10] == pair[0][10].wrapping_add(1)));
        }
    }

    #[cfg(feature = "hid-drop-experiment")]
    #[test]
    fn timeout_skips_expired_input_without_discarding_a_fresh_block() {
        if !crate::opus::is_available() {
            return;
        }
        struct TimeoutSink {
            session: Arc<AudioSession>,
            timed_out: AtomicBool,
        }
        impl OutputSink for TimeoutSink {
            fn write(&self, _report: &[u8]) -> bool {
                true
            }

            fn write_realtime(&self, _report: &[u8]) -> std::io::Result<()> {
                if self.timed_out.swap(true, Ordering::Relaxed) {
                    return Ok(());
                }
                for queue in [&self.session.pcm, &self.session.haptics] {
                    let block = audio::FRAMES_PER_BLOCK * queue.channels;
                    queue.push_bytes(&bytes(&vec![1; block * 2]), 0);
                }
                std::thread::sleep(Duration::from_millis(24));
                for queue in [&self.session.pcm, &self.session.haptics] {
                    let block = audio::FRAMES_PER_BLOCK * queue.channels;
                    queue.push_bytes(&bytes(&vec![2; block]), 0);
                }
                Err(std::io::ErrorKind::TimedOut.into())
            }
        }
        let session = AudioSession::new(4);
        session
            .pcm
            .push_bytes(&bytes(&[0; audio::FRAMES_PER_BLOCK * 4]), 0);
        let running = Arc::new(AtomicBool::new(true));
        let sink = Arc::new(TimeoutSink {
            session: session.clone(),
            timed_out: AtomicBool::new(false),
        });
        let worker =
            spawn_with_sink(session.clone(), sink, running.clone(), Config::default()).unwrap();
        let expired =
            wait_for_output(|| session.stats.expired_reports.load(Ordering::Acquire) != 0);
        running.store(false, Ordering::Release);
        worker.join().unwrap();
        assert!(expired);
        assert_eq!(
            session.stats.skipped_pcm_frames.load(Ordering::Relaxed),
            1024
        );
        assert_eq!(
            session.stats.skipped_haptic_frames.load(Ordering::Relaxed),
            1024
        );
    }

    #[cfg(feature = "hid-drop-experiment")]
    #[test]
    fn skip_respects_age_budget_and_generation() {
        let queue = PcmBuffer::new(4, 2);
        let block = audio::FRAMES_PER_BLOCK * 2;
        queue.push_bytes(&bytes(&vec![1; block * 2]), 3);
        let now = Instant::now();
        queue.inner.lock().unwrap().arrivals[0].0 = now - OUTPUT_PERIOD * 2;
        queue.push_bytes(&bytes(&vec![2; block]), 3);
        assert_eq!(queue.drop_expired(2, now, 3), 0);
        assert_eq!(queue.drop_expired(3, now, 1), audio::FRAMES_PER_BLOCK);
        assert_eq!(queue.drop_expired(3, now, 3), audio::FRAMES_PER_BLOCK);
        assert_eq!(queue.take(3).unwrap(), vec![2; block]);
    }

    #[test]
    fn oversized_pcm_keeps_whole_latest_frames_with_bounded_memory() {
        let q = PcmBuffer::new(1, 4);
        let extra_frames = audio::FRAMES_PER_BLOCK;
        q.push_bytes(&bytes(&vec![1; q.limit + extra_frames * 4]), 0);
        assert_eq!(q.inner.lock().unwrap().samples.len(), q.limit);
        assert_eq!(q.overflow_drops.load(Ordering::Relaxed), 1);
        assert_eq!(
            q.overflow_frames.load(Ordering::Relaxed),
            extra_frames as u64
        );
        for _ in 0..q.limit / (audio::FRAMES_PER_BLOCK * 4) {
            assert!(q.take(0).is_some());
        }
        assert!(q.take(0).is_none());
        q.push_bytes(&[0, 1, 2], 0);
        assert!(q.take(0).is_none());
    }
    #[test]
    fn reset_discards_old_pcm_but_preserves_new_generation() {
        let q = PcmBuffer::new(2, 2);
        q.push_bytes(&bytes(&vec![1; 1024]), 0);
        assert!(q.take(1).is_none());
        q.push_bytes(&bytes(&vec![2; 1024]), 1);
        q.push_bytes(&bytes(&vec![3; 1024]), 0);
        assert!(q.take(1).unwrap().iter().all(|&x| x == 2));
    }
    #[test]
    fn led_update_preserves_trigger_and_game_audio_settings() {
        let mut state = [0; 47];
        let mut p = [0; 47];
        p[0] = 0xA4;
        p[5] = 12;
        p[10] = 0x21;
        merge_output(&mut state, &p);
        let mut led = [0; 47];
        led[1] = 4;
        led[44] = 200;
        merge_output(&mut state, &led);
        let (out, route) = audio_state(&state, &Config::default(), false);
        assert_eq!((out[5], out[10], out[44]), (12, 0x21, 200));
        assert_eq!(route, audio::route::HEADSET);
    }
    #[test]
    fn partial_led_update_preserves_rumble_and_light_reset_is_one_shot() {
        let s = AudioSession::new(1);
        let mut rumble = [0; 47];
        rumble[0] = 3;
        rumble[2] = 42;
        s.update_output(rumble);
        let mut led = [0; 47];
        led[1] = 12;
        led[44] = 200;
        s.update_output(led);
        let current = *s.output.lock().unwrap();
        assert_eq!((current[0] & 3, current[2], current[44]), (3, 42, 200));
        assert_eq!(current[1] & 8, 0);
        assert!(s.light_reset.swap(false, Ordering::AcqRel));
        assert!(!s.light_reset.swap(false, Ordering::AcqRel));
        let mut off = [0; 47];
        off[0] = 2;
        s.update_output(off);
        assert_eq!(s.output.lock().unwrap()[2], 0);
    }
    #[test]
    fn sdl_zero_payload_stops_both_rumble_protocols_and_preserves_other_feedback() {
        for v2 in [false, true] {
            let s = AudioSession::new(1);
            let mut start = [0; 47];
            start[0] = 0x0F;
            start[1] = 4;
            start[2..4].copy_from_slice(&[32, 96]);
            start[10] = 0x21;
            start[44] = 180;
            crate::output::adapt_rumble(&mut start, v2);
            s.update_output(start);
            s.update_output([0; 47]);

            let mut stopped = *s.output.lock().unwrap();
            crate::output::adapt_rumble(&mut stopped, v2);
            assert_eq!(&stopped[2..4], &[0, 0]);
            assert_eq!(stopped[0] & 3, if v2 { 2 } else { 3 });
            assert_eq!(stopped[38] & 4, if v2 { 4 } else { 0 });
            assert_eq!((stopped[10], stopped[44]), (0x21, 180));
        }
    }
    #[test]
    fn a_single_stop_report_survives_output_state_contention() {
        let session = AudioSession::new(1);
        let mut start = [0; 47];
        start[0] = 3;
        start[2] = 96;
        session.update_output(start);

        let snapshot = session.output.lock().unwrap();
        let (started, callback_started) = std::sync::mpsc::channel();
        let (done, callback_done) = std::sync::mpsc::channel();
        let producer = session.clone();
        let worker = std::thread::spawn(move || {
            started.send(()).unwrap();
            let mut stop = [0; 47];
            stop[0] = 3;
            producer.update_output(stop);
            done.send(()).unwrap();
        });
        callback_started.recv().unwrap();
        let completed_while_locked = callback_done
            .recv_timeout(Duration::from_millis(50))
            .is_ok();
        drop(snapshot);
        worker.join().unwrap();

        assert!(!completed_while_locked);
        assert_eq!(session.output.lock().unwrap()[2], 0);
    }
    #[test]
    fn fallback_honors_headset_and_user_override() {
        let mut c = Config::default();
        assert_eq!(audio_state(&[0; 47], &c, false).1, audio::route::SPEAKER);
        assert_eq!(audio_state(&[0; 47], &c, true).1, audio::route::HEADSET);
        c.audio_route = 1;
        assert_eq!(audio_state(&[0; 47], &c, true).1, audio::route::SPEAKER);
    }
    #[test]
    fn speaker_volume_override_follows_the_effective_audio_route() {
        let mut game = [0; 47];
        game[0] = ALLOW_SPEAKER_VOLUME;
        let mut cfg = Config {
            audio_route: 1,
            speaker_volume_percent: 50,
            ..Config::default()
        };
        assert_eq!(audio_state(&game, &cfg, false).0[5], 0);
        game[5] = 120;
        assert_eq!(audio_state(&game, &cfg, false).0[5], 60);

        cfg.override_game_speaker_volume = true;
        for game_volume in [120, 1, 0] {
            game[5] = game_volume;
            let (state, route) = audio_state(&game, &cfg, false);
            assert_eq!(state[5], 128);
            assert_eq!(route, audio::route::SPEAKER);
        }
        cfg.speaker_volume_percent = 0;
        assert_eq!(audio_state(&game, &cfg, false).0[5], 0);

        cfg.speaker_volume_percent = 50;
        cfg.audio_route = 0;
        assert_eq!(audio_state(&game, &cfg, false).0[5], 128);
        assert_eq!(audio_state(&game, &cfg, true).0[5], 0);

        game[0] |= crate::output::valid0::ALLOW_AUDIO_CONTROL;
        game[5] = 120;
        game[7] = 0x30;
        let (state, route) = audio_state(&game, &cfg, true);
        assert_eq!(state[5], 128);
        assert_eq!(route, audio::route::SPEAKER);

        game[7] = 0;
        let (state, route) = audio_state(&game, &cfg, false);
        assert_eq!(state[5], 60);
        assert_eq!(route, audio::route::HEADSET);

        cfg.audio_route = 2;
        game[7] = 0x30;
        let (state, route) = audio_state(&game, &cfg, false);
        assert_eq!(state[5], 60);
        assert_eq!(route, audio::route::HEADSET);
    }
    #[test]
    fn manual_headphone_volume_overrides_only_the_game_headphone_field() {
        let mut cfg = Config {
            headphone_override_volume: 127,
            ..Config::default()
        };
        let mut game = [0; 47];
        assert_eq!(
            audio_state(&game, &cfg, true).0[4],
            Config::DEFAULT_HEADPHONE_VOLUME
        );

        game[0] = ALLOW_HEADPHONE_VOLUME | 0x60;
        game[5..7].copy_from_slice(&[40, 60]);
        let route = audio_state(&game, &cfg, true).1;
        for volume in [0, 20] {
            game[4] = volume;
            assert_eq!(&audio_state(&game, &cfg, true).0[4..7], &[volume, 40, 60]);
        }

        cfg.headphone_volume_override = true;
        let (overridden, overridden_route) = audio_state(&game, &cfg, true);
        assert_eq!(overridden_route, route);
        assert_eq!(
            overridden[0] & ALLOW_HEADPHONE_VOLUME,
            ALLOW_HEADPHONE_VOLUME
        );
        assert_eq!(&overridden[4..7], &[127, 40, 60]);
    }
    #[test]
    fn silent_keepalive_is_fixed_size_opus() {
        if let Some(mut e) = LibOpusEncoder::new() {
            assert!(encode_block(&mut e, &vec![0; 2048], audio::route::SPEAKER).is_some());
        }
    }

    struct RecordingSink {
        reports: Mutex<Vec<Vec<u8>>>,
        running: Arc<AtomicBool>,
        session: Arc<AudioSession>,
    }
    impl OutputSink for RecordingSink {
        fn write(&self, data: &[u8]) -> bool {
            let mut r = self.reports.lock().unwrap();
            r.push(data.to_vec());
            let n = r.iter().filter(|r| r.first() == Some(&0x36)).count();
            if data[0] == 0x36 && n == 10 {
                let mut p = [0; 47];
                p[0] = 4;
                p[1] = 12;
                p[10] = 0x21;
                p[46] = 255;
                self.session.update_output(p);
            }
            if n >= 13 {
                self.running.store(false, Ordering::Release);
            }
            true
        }
    }
    #[test]
    fn consecutive_10ms_usb_batches_preserve_rear_channels_across_bluetooth_blocks() {
        if !crate::opus::is_available() {
            return;
        }
        let s = AudioSession::new(4);
        // 原神真实 USB 抓包：每次回调 480 帧/3840B；蓝牙每块消费 512 帧。
        // 检查跨批次拼接，不让帧边界丢数据、交换左右音圈或混入前两路。
        for frame in [
            [20000i16, -20000, 4096, -8192],
            [20000i16, -20000, -4096, 8192],
            [20000i16, -20000, 12288, -16384],
        ] {
            let batch: Vec<i16> = (0..480).flat_map(|_| frame).collect();
            s.pcm.push_bytes(&bytes(&batch), 0);
        }
        let running = Arc::new(AtomicBool::new(true));
        let sink = Arc::new(RecordingSink {
            reports: Mutex::new(vec![]),
            running: running.clone(),
            session: s.clone(),
        });
        spawn_with_sink(s, sink.clone(), running, Config::default())
            .unwrap()
            .join()
            .unwrap();
        let reports = sink.reports.lock().unwrap();
        let combined: Vec<_> = reports.iter().filter(|r| r[0] == 0x36).collect();
        let first: Vec<_> = combined[8][78..142]
            .chunks_exact(2)
            .map(|v| [v[0] as i8, v[1] as i8])
            .collect();
        let second: Vec<_> = combined[9][78..142]
            .chunks_exact(2)
            .map(|v| [v[0] as i8, v[1] as i8])
            .collect();
        // 经过 20 Hz 高通与 900 Hz 抗混叠低通后，三段 10 ms 批次的边界、极性与 1:2 立体声比例仍完整保留。
        assert!(
            first[1..26]
                .iter()
                .all(|&v| v[0] > 0 && v[1] < 0 && (v[1] as i16 + 2 * v[0] as i16).abs() <= 2),
            "unexpected first batch segment: {first:?}"
        );
        assert!(
            first[..30].iter().map(|v| v[0]).max().unwrap_or(0) >= 14,
            "first batch peak too small: {first:?}"
        );
        assert!(
            first[31][0] < -10 && first[31][1] > 20,
            "polarity should flip at frame 30 boundary: {first:?}"
        );
        assert!(
            second[..22]
                .iter()
                .all(|&v| v[0] < 0 && v[1] > 0 && (v[1] as i16 + 2 * v[0] as i16).abs() <= 2),
            "unexpected second batch segment: {second:?}"
        );
        assert!(
            second[30..32].iter().all(|&v| v[0] > 20 && v[1] < -25),
            "third batch should flip strongly back at frame 28 boundary: {second:?}"
        );
    }
    #[test]
    fn short_effect_survives_preroll_and_paused_audio_keeps_trigger_updates() {
        if !crate::opus::is_available() {
            return;
        }
        let s = AudioSession::new(4);
        let running = Arc::new(AtomicBool::new(true));
        let pcm: Vec<i16> = (0..512).flat_map(|_| [1000, 1000, 4096, -8192]).collect();
        s.pcm.push_bytes(&bytes(&pcm), 0);
        let sink = Arc::new(RecordingSink {
            reports: Mutex::new(vec![]),
            running: running.clone(),
            session: s.clone(),
        });
        spawn_with_sink(s.clone(), sink.clone(), running, Config::default())
            .unwrap()
            .join()
            .unwrap();
        let r = sink.reports.lock().unwrap();
        let combined: Vec<_> = r.iter().filter(|r| r[0] == 0x36).collect();
        assert!(combined.len() >= 13);
        assert_eq!(r[0][4 + 1] & 8, 0);
        let idle = combined.last().unwrap();
        assert_eq!(idle[13 + 1] & 4, 0);
        assert!(r.iter().any(|report| report[0] == 0x31
            && report[4] & 4 != 0
            && report[47..50] == [0, 0, 255]));
        let effect: Vec<_> = combined[8][78..142]
            .chunks_exact(2)
            .map(|v| [v[0] as i8, v[1] as i8])
            .collect();
        assert!(
            effect[1..26]
                .iter()
                .all(|&v| v[0] > 0 && v[1] < 0 && (v[1] as i16 + 2 * v[0] as i16).abs() <= 2),
            "unexpected short effect block: {effect:?}"
        );
        assert!(
            effect.iter().map(|v| v[0]).max().unwrap_or(0) >= 14,
            "short effect peak too small: {effect:?}"
        );
        // 短暂欠载推进滤波器衰减后，后续静默帧归零。
        assert!(idle[78..142].iter().all(|&v| v == 0));
        assert_eq!(
            combined[10][13 + 10],
            0x21,
            "无 PCM 时也必须发送新的扳机状态"
        );
        assert_eq!(
            r.iter()
                .filter(|report| report[0] == 0x31 && report[41] & 2 != 0)
                .count(),
            1
        );
        assert!(combined.iter().all(|report| report[14] & 8 == 0));
        for r in combined {
            let end = r.len() - 4;
            assert_eq!(
                u32::from_le_bytes(r[end..].try_into().unwrap()),
                crate::report::bt_output_crc32(&r[..end])
            );
        }
    }

    #[test]
    fn stream_reset_exits_audio_mode_stops_fake_monitor_forwarding_and_reprimes_cleanly() {
        if !crate::opus::is_available() {
            return;
        }
        let session = AudioSession::new(4);
        session.update_output([0; 47]);
        assert_eq!(session.revision.load(Ordering::Relaxed), 1);
        session.bench_warmup.store(0, Ordering::Relaxed);
        let monitor = crate::monitor::Monitor::new();
        monitor.start(100).unwrap();
        monitor.signal(true, true);
        assert!(session.monitor.set(monitor.clone()).is_ok());

        let running = Arc::new(AtomicBool::new(true));
        let sink = Arc::new(PulseSink::default());
        let worker = spawn_with_sink(
            session.clone(),
            sink.clone(),
            running.clone(),
            Config::default(),
        )
        .unwrap();

        let pulse: Vec<i16> = (0..audio::FRAMES_PER_BLOCK)
            .flat_map(|_| [1000i16, 1000, 4096, -8192])
            .collect();
        let raw_pulse = bytes(&pulse);
        session.pcm.push_bytes(&raw_pulse, 0);

        let initial_forwarded = wait_for_output(|| {
            let sent_haptics =
                sink.0.lock().unwrap().iter().any(|r| {
                    r[0] == audio::REPORT_ID_COMBINED && r[78..142].iter().any(|&v| v != 0)
                });
            let mon_ready = {
                let h = monitor.history.lock().unwrap();
                h.last[5] != 0 && h.last[7] != 0
            };
            sent_haptics && mon_ready
        });
        assert!(initial_forwarded);

        // 模拟 USB SET_INTERFACE(1, 0) 流关闭：重置世代并等待单次 0x31 退出音频模式。
        let before_reset_len = sink.0.lock().unwrap().len();
        session.reset();
        monitor.reset();
        let left_audio = wait_for_output(|| {
            sink.0.lock().unwrap()[before_reset_len..]
                .iter()
                .any(|r| r[0] == crate::output::BT_REPORT_ID)
        });
        assert!(left_audio, "stream reset should exit audio mode via 0x31");

        // 等待监视器后台线程排空 reset 前队列，再记录静默空转基线。
        std::thread::sleep(Duration::from_millis(30));
        let paused_report_len = sink.0.lock().unwrap().len();
        let paused_mon_last = {
            let h = monitor.history.lock().unwrap();
            [h.last[5], h.last[6], h.last[7], h.last[8]]
        };

        // 流暂停期间静置 >10 拍：既不能继续发静音 0x36，也不能伪造监视器转发波形。
        for timestamp in 0..30u32 {
            let mut p = [0; 47];
            p[32..36].copy_from_slice(&timestamp.to_le_bytes());
            session.update_output(p);
            std::thread::sleep(Duration::from_millis(4));
        }
        assert_eq!(
            sink.0.lock().unwrap().len(),
            paused_report_len,
            "paused stream after reset must not flood idle 0x36 or 0x31 reports"
        );
        {
            let h = monitor.history.lock().unwrap();
            assert_eq!(
                [h.last[5], h.last[6], h.last[7], h.last[8]],
                paused_mon_last,
                "paused stream after reset must not fabricate forwarded monitor samples"
            );
        }

        // 流暂停期间游戏的扳机状态更新仍应通过 0x31 立即送达，且不切回音频模式。
        let mut trig = [0u8; 47];
        trig[0] = 4;
        trig[10] = 0x21;
        session.update_output(trig);
        let trig_sent = wait_for_output(|| sink.0.lock().unwrap().len() > paused_report_len);
        assert!(trig_sent);
        {
            let reports = sink.0.lock().unwrap();
            let tail = &reports[paused_report_len..];
            assert!(tail.iter().all(|r| r[0] == crate::output::BT_REPORT_ID));
            assert_eq!(tail.last().unwrap()[3 + 10], 0x21);
        }

        // 模拟 USB SET_INTERFACE(1, 1) 恢复流：推送新世代 PCM，必须干净重新 prime 并恢复触觉。
        let before_resume_len = sink.0.lock().unwrap().len();
        session.pcm.push_bytes(&raw_pulse, 1);
        let resumed = wait_for_output(|| {
            let reports = sink.0.lock().unwrap();
            let tail = &reports[before_resume_len..];
            let primed_again = tail.iter().any(|r| r[0] == audio::REPORT_ID_HAPTICS);
            let haptics_again = tail
                .iter()
                .any(|r| r[0] == audio::REPORT_ID_COMBINED && r[78..142].iter().any(|&v| v != 0));
            let mon_resumed = {
                let h = monitor.history.lock().unwrap();
                h.last[5] > paused_mon_last[0] && h.last[7] > paused_mon_last[2]
            };
            primed_again && haptics_again && mon_resumed
        });

        running.store(false, Ordering::Release);
        worker.join().unwrap();
        monitor.stop();
        assert!(
            resumed,
            "stream resume after reset must re-prime and forward haptics"
        );
        let reports = sink.0.lock().unwrap();
        let prime_count = reports
            .iter()
            .filter(|r| r[0] == audio::REPORT_ID_HAPTICS)
            .count();
        assert_eq!(prime_count, 2);
    }

    #[test]
    fn microphone_keepalive_without_source_pcm_does_not_fabricate_monitor_forwarding() {
        if !crate::opus::is_available() {
            return;
        }
        let session = AudioSession::new(4);
        session.bench_warmup.store(0, Ordering::Relaxed);
        let monitor = crate::monitor::Monitor::new();
        monitor.start(100).unwrap();
        monitor.signal(true, true);
        assert!(session.monitor.set(monitor.clone()).is_ok());

        let running = Arc::new(AtomicBool::new(true));
        let sink = Arc::new(PulseSink::default());
        let cfg = Config {
            microphone_enabled: true,
            ..Config::default()
        };
        let worker = spawn_with_sink(session, sink.clone(), running.clone(), cfg).unwrap();

        let keepalives = wait_for_output(|| {
            sink.0
                .lock()
                .unwrap()
                .iter()
                .filter(|r| r[0] == audio::REPORT_ID_COMBINED)
                .count()
                >= 5
        });
        std::thread::sleep(Duration::from_millis(30));
        running.store(false, Ordering::Release);
        worker.join().unwrap();
        let forwarded_last = {
            let h = monitor.history.lock().unwrap();
            [h.last[5], h.last[6], h.last[7], h.last[8]]
        };
        monitor.stop();

        assert!(
            keepalives,
            "microphone mode must still emit 0x36 keepalives"
        );
        assert_eq!(
            forwarded_last, [0; 4],
            "keepalive 0x36 without source PCM must not fabricate forwarded monitor waves"
        );
    }
}

#[cfg(test)]
mod bench {
    //! 量化 0.4.3 音频/震动优化的收益。全部为可重复的本地测量，不需要游戏。
    //!
    //! 每个实验都保留**旧实现的逐字复刻**作为对照组，否则无法回答「省了多少」。
    use super::*;

    fn bytes(p: &[i16]) -> Vec<u8> {
        p.iter().flat_map(|s| s.to_le_bytes()).collect()
    }

    fn ping_pong(frames: usize) -> Vec<i16> {
        (0..frames * 4)
            .map(|i| ((i as f32 * 0.07).sin() * 9000.0) as i16)
            .collect()
    }

    fn percentile(sorted: &[u64], p: f64) -> u64 {
        if sorted.is_empty() {
            return 0;
        }
        let idx = ((sorted.len() - 1) as f64 * p).round() as usize;
        sorted[idx]
    }

    /// 旧实现的取块路径：锁内 \`drain(..n).collect()\`，每次分配一个 Vec。
    impl PcmBuffer {
        fn legacy_take(&self, generation: u64) -> Option<Vec<i16>> {
            let mut q = self.inner.lock().ok()?;
            if generation != q.generation {
                if generation > q.generation {
                    q.clear();
                    q.generation = generation;
                }
                return None;
            }
            let n = audio::FRAMES_PER_BLOCK * self.channels;
            if q.samples.len() < n {
                return None;
            }
            Some(q.samples.drain(..n).collect())
        }
        /// 把队列填到刚好够一次读取，便于逐次测量。
        fn refill(&self, generation: u64) {
            let pcm = ping_pong(audio::FRAMES_PER_BLOCK);
            self.push_bytes(&bytes(&pcm), generation);
        }
    }

    /// 旧实现的下混 + 重采样管线：一次编码要建 6 个 Vec。
    fn legacy_encode(block: &[i16], route: u8) -> Vec<i16> {
        let front: Vec<i16> = if route == audio::route::SPEAKER {
            audio::downmix_4_to_2(block, audio::FRAMES_PER_BLOCK)
        } else {
            block.chunks_exact(4).flat_map(|c| [c[0], c[1]]).collect()
        };
        let left: Vec<i16> = front.chunks_exact(2).map(|c| c[0]).collect();
        let right: Vec<i16> = front.chunks_exact(2).map(|c| c[1]).collect();
        let l = audio::resample_linear(&left, audio::OPUS_FRAMES);
        let r = audio::resample_linear(&right, audio::OPUS_FRAMES);
        (0..audio::OPUS_FRAMES).flat_map(|i| [l[i], r[i]]).collect()
    }

    /// 绕开 libopus，让 E2 只测下混/重采样本身。
    struct FakeEncoder;
    impl OpusEncoder for FakeEncoder {
        fn encode(&mut self, pcm: &[i16], out: &mut [u8; OPUS_BYTES]) -> usize {
            for (i, byte) in out.iter_mut().enumerate() {
                *byte = (pcm[(i * 7) % pcm.len()] >> 8) as u8;
            }
            OPUS_BYTES
        }
        fn reset(&mut self) {}
    }

    /// E1：取块路径。对照 \`legacy_take\`（锁内分配）与 \`read_into\`（复用缓冲）。
    #[test]
    #[ignore = "run release benchmarks explicitly"]
    fn e1_pcm_take_allocation_and_latency() {
        const ITER: usize = 20_000;
        let pcm = PcmBuffer::new(4, 4);
        let mut block = [0i16; audio::FRAMES_PER_BLOCK * 4];

        let ((), legacy_allocs) = crate::alloc_probe::measure(|| {
            for _ in 0..ITER {
                pcm.refill(0);
                assert!(pcm.legacy_take(0).is_some());
            }
        });
        let ((), inplace_allocs) = crate::alloc_probe::measure(|| {
            for _ in 0..ITER {
                pcm.refill(0);
                assert!(pcm.read_into(0, &mut block));
            }
        });

        let mut legacy_ns = Vec::with_capacity(ITER);
        let mut inplace_ns = Vec::with_capacity(ITER);
        for _ in 0..ITER {
            pcm.refill(0);
            let t = Instant::now();
            std::hint::black_box(pcm.legacy_take(0));
            legacy_ns.push(t.elapsed().as_nanos() as u64);
            pcm.refill(0);
            let t = Instant::now();
            std::hint::black_box(pcm.read_into(0, &mut block));
            inplace_ns.push(t.elapsed().as_nanos() as u64);
        }
        legacy_ns.sort_unstable();
        inplace_ns.sort_unstable();
        let legacy_avg = legacy_ns.iter().sum::<u64>() / ITER as u64;
        let inplace_avg = inplace_ns.iter().sum::<u64>() / ITER as u64;
        println!(
            "E1 取块（512 帧 × 4ch，{ITER} 次/路径）\n  \
             legacy_take: 分配 {legacy_allocs} 次（{:.1}/轮），p50 {} ns，p99 {} ns，均值 {legacy_avg} ns\n  \
             read_into  : 分配 {inplace_allocs} 次（{:.1}/轮），p50 {} ns，p99 {} ns，均值 {inplace_avg} ns\n  \
             差值：{:+.1} ns/块（{:.2}%），每次取块少 {:.1} 次分配",
            legacy_allocs as f64 / ITER as f64,
            percentile(&legacy_ns, 0.50),
            percentile(&legacy_ns, 0.99),
            inplace_allocs as f64 / ITER as f64,
            percentile(&inplace_ns, 0.50),
            percentile(&inplace_ns, 0.99),
            inplace_avg as f64 - legacy_avg as f64,
            (inplace_avg as f64 / legacy_avg.max(1) as f64 - 1.0) * 100.0,
            (legacy_allocs as f64 - inplace_allocs as f64) / ITER as f64,
        );
    }

    /// E2：下混/重采样管线。对照旧版 6 个 Vec 与新版栈上单缓冲。
    #[test]
    #[ignore = "run release benchmarks explicitly"]
    fn e2_encode_pipeline_allocation_and_latency() {
        const ITER: usize = 2_000;
        let block = ping_pong(audio::FRAMES_PER_BLOCK);
        let mut front = [0i16; audio::OPUS_FRAMES * 2];

        let ((), legacy_allocs) = crate::alloc_probe::measure(|| {
            for _ in 0..ITER {
                std::hint::black_box(legacy_encode(&block, audio::route::SPEAKER));
            }
        });
        let ((), inplace_allocs) = crate::alloc_probe::measure(|| {
            let mut encoder = FakeEncoder;
            for _ in 0..ITER {
                std::hint::black_box(encode_observed(
                    &mut encoder,
                    &block,
                    audio::route::SPEAKER,
                    1.0,
                    |samples| front[..samples.len()].copy_from_slice(samples),
                ));
            }
        });

        let mut legacy_ns = Vec::with_capacity(ITER);
        let mut inplace_ns = Vec::with_capacity(ITER);
        let mut encoder = FakeEncoder;
        for _ in 0..ITER {
            let t = Instant::now();
            std::hint::black_box(legacy_encode(&block, audio::route::SPEAKER));
            legacy_ns.push(t.elapsed().as_nanos() as u64);
            let t = Instant::now();
            std::hint::black_box(encode_observed(
                &mut encoder,
                &block,
                audio::route::SPEAKER,
                1.0,
                |samples| front[..samples.len()].copy_from_slice(samples),
            ));
            inplace_ns.push(t.elapsed().as_nanos() as u64);
        }
        legacy_ns.sort_unstable();
        inplace_ns.sort_unstable();
        let legacy_avg = legacy_ns.iter().sum::<u64>() / ITER as u64;
        let inplace_avg = inplace_ns.iter().sum::<u64>() / ITER as u64;
        println!(
            "E2 编码管线下混/重采样（512→480 帧，{ITER} 次/路径）\n  \
             legacy 6×Vec : 分配 {legacy_allocs} 次（{:.1}/轮），p50 {} ns，p99 {} ns，均值 {legacy_avg} ns\n  \
             encode_observed: 分配 {inplace_allocs} 次（{:.1}/轮），p50 {} ns，p99 {} ns，均值 {inplace_avg} ns\n  \
             差值：{:+.1} ns/块（{:.2}%），每块少 {:.1} 次分配",
            legacy_allocs as f64 / ITER as f64,
            percentile(&legacy_ns, 0.50),
            percentile(&legacy_ns, 0.99),
            inplace_allocs as f64 / ITER as f64,
            percentile(&inplace_ns, 0.50),
            percentile(&inplace_ns, 0.99),
            inplace_avg as f64 - legacy_avg as f64,
            (inplace_avg as f64 / legacy_avg.max(1) as f64 - 1.0) * 100.0,
            (legacy_allocs as f64 - inplace_allocs as f64) / ITER as f64,
        );
    }

    struct QuietSink;
    impl OutputSink for QuietSink {
        fn write(&self, _report: &[u8]) -> bool {
            true
        }
    }

    /// 跑一段输出循环，收集唤醒迟到样本（毫秒级节拍，跑 seconds 秒）。
    /// 返回 (样本, MMCSS 是否真的注册成功)。
    fn sample_wakes(multimedia: bool, seconds: f64) -> (Vec<u32>, bool) {
        let running = Arc::new(AtomicBool::new(true));
        let s = AudioSession::new(4);
        s.bench_wakes
            .set(Mutex::new(Vec::with_capacity(256)))
            .unwrap();
        let sink = Arc::new(QuietSink);
        let mut cfg = Config::default();
        cfg.multimedia_priority = multimedia;
        let handle = spawn_with_sink(s.clone(), sink, running.clone(), cfg).unwrap();
        std::thread::sleep(std::time::Duration::from_secs_f64(seconds));
        running.store(false, Ordering::Release);
        handle.join().unwrap();
        let active = s.stats.mmcss_active.load(Ordering::Relaxed);
        let wakes = std::mem::take(&mut *s.bench_wakes.get().unwrap().lock().unwrap());
        (wakes, active)
    }

    /// CPU 争用：占满除两个核之外的所有核，模拟游戏加合成器的负载。
    struct Load {
        stop: Arc<AtomicBool>,
        threads: Vec<std::thread::JoinHandle<()>>,
    }
    impl Load {
        fn start() -> Self {
            let n = std::thread::available_parallelism()
                .map(|v| v.get().saturating_sub(2).clamp(1, 16))
                .unwrap_or(4);
            let stop = Arc::new(AtomicBool::new(false));
            let mut threads = Vec::new();
            for i in 0..n {
                let stop = stop.clone();
                threads.push(
                    std::thread::Builder::new()
                        .name(format!("bench-load-{i}"))
                        .spawn(move || {
                            let mut x = 0u64;
                            while !stop.load(Ordering::Relaxed) {
                                for _ in 0..10_000 {
                                    x = x.wrapping_mul(6364136223846793005).wrapping_add(1);
                                }
                                std::hint::black_box(x);
                            }
                        })
                        .unwrap(),
                );
            }
            Self { stop, threads }
        }
    }
    impl Drop for Load {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Release);
            for t in self.threads.drain(..) {
                let _ = t.join();
            }
        }
    }

    /// 汇总一组唤醒样本。
    fn summarize(
        label: &'static str,
        multimedia: bool,
        runs: usize,
        seconds: f64,
    ) -> (&'static str, bool, usize, u64, u64, u64, u64, usize) {
        let mut all = Vec::new();
        let mut active = false;
        for _ in 0..runs {
            let (mut samples, registered) = sample_wakes(multimedia, seconds);
            active |= registered;
            if samples.len() > 5 {
                samples.drain(..5);
            }
            all.extend(samples);
        }
        all.sort_unstable();
        let values: Vec<u64> = all.iter().map(|&x| x as u64).collect();
        let late = values.iter().filter(|&&v| v > 5_000).count();
        (
            label,
            active,
            values.len(),
            percentile(&values, 0.50),
            percentile(&values, 0.95),
            percentile(&values, 0.99),
            values.last().copied().unwrap_or(0),
            late,
        )
    }

    /// E3：MMCSS 开关对输出线程唤醒迟到的影响。
    ///
    /// 空载时线程几乎全程睡在定时器上，看不出差别；真正要回答的是游戏
    /// 占满 CPU 时唤醒会不会迟到，所以空载与满载都要测。
    #[test]
    #[ignore = "run release benchmarks explicitly"]
    fn e3_mmcss_wake_jitter() {
        const RUNS: usize = 3;
        let mut rows = vec![
            summarize("空载 / MMCSS=off", false, RUNS, 2.0),
            summarize("空载 / MMCSS=on ", true, RUNS, 2.0),
        ];
        {
            let _load = Load::start();
            std::thread::sleep(std::time::Duration::from_millis(300));
            rows.push(summarize("满载 / MMCSS=off", false, RUNS, 2.0));
            rows.push(summarize("满载 / MMCSS=on ", true, RUNS, 2.0));
        }
        let mut report = String::new();
        for (label, active, n, p50, p95, p99, max, late) in rows {
            report.push_str(&format!(
                "  {label}（MMCSS {}）样本 {n:>5}：p50 {p50} µs，p95 {p95} µs，p99 {p99} µs，最大 {max} µs，超 5 ms {late} 次\n",
                if active { "已生效" } else { "未生效" }
            ));
        }
        println!("E3 输出线程唤醒迟到（µs，2 s × 3 次运行，剔除前 5 块）\n{report}");
    }

    /// E6：缓冲块数作为「队列容量上限」的代价。
    ///
    /// 用户指南旧版建议调到 64 块。这里模拟积压：一口气塞进 100 块数据，
    /// 再看积压排空时最先被播放的那块有多旧、丢了多少块。
    #[test]
    #[ignore = "run release benchmarks explicitly"]
    fn e6_buffer_depth_and_staleness() {
        const BURST: u32 = 100;
        let mut report = String::new();
        for blocks in [4usize, 16, 64] {
            let pcm = PcmBuffer::new(blocks, 4);
            for tag in 0..BURST {
                let mut block = vec![0i16; audio::FRAMES_PER_BLOCK * 4];
                block[0] = tag as i16;
                pcm.push_bytes(&bytes(&block), 0);
            }
            let dropped = pcm.overflow_drops.load(Ordering::Relaxed);
            let mut out = [0i16; audio::FRAMES_PER_BLOCK * 4];
            let mut delivered = 0;
            let mut first_tag = None;
            while pcm.read_into(0, &mut out) {
                if first_tag.is_none() {
                    first_tag = Some(out[0]);
                }
                delivered += 1;
            }
            let stale_blocks = first_tag.map(|t| BURST - t as u32).unwrap_or(0);
            let stale_ms = stale_blocks as f64 * 512.0 / 48.0;
            report.push_str(&format!(
                "  {blocks:>3} 块（容量 {:>6} 样本）：保住 {delivered:>3} 块，丢 {dropped:>3} 块，\
                 最旧的可播放数据落后 {stale_blocks} 块 ≈ {:.0} ms\n",
                pcm.limit, stale_ms
            ));
        }
        println!("E6 积压时缓冲容量的代价（一次塞入 {BURST} 块）\n{report}");
    }

    /// 记录每个输出块到达 sink 的时刻与触觉内容，供 E5 计算脉冲延迟。
    struct TraceSink {
        running: Arc<AtomicBool>,
        writes: Mutex<Vec<(Instant, bool)>>,
        limit: usize,
    }
    impl OutputSink for TraceSink {
        fn write(&self, report: &[u8]) -> bool {
            // 只看 0x36 合并报告：0x32 prime 报告尾部是 CRC，会被误判成触觉。
            let nonzero = report.len() >= 78 + HAPTICS_BYTES
                && report[0] == audio::REPORT_ID_COMBINED
                && report[78..78 + HAPTICS_BYTES].iter().any(|&v| v != 0);
            let mut writes = self.writes.lock().unwrap();
            writes.push((Instant::now(), nonzero));
            if writes.len() >= self.limit {
                self.running.store(false, Ordering::Release);
            }
            true
        }
    }

    /// E5：预热代价。1 块短脉冲在预热 8 块 / 0 块下，多久到达 sink、还剩几个非零块。
    #[test]
    #[ignore = "run release benchmarks explicitly"]
    fn e5_warmup_blocks_gate_short_haptics() {
        if !crate::opus::is_available() {
            eprintln!("E5 跳过：libopus 不可用");
            return;
        }
        let mut report = String::new();
        for warmup in [8u8, 0u8] {
            let s = AudioSession::new(4);
            s.bench_warmup.store(warmup, Ordering::Relaxed);
            let running = Arc::new(AtomicBool::new(true));
            let pulse: Vec<i16> = (0..audio::FRAMES_PER_BLOCK)
                .flat_map(|_| [1000i16, 1000, 4096, -8192])
                .collect();
            let sink = Arc::new(TraceSink {
                running: running.clone(),
                writes: Mutex::new(Vec::with_capacity(64)),
                limit: 40,
            });
            let pushed = Instant::now();
            s.pcm.push_bytes(&bytes(&pulse), 0);
            spawn_with_sink(s.clone(), sink.clone(), running, Config::default())
                .unwrap()
                .join()
                .unwrap();
            let writes = sink.writes.lock().unwrap();
            let first_nonzero = writes
                .iter()
                .find(|(_, nonzero)| *nonzero)
                .map(|(at, _)| at.duration_since(pushed).as_secs_f64() * 1000.0);
            let nonzero_blocks = writes.iter().filter(|(_, n)| *n).count();
            report.push_str(&format!(
                "  预热 {warmup} 块：首个非零触觉块 {:?} ms，非零块 {nonzero_blocks} 个\n",
                first_nonzero.map(|v| (v * 100.0).round() / 100.0)
            ));
            assert_eq!(nonzero_blocks, 1);
        }
        println!("E5 短震动首下延迟（1 块脉冲，相对推送时刻）\n{report}");
    }
}
