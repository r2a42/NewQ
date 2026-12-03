//! Shader cues' pictures (`show::shader`), drawn on the graphics card by a
//! thread of their own: no shader is ever compiled or drawn on the main loop
//! or on an output's render thread.
//!
//! A shader's text is checked by naga (WGSL's parser and validator, the one
//! wgpu uses) before the card is given it, so a mistake is told in words
//! with the line of the file it is on (`check`); what naga passes is made
//! into a pipeline inside error scopes, so a card that still refuses it is
//! told the same way, never a panic. A shader that fails draws nothing: its
//! layer is never filled, and so never shown. What it was found to be is
//! kept by the text's id (`status`) for the cue's page and the engine's
//! message.
//!
//! Each draw is into the layer's own texture (`LayerTexture::new_target`,
//! RGBA at the display's size), submitted through `Gpu::submit`, then marked
//! drawn (which moves its stamp, so the outputs show the new picture). Draws
//! asked for faster than they are done are merged: the newest for each
//! texture wins. What can't be stopped: a shader that loops without end
//! holds up the graphics card itself (the system resets it after a couple of
//! seconds), as a shader in any program would.

use crate::gpu::{Gpu, LayerTexture};
use crate::show::shader::{self, ParamDecl, UNIFORM_BYTES};
use crossbeam_channel::{Receiver, Sender, unbounded};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

/// A shader file's text made ready to compile: the whole program, its
/// parameters, and an id (the program's hash) its compiled form is kept by.
#[derive(Debug)]
pub struct ShaderSource {
    pub id: u64,
    pub program: String,
    pub decls: Vec<ParamDecl>,
    /// Lines NewQ put before the file's text.
    pub offset: usize,
    /// Parameter lines that couldn't be read.
    pub warnings: Vec<String>,
}

impl ShaderSource {
    pub fn from_text(text: &str) -> ShaderSource {
        use std::hash::{Hash, Hasher};
        let (decls, warnings) = shader::declared(text);
        let program = shader::program(text, &decls);
        let mut h = std::collections::hash_map::DefaultHasher::new();
        program.hash(&mut h);
        ShaderSource {
            id: h.finish(),
            offset: shader::prelude_lines(&decls),
            program,
            decls,
            warnings,
        }
    }

    /// Read a shader file (on a thread: it may be on a share that hangs). A
    /// file over `MAX_FILE` is refused, read no further.
    pub fn read(path: &std::path::Path) -> Result<ShaderSource, String> {
        use std::io::Read;
        let can_t = |e: std::io::Error| format!("can't read {}: {e}", path.display());
        let mut text = String::new();
        std::fs::File::open(path)
            .map_err(can_t)?
            .take(MAX_FILE + 1)
            .read_to_string(&mut text)
            .map_err(can_t)?;
        if text.len() as u64 > MAX_FILE {
            return Err(format!(
                "{} is over 1 MB: a shader is a short text file (is it the right file?)",
                path.display()
            ));
        }
        Ok(ShaderSource::from_text(&text))
    }
}

/// The largest shader file read (1 MB).
pub const MAX_FILE: u64 = 1 << 20;

/// What a program that was drawing when the graphics card was lost is said
/// to have done. It isn't compiled or drawn again in this run (`compile`),
/// so a shader that hangs the card can't take it down over and over.
pub const STOPPED_THE_CARD: &str = "it stopped the graphics card (the card was lost while it drew), so it isn't drawn again \
     until NewQ is started again";

/// After a batch of draws: if the card was lost (`lost`) or never finished
/// it (`finished` false), every program in it is marked as having stopped
/// the card. True if they were.
fn after_batch(lost: bool, finished: bool, ids: &[u64]) -> bool {
    if lost || !finished {
        for id in ids {
            set_status(*id, Err(STOPPED_THE_CARD.into()));
        }
        return true;
    }
    false
}

/// What is known of each program by its id: compiled and drawing (`Ok`), or
/// why not, in words.
static STATUS: Mutex<Option<HashMap<u64, Result<(), String>>>> = Mutex::new(None);

fn set_status(id: u64, s: Result<(), String>) {
    STATUS.lock().get_or_insert_with(HashMap::new).insert(id, s);
}

/// Whether program `id` compiled (None: not tried yet).
pub fn status(id: u64) -> Option<Result<(), String>> {
    STATUS.lock().as_ref()?.get(&id).cloned()
}

