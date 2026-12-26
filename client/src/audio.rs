//! PCM16 mixer. Commands cross a bounded queue. Decoding the file structure,
//! world queries and allocation all happen outside the device callback.
mod output;
use crossbeam_queue::ArrayQueue;
use engine_core::binary::{Reader, invalid};
pub use output::Output;
use std::{
    io::Result,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
};

#[derive(Clone, Copy, Debug)]
pub struct Clip<'a> {
    pcm: &'a [u8],
    channels: usize,
    rate: u32,
}
impl<'a> Clip<'a> {
    /// Borrow the PCM payload without converting the whole bank to f32.
    pub fn wav(bytes: &'a [u8]) -> Result<Self> {
        let mut r = Reader(bytes);
        if r.take(4)? != b"RIFF" || r.u32()? as usize != r.0.len() || r.take(4)? != b"WAVE" {
            return Err(invalid("invalid RIFF/WAVE header"));
        }
        let mut format = None;
        let mut data = None;
        while !r.0.is_empty() {
            let id = r.take(4)?;
            let len = r.u32()? as usize;
            let block = r.take(len)?;
            r.take(len & 1)?;
            match id {
                b"fmt " => {
                    let mut f = Reader(block);
                    if format.is_some() || f.u16()? != 1 {
                        return Err(invalid("expected PCM format"));
                    }
                    let channels = f.u16()?;
                    let rate = f.u32()?;
                    let bytes_per_second = f.u32()?;
                    let stride = f.u16()?;
                    if !(1..=2).contains(&channels)
                        || rate == 0
                        || stride != channels * 2
                        || rate.checked_mul(stride.into()) != Some(bytes_per_second)
                        || f.u16()? != 16
                    {
                        return Err(invalid("expected mono or stereo PCM16"));
                    }
                    format = Some((channels as usize, rate));
                }
                b"data" if data.is_some() => return Err(invalid("multiple WAV data chunks")),
                b"data" => data = Some(block),
                _ => {}
            }
        }
        let (channels, rate) = format.ok_or_else(|| invalid("missing WAV format"))?;
        let pcm = data.ok_or_else(|| invalid("missing WAV data"))?;
        if pcm.is_empty() || !pcm.len().is_multiple_of(2 * channels) {
            return Err(invalid("incomplete PCM frame"));
        }
        Ok(Self {
            pcm,
            channels,
            rate,
        })
    }
    pub fn frames(self) -> usize {
        self.pcm.len() / (self.channels * 2)
    }
    pub fn sample_rate(self) -> u32 {
        self.rate
    }
    fn frame(self, i: usize) -> [f32; 2] {
        let at = |n| i16::from_le_bytes([self.pcm[n], self.pcm[n + 1]]) as f32 / 32768.;
        let start = i * self.channels * 2;
        let left = at(start);
        [
            left,
            if self.channels == 1 {
                left
            } else {
                at(start + 2)
            },
        ]
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spatial {
    pub gain: [f32; 2],
    pub cutoff_hz: f32,
}
impl Spatial {
    pub fn centered(gain: f32) -> Self {
        Self {
            gain: [gain; 2],
            cutoff_hz: 20000.,
        }
    }
    fn valid(self) -> bool {
        self.gain.iter().all(|v| v.is_finite() && *v >= 0.)
            && self.cutoff_hz.is_finite()
            && self.cutoff_hz > 0.
    }
    fn alpha(self, rate: f32) -> f32 {
        if self.cutoff_hz >= 16000. {
            1.
        } else {
            1. / (1. + rate / (std::f32::consts::TAU * self.cutoff_hz))
        }
    }
}

#[derive(Clone, Copy)]
enum Command {
    Play(usize, Spatial, f32, bool),
    Adjust(usize, Spatial),
    Stop(usize),
}
struct Shared {
    commands: ArrayQueue<Command>,
    playing: Box<[AtomicBool]>,
    volumes: Box<[AtomicU32]>,
    failed: AtomicBool,
}

#[derive(Clone)]
pub struct Control(Arc<Shared>);
impl Control {
    /// Playback status at the end of the last device callback.
    pub fn is_playing(&self, id: usize) -> bool {
        self.0
            .playing
            .get(id)
            .is_some_and(|p| p.load(Ordering::Relaxed))
    }
    pub fn failed(&self) -> bool {
        self.0.failed.load(Ordering::Relaxed)
    }
    fn send(&self, id: usize, cmd: Command) -> bool {
        id < self.0.playing.len() && !self.failed() && self.0.commands.push(cmd).is_ok()
    }
    /// Returns false for invalid parameters or when the command queue is full.
    pub fn play(&self, id: usize, s: Spatial, pitch: f32, looping: bool) -> bool {
        s.valid()
            && pitch.is_finite()
            && pitch > 0.
            && self.send(id, Command::Play(id, s, pitch, looping))
    }
    pub fn adjust(&self, id: usize, s: Spatial) -> bool {
        s.valid() && self.send(id, Command::Adjust(id, s))
    }
    pub fn stop(&self, id: usize) -> bool {
        self.send(id, Command::Stop(id))
    }
    pub fn volume(&self, id: usize, gain: f32) -> bool {
        let Some(v) = self.0.volumes.get(id) else {
            return false;
        };
        if !gain.is_finite() {
            return false;
        }
        v.store(gain.clamp(0., 1.).to_bits(), Ordering::Relaxed);
        true
    }
}

#[derive(Clone, Copy)]
struct Voice {
    id: usize,
    cursor: f64,
    pitch: f32,
    looping: bool,
    gain: [f32; 2],
    target: Spatial,
    filtered: [f32; 2],
}

pub struct Mixer<'a, const N: usize = 16> {
    clips: Vec<Clip<'a>>,

    voices: [Option<Voice>; N],
    shared: Arc<Shared>,
}
impl<'a, const N: usize> Mixer<'a, N> {
    pub fn new(clips: Vec<Clip<'a>>) -> (Control, Self) {
        let shared = Arc::new(Shared {
            commands: ArrayQueue::new(256),
            playing: (0..clips.len()).map(|_| AtomicBool::new(false)).collect(),
            volumes: (0..clips.len())
                .map(|_| AtomicU32::new(1f32.to_bits()))
                .collect(),
            failed: AtomicBool::new(false),
        });
        (
            Control(shared.clone()),
            Self {
                clips,
                voices: [None; N],
                shared,
            },
        )
    }
    fn apply(&mut self, cmd: Command) {
        match cmd {
            Command::Play(id, target, pitch, looping) => {
                if looping && self.voices.iter().flatten().any(|v| v.id == id) {
                    return;
                }
                let mut slot = None;
                let mut farthest = -1.;
                for (i, v) in self.voices.iter().enumerate() {
                    let Some(v) = v else {
                        slot = Some(i);
                        break;
                    };
                    if !v.looping && v.cursor > farthest {
                        slot = Some(i);
                        farthest = v.cursor;
                    }
                }
                if let Some(i) = slot {
                    self.voices[i] = Some(Voice {
                        id,
                        target,
                        pitch,
                        looping,
                        cursor: 0.,
                        filtered: [0.; 2],
                        gain: target.gain.map(|x| {
                            x * f32::from_bits(self.shared.volumes[id].load(Ordering::Relaxed))
                        }),
                    });
                }
            }
            Command::Stop(id) => {
                for slot in &mut self.voices {
                    if slot.is_some_and(|v| v.id == id) {
                        *slot = None
                    }
                }
            }
            Command::Adjust(id, s) => {
                for v in self.voices.iter_mut().flatten() {
                    if v.id == id && v.looping {
                        v.target = s;
                    }
                }
            }
        }
    }

