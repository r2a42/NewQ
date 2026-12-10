//! A shader cue as it plays (`show::shader`, drawn by `crate::shader`): it
//! is held like a picture (`ActiveKind::Image` with a `ShaderPlay`), its
//! file read on a thread when it starts, and each tick its uniforms are set
//! from the cue's own time (at its speed), its display's size and its
//! parameters, which a fade cue moves (`FadeCue::shader`). The time is the
//! cue's, never the wall clock's, so on a show network each computer draws
//! the same picture at the same moment of the cue (R21: from its own copy of
//! the file and its own clock; nothing waits for the primary).

use super::{Engine, Param, PrepSig, Prepared, PreparedKind};
use crate::shader::ShaderSource;
use crate::show::shader::{ParamValue, ShaderCue, UNIFORM_BYTES, uniform_bytes};
use crate::show::{Cue, Curve};
use crossbeam_channel::Receiver;
use std::collections::BTreeMap;
use std::sync::Arc;

/// The largest side a shader's picture is drawn at.
const MOST_SIDE: u32 = 4096;

/// A shader cue's picture, as the app draws it.
pub struct ShaderPlay {
    /// The program, once the file has been read.
    pub source: Option<Arc<ShaderSource>>,
    loader: Option<Receiver<Result<ShaderSource, String>>>,
    /// The size to draw at: its display's.
    pub size: (u32, u32),
    /// What the shader is given this tick.
    pub uniforms: [u8; UNIFORM_BYTES],
    /// Counts changes to `uniforms` and `size`: the app draws again when it moves.
    pub frame: u64,
    /// Parameters a fade cue has taken over, by name (each of four numbers),
    /// with the cue's own value when it did: once the fade is done and the
    /// cue's own value is changed (on its page), the cue's is used again.
    live: BTreeMap<String, ([Param; 4], [f32; 4])>,
    /// Fades fired before the file was read, applied once it is (`poll`).
    pending: Vec<PendingFade>,
    /// Its compile error has been told.
    pub(super) told: bool,
}

impl ShaderPlay {
    pub(super) fn new(loader: Receiver<Result<ShaderSource, String>>) -> ShaderPlay {
        ShaderPlay {
            source: None,
            loader: Some(loader),
            size: (2, 2),
            uniforms: [0u8; UNIFORM_BYTES],
            frame: 0,
            live: BTreeMap::new(),
            pending: Vec::new(),
            told: false,
        }
    }

    /// One already read, with these uniforms, for the app's tests.
    #[cfg(test)]
    pub fn for_test(
        source: Arc<ShaderSource>,
        size: (u32, u32),
        uniforms: [u8; UNIFORM_BYTES],
        frame: u64,
    ) -> ShaderPlay {
        let (_, rx) = crossbeam_channel::bounded(1);
        ShaderPlay {
            source: Some(source),
            size,
            uniforms,
            frame,
            ..ShaderPlay::new(rx)
        }
    }

    /// The file, if it has been read since the last call; an error if it
    /// can't be.
    pub(super) fn poll(&mut self) -> Result<(), String> {
        if let Some(rx) = &self.loader
            && let Ok(result) = rx.try_recv()
        {
            self.loader = None;
            self.source = Some(Arc::new(result?));
            // A fade fired meanwhile goes from here.
            for f in std::mem::take(&mut self.pending) {
                self.fade(&f.to, &f.values, f.duration, f.curve, f.clock);
            }
        }
        Ok(())
    }