/// Check a program as the card will be given it: parsed and validated by
/// naga. The error is in words, with its line in the file's own numbering.
pub fn check(src: &ShaderSource) -> Result<(), String> {
    use wgpu::naga;
    let at = |line: Option<u32>| match line {
        Some(l) if l as usize > src.offset => {
            format!("line {}: ", l as usize - src.offset)
        }
        _ => String::new(),
    };
    let module = naga::front::wgsl::parse_str(&src.program).map_err(|e| {
        // The first label with a place in the text.
        let line = e
            .labels()
            .find(|(span, _)| span.to_range().is_some())
            .map(|(span, _)| span.location(&src.program).line_number);
        let words = if e.message().contains("shade") && e.message().contains("no definition") {
            "the file has no fn shade(uv: vec2<f32>) -> vec4<f32>".to_string()
        } else {
            e.message().to_string()
        };
        format!("{}{words}", at(line))
    })?;
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(&module)
    .map_err(|e| {
        // The most particular place it names (a function's, then the
        // statement in it), and every cause in the chain.
        let line = e
            .spans()
            .last()
            .map(|(span, _)| span.location(&src.program).line_number);
        let mut words = e.as_inner().to_string();
        let mut cause = std::error::Error::source(e.as_inner());
        while let Some(c) = cause {
            words.push_str(&format!(": {c}"));
            cause = c.source();
        }
        format!("{}{words}", at(line))
    })?;
    Ok(())
}

/// One picture to draw.
struct Job {
    source: Arc<ShaderSource>,
    target: Arc<LayerTexture>,
    uniforms: [u8; UNIFORM_BYTES],
}

/// What the thread and its owner share.
#[derive(Default)]
struct Shared {
    /// How long each program's last batch took on the card, by its id: one
    /// slower than a refresh is drawn no more often than it can be
    /// (`interval`).
    costs: Mutex<HashMap<u64, Duration>>,
    /// The thread has stopped (a panic): the app starts another.
    dead: std::sync::atomic::AtomicBool,
}

/// How often a program that took `cost` to draw may be drawn, at most once
/// a refresh (`every`): a quarter longer than it takes, so the card is never
/// given more than it can do and the displays keep their share.
pub fn interval(every: Duration, cost: Option<Duration>) -> Duration {
    every.max(cost.map_or(Duration::ZERO, |c| c.mul_f32(1.25)))
}

/// The thread that compiles and draws shader cues' pictures.
pub struct ShaderRunner {
    tx: Sender<Job>,
    shared: Arc<Shared>,
    #[cfg_attr(not(test), allow(dead_code))]
    drawn: Arc<AtomicU64>,
    /// At most one picture a refresh of the fastest monitor (nanoseconds).
    every: AtomicU64,
    /// When each target (by its address) was last given a picture.
    last: Mutex<HashMap<usize, (Weak<LayerTexture>, Instant)>>,
}

/// The fastest a shader is drawn when the monitors' rate isn't known.
const DEFAULT_HZ: f32 = 60.0;

/// Whether a picture is due: none given yet, or at least nine tenths of a
/// refresh (`every`) since the last (a little early, so a draw that lands
/// just before a refresh isn't put off a whole one).
pub fn due(last: Option<Instant>, now: Instant, every: Duration) -> bool {
    last.is_none_or(|t| now.saturating_duration_since(t) >= every.mul_f32(0.9))
}

impl ShaderRunner {
    pub fn spawn(gpu: Gpu) -> std::io::Result<ShaderRunner> {
        let (tx, rx) = unbounded();
        let drawn = Arc::new(AtomicU64::new(0));
        let d = drawn.clone();
        let shared = Arc::new(Shared::default());
        let s = shared.clone();
        std::thread::Builder::new()
            .name("shaders".into())
            .spawn(move || {
                let dead = s.clone();
                let _said = crate::crash::OnPanic(move || {
                    log::warn!("the shaders' drawing thread stopped unexpectedly");
                    dead.dead.store(true, Ordering::Release);
                });
                run(gpu, rx, d, &s)
            })?;
        Ok(ShaderRunner {
            tx,
            shared,
            drawn,
            every: AtomicU64::new((1e9 / f64::from(DEFAULT_HZ)) as u64),
            last: Mutex::new(HashMap::new()),
        })
    }

    /// The fastest monitor's refresh rate (Hz): no shader is drawn more often.
    pub fn set_refresh(&self, hz: f32) {
        let hz = if hz.is_finite() && hz > 0.0 {
            hz.clamp(10.0, 1000.0)
        } else {
            DEFAULT_HZ
        };
        self.every
            .store((1e9 / f64::from(hz)) as u64, Ordering::Relaxed);
    }