    /// Fill stereo frames. Also usable for offline renders without a device.
    pub fn render(&mut self, rate: u32, out: &mut [[f32; 2]]) {
        out.fill([0.; 2]);
        if rate == 0 || out.is_empty() {
            return;
        }
        for _ in 0..self.shared.commands.capacity() {
            let Some(cmd) = self.shared.commands.pop() else {
                break;
            };
            self.apply(cmd);
        }
        for slot in &mut self.voices {
            let Some(v) = slot else { continue };
            let clip = self.clips[v.id];
            let frames = clip.frames();
            let step = v.pitch as f64 * clip.rate as f64 / rate as f64;
            let alpha = v.target.alpha(rate as f32);
            let end = v
                .target
                .gain
                .map(|g| g * f32::from_bits(self.shared.volumes[v.id].load(Ordering::Relaxed)));
            let delta: [f32; 2] = std::array::from_fn(|i| (end[i] - v.gain[i]) / out.len() as f32);
            for frame in out.iter_mut() {
                let index = v.cursor as usize;
                let mut sample = clip.frame(index);
                let frac = v.cursor.fract() as f32;
                if frac != 0. {
                    let next = if index + 1 < frames {
                        index + 1
                    } else if v.looping {
                        0
                    } else {
                        index
                    };
                    let b = clip.frame(next);
                    for i in 0..2 {
                        sample[i] += frac * (b[i] - sample[i]);
                    }
                }
                for i in 0..2 {
                    v.gain[i] += delta[i];
                    if alpha < 0.999 {
                        v.filtered[i] += alpha * (sample[i] - v.filtered[i]);
                        sample[i] = v.filtered[i];
                    }
                    frame[i] += sample[i] * v.gain[i];
                }
                v.cursor += step;
                if v.cursor >= frames as f64 {
                    if !v.looping {
                        break;
                    }
                    v.cursor %= frames as f64;
                }
            }
            v.gain = end;
            if v.cursor >= frames as f64 {
                *slot = None;
            }
        }
        for x in out.iter_mut().flatten() {
            if x.abs() > 1. {
                let excess = x.abs() - 1.;
                *x = (1. + excess / (1. + excess)).copysign(*x);
            }
        }
        for (i, p) in self.shared.playing.iter().enumerate() {
            p.store(
                self.voices.iter().flatten().any(|v| v.id == i),
                Ordering::Relaxed,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn wav() -> Vec<u8> {
        let mut b = b"RIFF\0\0\0\0WAVEJUNK\x01\0\0\0a\0fmt \x10\0\0\0\x01\0\x01\0".to_vec();
        b.extend(8000u32.to_le_bytes());
        b.extend(16000u32.to_le_bytes());
        b.extend(b"\x02\0\x10\0data\x04\0\0\0\0\0\0\x40");
        let n = (b.len() - 8) as u32;
        b[4..8].copy_from_slice(&n.to_le_bytes());
        b
    }

    #[test]
    fn padded_unknown_chunk_and_resampling() {
        let bytes = wav();
        let clip = Clip::wav(&bytes).unwrap();
        let (c, mut mixer) = Mixer::<1>::new(vec![clip]);
        assert_eq!(clip.frames(), 2);
        let mut frames = [[0.; 2]; 6];
        c.play(0, Spatial::centered(1.), 1., true);
        mixer.render(16000, &mut frames);
        assert_eq!(
            frames,
            [[0.; 2], [0.25; 2], [0.5; 2], [0.25; 2], [0.; 2], [0.25; 2]]
        );
        assert!(c.is_playing(0));
        c.stop(0);
        mixer.render(8000, &mut frames);
        assert_eq!(frames, [[0.; 2]; 6]);
        for i in 0..bytes.len() {
            assert!(Clip::wav(&bytes[..i]).is_err());
        }
        for i in [0, 8, 16, 26, 30, 32, 34, 38, 42, 44, 50] {
            let mut bad = bytes.clone();
            bad[i] ^= 7;
            assert!(Clip::wav(&bad).is_err(), "byte {i}");
        }
    }

    #[test]
    fn loop_protection_filter_gain_ramp_and_backpressure() {
        let clip = Clip {
            pcm: &[0, 64, 0, 192],
            channels: 2,
            rate: 44100,
        };
        let (c, mut mixer) = Mixer::<1>::new(vec![clip; 2]);
        assert!(!c.play(0, Spatial::centered(1.), f32::NAN, false));
        assert!(!c.play(2, Spatial::centered(1.), 1., false));
        c.play(0, Spatial::centered(1.), 1., true);
        c.play(1, Spatial::centered(1.), 1., false);
        let mut frames = [[0.; 2]; 2];
        mixer.render(44100, &mut frames);
        assert_eq!(frames, [[0.5, -0.5]; 2]);
        c.volume(0, 0.);
        mixer.render(44100, &mut frames);
        assert_eq!(frames, [[0.25, -0.25], [0., 0.]]);
        c.stop(0);
        c.play(
            1,
            Spatial {
                gain: [1., 0.],
                cutoff_hz: 1000.,
            },
            1.,
            false,
        );
        mixer.render(44100, &mut frames);
        assert!(frames[0][0] > 0. && frames[0][0] < 0.1);
        assert_eq!(frames[0][1], 0.);
        assert!(!c.is_playing(1));
        for _ in 0..256 {
            assert!(c.stop(0));
        }
        assert!(!c.stop(0));
    }
}