    /// Set the uniforms for shader time `time` at `speed`, on a display of
    /// `size`, with the cue's values `values` (a fade's where it has taken
    /// one over).
    pub(super) fn set(
        &mut self,
        time: f64,
        speed: f64,
        size: (u32, u32),
        values: &BTreeMap<String, ParamValue>,
    ) {
        let Some(src) = &self.source else {
            return;
        };
        let scale = (f64::from(MOST_SIDE) / f64::from(size.0.max(size.1).max(1))).min(1.0);
        let size = (
            ((f64::from(size.0) * scale) as u32).max(2),
            ((f64::from(size.1) * scale) as u32).max(2),
        );
        // A fade that is over lets go of its parameter once the cue's own
        // value is changed (edited on the cue's page while it plays).
        self.live.retain(|name, (p, base)| {
            let own = src
                .decls
                .iter()
                .find(|d| &d.name == name)
                .map(|d| d.value_in(values).as_vec4());
            p.iter().any(Param::ramping) || own.is_none_or(|own| own == *base)
        });
        let params: Vec<[f32; 4]> = src
            .decls
            .iter()
            .map(|d| match self.live.get(&d.name) {
                Some((p, _)) => [p[0].value, p[1].value, p[2].value, p[3].value],
                None => d.value_in(values).as_vec4(),
            })
            .collect();
        let u = uniform_bytes(time as f32, speed as f32, size, &params);
        if u != self.uniforms || size != self.size {
            self.uniforms = u;
            self.size = size;
            self.frame += 1;
        }
    }

    /// A fade cue moves these parameters to these values over `duration`,
    /// from where they are now (`values`: the cue's own).
    pub(super) fn fade(
        &mut self,
        to: &BTreeMap<String, ParamValue>,
        values: &BTreeMap<String, ParamValue>,
        duration: f64,
        curve: Curve,
        clock: Option<(u64, f64)>,
    ) -> bool {
        let Some(src) = &self.source else {
            // Not read yet: kept, and started once it is (`poll`).
            self.pending.push(PendingFade {
                to: to.clone(),
                values: values.clone(),
                duration,
                curve,
                clock,
            });
            return true;
        };
        let mut any = false;
        for d in &src.decls {
            let Some(target) = to.get(&d.name).filter(|v| v.same_kind(d.default_value())) else {
                continue;
            };
            let own = d.value_in(values).as_vec4();
            let (p, base) = self
                .live
                .entry(d.name.clone())
                .or_insert_with(|| (own.map(Param::new), own));
            *base = own;
            for (k, v) in target.as_vec4().iter().enumerate() {
                if v.is_finite() {
                    p[k].ramp_to(*v, duration, curve);
                    p[k].follow(clock);
                }
            }
            any = true;
        }
        any
    }

    /// Move the fades on by `dt` (or their timeline's clocks).
    pub(super) fn step(&mut self, dt: f64, clocks: &super::ClockSteps) {
        for (p, _) in self.live.values_mut() {
            for v in p.iter_mut() {
                v.step(dt, clocks);
            }
        }
    }
}

/// A fade cue fired at a shader cue whose file hasn't been read yet.
struct PendingFade {
    to: BTreeMap<String, ParamValue>,
    values: BTreeMap<String, ParamValue>,
    duration: f64,
    curve: Curve,
    clock: Option<(u64, f64)>,
}

impl Engine {
    /// Read a shader cue's file on a thread (it may be on a share that
    /// hangs). On a show network the file is reached only through the store
    /// (`local_file`): one still on its way can't be played yet (R20).
    pub(super) fn prepare_shader(&self, cue: &Cue, s: &ShaderCue) -> Result<Prepared, String> {
        let m = &s.media;
        if m.file.as_os_str().is_empty() {
            return Err("no shader file chosen".into());
        }
        let file = match self.local_file(&m.file) {
            crate::net::media::Local::Here(f) => f,
            _ => return Err("its shader file isn't on this computer yet".into()),
        };
        let (tx, rx) = crossbeam_channel::bounded(1);
        std::thread::Builder::new()
            .name("shader-read".into())
            .spawn(move || {
                let _said = crate::crash::OnPanic(|| log::warn!("reading a shader stopped"));
                let _ = tx.send(ShaderSource::read(&file));
            })
            .map_err(|e| format!("{e}"))?;
        Ok(Prepared {
            cue_id: cue.id,
            pass_len: None,
            course: None,
            speed: m.speed_map(),
            sig: PrepSig {
                media: m.clone(),
                size: self.output_size(m.output),
                camera: None,
                deep: false,
            },
            kind: PreparedKind::Shader(rx),
            duration: m.end.filter(|d| *d > 0.0),
            warning: None,
            t0: 0.0,
            file_from: 0.0,
            shift: 0.0,
            lead: 0.0,
        })
    }
}