    /// Draw `source` into `target` with these uniforms (`shader::uniform_bytes`),
    /// if a picture is due for it (`due`); false if not (asked again later).
    pub fn draw(
        &self,
        source: Arc<ShaderSource>,
        target: Arc<LayerTexture>,
        uniforms: [u8; UNIFORM_BYTES],
    ) -> bool {
        if self.is_dead() {
            return false;
        }
        let key = Arc::as_ptr(&target) as usize;
        let now = Instant::now();
        let every = interval(
            Duration::from_nanos(self.every.load(Ordering::Relaxed)),
            self.shared.costs.lock().get(&source.id).copied(),
        );
        {
            let mut last = self.last.lock();
            // (Only the texture it was for: another made since at the same
            // address is new.)
            let before = last
                .get(&key)
                .filter(|(w, _)| w.upgrade().is_some_and(|t| Arc::ptr_eq(&t, &target)))
                .map(|(_, t)| *t);
            if !due(before, now, every) {
                return false;
            }
            last.insert(key, (Arc::downgrade(&target), now));
            // Targets not drawn for a while are forgotten.
            if last.len() > 64 {
                last.retain(|_, (w, t)| {
                    w.strong_count() > 0
                        && now.saturating_duration_since(*t) < Duration::from_secs(5)
                });
            }
        }
        if self
            .tx
            .send(Job {
                source,
                target,
                uniforms,
            })
            .is_err()
        {
            // The thread has gone: the app starts another (`is_dead`).
            self.shared.dead.store(true, Ordering::Release);
            return false;
        }
        true
    }

    /// One whose thread has already gone, for tests.
    #[cfg(test)]
    fn without_thread() -> ShaderRunner {
        let (tx, _) = unbounded();
        ShaderRunner {
            tx,
            shared: Arc::default(),
            drawn: Arc::default(),
            every: AtomicU64::new(0),
            last: Mutex::new(HashMap::new()),
        }
    }

    /// The thread has stopped; draw nothing more through this one.
    pub fn is_dead(&self) -> bool {
        self.shared.dead.load(Ordering::Acquire)
    }

    /// Pictures drawn so far.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn drawn(&self) -> u64 {
        self.drawn.load(Ordering::Relaxed)
    }
}

/// A compiled program.
struct Pipe {
    pipeline: wgpu::RenderPipeline,
}

/// A target's uniform buffer and its binding.
struct Binding {
    target: Weak<LayerTexture>,
    buffer: wgpu::Buffer,
    group: wgpu::BindGroup,
}

/// Programs kept compiled at most.
const KEPT_PIPES: usize = 16;

/// Wait for submission `idx` to be done on the card. False if the card was
/// lost meanwhile (or never finished: lost).
fn wait_done(gpu: &Gpu, idx: wgpu::SubmissionIndex) -> bool {
    loop {
        match gpu.device.poll(wgpu::PollType::Wait {
            submission_index: Some(idx.clone()),
            timeout: Some(Duration::from_secs(1)),
        }) {
            Ok(_) => return gpu.lost.why().is_none(),
            Err(wgpu::PollError::Timeout) if gpu.lost.why().is_none() => continue,
            Err(wgpu::PollError::Timeout) => return false,
            Err(e) => {
                log::warn!("waiting for a shader cue's picture: {e}");
                return gpu.lost.why().is_none();
            }
        }
    }
}

fn run(gpu: Gpu, rx: Receiver<Job>, drawn: Arc<AtomicU64>, shared: &Shared) {
    let device = &gpu.device;
    let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("shader cue uniforms"),
        entries: &[wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        }],
    });
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("shader cue"),
        bind_group_layouts: &[Some(&layout)],
        immediate_size: 0,
    });
    let mut pipes: HashMap<u64, (Option<Pipe>, u64)> = HashMap::new();
    let mut bindings: HashMap<usize, Binding> = HashMap::new();
    let mut uses: u64 = 0;
    while let Ok(first) = rx.recv() {
        // The newest job for each target.
        let mut jobs: Vec<Job> = vec![first];
        while let Ok(j) = rx.try_recv() {
            match jobs.iter_mut().find(|k| Arc::ptr_eq(&k.target, &j.target)) {
                Some(k) => *k = j,
                None => jobs.push(j),
            }
        }
        if gpu.lost.why().is_some() {
            continue;
        }
        bindings.retain(|_, b| b.target.strong_count() > 0);
        let mut cmds = Vec::new();
        let mut done = Vec::new();
        let mut ids: Vec<u64> = Vec::new();
        for job in jobs {
            uses += 1;
            let entry = pipes
                .entry(job.source.id)
                .or_insert_with(|| (compile(&gpu, &pipeline_layout, &job.source), 0));
            entry.1 = uses;
            let Some(pipe) = &entry.0 else {
                continue;
            };
            let Some(view) = job.target.render_view() else {
                continue;
            };
            let key = Arc::as_ptr(&job.target) as usize;
            let b = bindings.entry(key).or_insert_with(|| {
                let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("shader cue uniforms"),
                    size: UNIFORM_BYTES as u64,
                    usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("shader cue uniforms"),
                    layout: &layout,
                    entries: &[wgpu::BindGroupEntry {
                        binding: 0,
                        resource: buffer.as_entire_binding(),
                    }],
                });
                Binding {
                    target: Arc::downgrade(&job.target),
                    buffer,
                    group,
                }
            });
            gpu.queue.write_buffer(&b.buffer, 0, &job.uniforms);
            let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("shader cue"),
            });
            {
                let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("shader cue"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                pass.set_pipeline(&pipe.pipeline);
                pass.set_bind_group(0, &b.group, &[]);
                pass.draw(0..3, 0..1);
            }
            cmds.push(enc.finish());
            done.push(job.target);
            if !ids.contains(&job.source.id) {
                ids.push(job.source.id);
            }
        }
        if !cmds.is_empty() {
            // Done on the card before the next batch is given it: a shader
            // slower than a refresh never piles work up in front of the
            // displays (and is asked for less often: `interval`).
            let began = Instant::now();
            let idx = gpu.submit(cmds);
            let finished = wait_done(&gpu, idx);
            if after_batch(gpu.lost.why().is_some(), finished, &ids) {
                log::error!(
                    "the graphics card was lost while a shader cue drew: its shader isn't drawn again"
                );
                continue;
            }
            let took = began.elapsed();
            {
                let mut costs = shared.costs.lock();
                for id in &ids {
                    costs.insert(*id, took);
                }
                costs.retain(|id, _| pipes.contains_key(id));
            }
            for t in done {
                t.mark_drawn();
                drawn.fetch_add(1, Ordering::Relaxed);
            }
        }
        // Programs not used lately are let go.
        if pipes.len() > KEPT_PIPES {
            let mut by_use: Vec<(u64, u64)> = pipes.iter().map(|(id, p)| (p.1, *id)).collect();
            by_use.sort();
            for (_, id) in by_use.iter().take(pipes.len() - KEPT_PIPES) {
                pipes.remove(id);
                // What it was found to be goes with it: the map stays as
                // small as the programs kept (a shader played again is
                // compiled, and told, again).
                // (Not one that stopped the card: that is kept for the run.)
                if let Some(s) = STATUS.lock().as_mut()
                    && !matches!(s.get(id), Some(Err(e)) if e == STOPPED_THE_CARD)
                {
                    s.remove(id);
                }
            }
        }
    }
}

/// Compile a program: checked by naga first, then made in error scopes. Its
/// status is set either way.
fn compile(gpu: &Gpu, layout: &wgpu::PipelineLayout, src: &ShaderSource) -> Option<Pipe> {
    // One that stopped the card (before a new device was made) stays out.
    if matches!(status(src.id), Some(Err(e)) if e == STOPPED_THE_CARD) {
        return None;
    }
    if let Err(e) = check(src) {
        set_status(src.id, Err(e));
        return None;
    }
    let device = &gpu.device;
    let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let internal = device.push_error_scope(wgpu::ErrorFilter::Internal);
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("shader cue"),
        source: wgpu::ShaderSource::Wgsl(src.program.as_str().into()),
    });
    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("shader cue"),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: &module,
            entry_point: Some("newq_vertex"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        fragment: Some(wgpu::FragmentState {
            module: &module,
            entry_point: Some("newq_fragment"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format: wgpu::TextureFormat::Rgba8Unorm,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    });
    let inner = pollster::block_on(internal.pop());
    let outer = pollster::block_on(validation.pop());
    match inner.or(outer) {
        None => {
            set_status(src.id, Ok(()));
            Some(Pipe { pipeline })
        }
        Some(e) => {
            log::warn!("a shader cue's program was refused by the graphics card: {e}");
            set_status(src.id, Err(format!("the graphics card refused it: {e}")));
            None
        }
    }
}

#[cfg(test)]
#[path = "shader_tests.rs"]
mod tests;
