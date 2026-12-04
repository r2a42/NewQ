//! Picture precision: a display composited at 16 bits a channel
//! (`show::Precision`, `OutputConfig::precision`).
//!
//! At 8 bits (the default) an output window composites straight into its
//! surface with the compositor and edge blend for the surface's format, the
//! commands of every NewQ before this one (`WindowKit::draw`, byte for byte).
//!
//! At 16 bits the layers, fades, crossfades, the edge blend, the black-level
//! lift, the corner pin and the mesh are drawn into a picture of
//! `DEEP` (`Rgba16Float`) at the surface's size, and a last pass
//! (`PRESENT_SHADER`) puts it on the surface, rounded with an ordered dither
//! (`dithered`) so a smooth dark ramp shows as fine grain rather than steps:
//! to an 8-bit surface (`Precision::Sixteen`), or for
//! `Precision::SixteenTo10` to a 10-bit one (`Rgb10a2Unorm`) where the window
//! offers it (`surface_format`). 10 bits is never taken by itself: a surface
//! offers it whatever the link to the monitor carries (Direct3D 12 always,
//! Metal whenever the card has the format), and the system's own 10-to-8
//! step may not dither. A 10-bit surface that won't configure is tried once
//! more, then given up for the window's life (`after_configure`).
//!
//! On a surface that only offers sRGB formats (none of NewQ's test systems:
//! `Gpu::surface_config` takes a plain one first) the picture isn't dithered:
//! the card's own sRGB encoding rounds after the shader (`dither_levels`).
//!
//! Why `Rgba16Float` and not `Rgba16Unorm`: it is a core format of WebGPU,
//! renderable, blendable and filterable on every card and backend (the
//! premultiplied blending of layers needs blendable), where `Rgba16Unorm`
//! needs `TEXTURE_FORMAT_16BIT_NORM` and isn't blendable everywhere. Its
//! precision is finest in the dark (a half float has 11 bits of mantissa at
//! any level: 1/2048 of a level near white, far finer near black), which is
//! where banding shows and where the black-level lift and the edge blend's
//! gamma stretch the picture.
//!
//! Why a static dither (the same pattern every frame) and not a temporal
//! one: projectors with their own temporal processing (DLP's colour wheel and
//! dithering, LCD overdrive) and LED processors that convert the frame rate
//! beat with a pattern that changes each frame, which shows as shimmer or
//! crawling noise on a still picture; a fixed pattern of at most one level
//! is invisible at any viewing distance. It also keeps a still picture's
//! frames identical, so the window's new-picture count (`render::Shot`)
//! stays true. The pattern is an 8 × 8 ordered (Bayer) matrix.
//!
//! On an 8-bit surface the thresholds lie within [`DEAD`, 1 - `DEAD`] of a
//! level, not the whole level: a value within `DEAD` of a level is that
//! level, so an 8-bit picture composited at 16 bits comes out as it went in
//! (a half float holding an 8-bit level near white is off by up to 0.1245
//! of a level: the card may round toward zero, as lavapipe does)
//! and a flat 8-bit colour never gains grain. The cost is a tile's mean
//! within `DEAD` + 1/128 of a level of the value (not exact): a value just
//! inside a dead zone keeps its level. On a 10-bit surface the zone is 0
//! (8-bit levels aren't 10-bit ones anyway), and the tile's mean is within
//! 1/128 of a 10-bit level.
//!
//! **HDR** (`show::DynamicRange`, only at 16 bits): the window asks its
//! surface for a format and colour space pair from
//! `SurfaceCapabilities::format_capabilities` (`surface_choice`:
//! `Rgb10a2Unorm`, else `Rgba16Float`, with `Bt2100Pq` or `Bt2100Hlg`) unless
//! the monitor's system says it isn't in HDR (`MonitorHdr`: Direct3D 12 and
//! Metal offer PQ whatever the monitor), and where none is offered, or the
//! one offered won't configure, sends SDR as the 16-bit path always has
//! (`Asking`, `HdrShown`). The present pass then encodes for the colour space
//! the surface was configured in (`Encode::of`, never the one asked for): the
//! composite (sRGB-encoded values, the surface's meaning of a non-sRGB
//! format) is made linear by the sRGB curve (IEC 61966-2-1, as the system
//! shows SDR on the same monitor), moved from BT.709 to BT.2020 primaries,
//! and encoded with SDR white at the display's white level: PQ (SMPTE ST
//! 2084, 1.0 = 10000 nits), or HLG display-referred (BT.2408): the light a
//! 1000-nit HLG monitor is to show, through BT.2100's inverse OOTF (system
//! gamma 1.2) and the OETF, so the monitor's own OOTF gives back the same
//! nits as PQ (203 nits is 75% of the signal). Then dithered as at 10 bits
//! (dead zone 0), or not at
//! all on a float surface. `encoded` is the CPU reference.

use crate::gpu::{BlendPass, DrawGroup, Gpu, Slot};
use crate::show::{DynamicRange, EdgeBlend, Precision};

/// The format a 16-bit display is composited in.
pub const DEEP: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;

/// The surface format `Precision::SixteenTo10` is sent in where the window
/// offers it.
pub const TEN_BIT: wgpu::TextureFormat = wgpu::TextureFormat::Rgb10a2Unorm;

/// On an 8-bit surface, how near a level (in levels) a value is taken as
/// that level, without dither: just over a half float's worst error on an
/// 8-bit level near white, a whole step (2^-11 × 255 = 0.1245): Vulkan lets
/// a card round to a half float toward zero, and lavapipe does (round to
/// nearest would need half that, 0.0623). So every 8-bit code survives the
/// 16-bit picture (`every_8_bit_code_survives_16_bits`, which failed on
/// lavapipe at 0.07 and at the first 0.1: 251 came out as 250).
pub const DEAD: f32 = 0.13;

/// The surface format a window draws in (pure): its first choice
/// (`Gpu::surface_config`), or for `Precision::SixteenTo10` a 10-bit format
/// if the window still offers one (`after_configure` takes it off the list
/// once it has failed twice).
pub fn surface_format(
    base: wgpu::TextureFormat,
    offered: &[wgpu::TextureFormat],
    precision: Precision,
) -> wgpu::TextureFormat {
    if precision.sends_ten_bits() && offered.contains(&TEN_BIT) {
        TEN_BIT
    } else {
        base
    }
}

/// What a window does after configuring its surface in `tried` (pure; see
/// `after_configure`): `T` a format, or a `Surface` (format and colour
/// space) for HDR.
#[derive(Clone, Debug, PartialEq)]
pub struct Configured<T = wgpu::TextureFormat> {
    /// The format to draw in now.
    pub format: T,
    /// The formats still to be asked for (`surface_format`'s `offered`,
    /// `surface_choice`'s `hdr`).
    pub offered: Vec<T>,
    /// Times a format other than the first failed to configure.
    pub failures: u8,
    /// Configure the first format again now, and don't ask for `tried`
    /// again until `RETRY_CONFIGURE` has passed.
    pub fall_back: bool,
}

/// After configuring `tried` came out `ok` (pure): the first format
/// (`first`) is the window's own and its failures are `Ready`'s to retry,
/// as always. Another (the 10-bit one, an HDR pair) that fails: back to the
/// first now, tried once more later; failing again, given up for the
/// window's life (taken off `offered`). `failures` is `tried`'s own count.
pub fn after_configure<T: Copy + PartialEq>(
    tried: T,
    first: T,
    ok: bool,
    failures: u8,
    offered: &[T],
) -> Configured<T> {
    if ok || tried == first {
        return Configured {
            format: tried,
            offered: offered.to_vec(),
            failures,
            fall_back: false,
        };
    }
    let failures = failures.saturating_add(1);
    Configured {
        format: first,
        offered: if failures >= 2 {
            offered.iter().copied().filter(|f| *f != tried).collect()
        } else {
            offered.to_vec()
        },
        failures,
        fall_back: true,
    }
}

/// A surface's format and colour space (`SurfaceConfiguration::format`,
/// `color_space`): `Auto` for SDR, as every window before HDR.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Surface {
    pub format: wgpu::TextureFormat,
    pub space: wgpu::SurfaceColorSpace,
}

impl Surface {
    /// An SDR surface of `format` (colour space `Auto`, as always).
    pub fn sdr(format: wgpu::TextureFormat) -> Surface {
        Surface {
            format,
            space: wgpu::SurfaceColorSpace::Auto,
        }
    }

    /// Whether it is an HDR pair (PQ or HLG).
    pub fn is_hdr(self) -> bool {
        self.space != wgpu::SurfaceColorSpace::Auto
    }
}

/// The formats an HDR surface is asked for in, best first: 10 bits (HDR10's
/// own, half the memory), then half floats.
pub const HDR_FORMATS: [wgpu::TextureFormat; 2] = [
    wgpu::TextureFormat::Rgb10a2Unorm,
    wgpu::TextureFormat::Rgba16Float,
];

/// The colour space `range` asks the surface for (None for SDR, or one this
/// NewQ doesn't know).
pub fn hdr_space(range: DynamicRange) -> Option<wgpu::SurfaceColorSpace> {
    match range {
        DynamicRange::HdrPq => Some(wgpu::SurfaceColorSpace::Bt2100Pq),
        DynamicRange::HdrHlg => Some(wgpu::SurfaceColorSpace::Bt2100Hlg),
        DynamicRange::Sdr | DynamicRange::Other(_) => None,
    }
}

/// The HDR pairs a surface offers (pure): each of `HDR_FORMATS` with PQ or
/// HLG, as `format_capabilities` lists them (a format offered only in an
/// HDR colour space is there and not in `formats`). A surface's offer is not
/// the monitor's state: Direct3D 12 offers PQ on every Windows machine (and
/// Windows tone-maps it to an SDR monitor), Metal PQ and HLG on every Mac
/// (`MonitorHdr` says what the monitor is in).
pub fn hdr_offered(caps: &[wgpu::SurfaceFormatCapabilities]) -> Vec<Surface> {
    let mut out = Vec::new();
    for space in [
        wgpu::SurfaceColorSpace::Bt2100Pq,
        wgpu::SurfaceColorSpace::Bt2100Hlg,
    ] {
        let Some(flag) = space.to_color_spaces() else {
            continue;
        };
        for format in HDR_FORMATS {
            if caps
                .iter()
                .any(|c| c.format == format && c.color_spaces.contains(flag))
            {
                out.push(Surface { format, space });
            }
        }
    }
    out
}

/// Whether the monitor a window is on is showing HDR now, as its system
/// says (`Surface::display_hdr_info`, read on the main thread: Metal answers
/// nowhere else).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum MonitorHdr {
    /// The system can't say (Vulkan on Linux, an off-screen window, no
    /// reading yet): HDR is sent where offered, and the page says it can't
    /// be confirmed.
    #[default]
    Unknown,
    /// In HDR (Windows: the monitor's colour space is PQ, its *Use HDR* on;
    /// a Mac: EDR headroom over 1).
    On,
    /// Not in HDR: SDR is sent, whatever the surface offers.
    Off,
}

impl MonitorHdr {
    /// From the system's reading (pure). A Mac (`headroom`): in HDR when its
    /// current or potential EDR headroom is over 1. The current one alone
    /// stays 1.0 until a window on the screen asks for EDR, which a window
    /// asking for PQ only does once configured, so it would never start; the
    /// potential one is over 1 only on a screen that can show EDR now (an
    /// XDR panel, an external HDR monitor with HDR on). Windows (`coarse`,
    /// from the output's colour space): in HDR when the monitor is in PQ.
    pub fn of(info: &wgpu::DisplayHdrInfo) -> MonitorHdr {
        if let Some(h) = info.headroom {
            let over = |v: Option<f32>| v.is_some_and(|v| v.is_finite() && v > 1.0);
            let read = |v: Option<f32>| v.is_some_and(f32::is_finite);
            if over(h.current) || over(h.potential) {
                return MonitorHdr::On;
            }
            if read(h.current) || read(h.potential) {
                return MonitorHdr::Off;
            }
        }
        match info.coarse.and_then(|c| c.high_dynamic_range) {
            Some(true) => MonitorHdr::On,
            Some(false) => MonitorHdr::Off,
            None => MonitorHdr::Unknown,
        }
    }
}

/// The surface a window draws in (pure): for HDR at 16 bits, on a monitor
/// not known to be out of HDR, the first of `hdr` (pairs still asked for) in
/// the range's colour space, best format first; else SDR as
/// `surface_format` says.
pub fn surface_choice(
    first: wgpu::TextureFormat,
    offered: &[wgpu::TextureFormat],
    hdr: &[Surface],
    precision: Precision,
    want: Hdr,
) -> Surface {
    if precision.is_deep()
        && want.monitor != MonitorHdr::Off
        && let Some(space) = hdr_space(want.range)
        && let Some(s) = HDR_FORMATS
            .iter()
            .find_map(|f| hdr.iter().find(|s| s.format == *f && s.space == space))
    {
        return *s;
    }
    Surface::sdr(surface_format(first, offered, precision))
}

/// How long a surface other than the first that was refused waits before
/// it is asked for the last time (a display rearrangement or a projector
/// turned off and on takes a few seconds).
pub const RETRY_OTHER: std::time::Duration = std::time::Duration::from_secs(3);

/// What a window asks its surface for beyond its first format, and what it
/// has given up (pure: `render.rs::output_loop` keeps one, configures what
/// `want` says and tells it how each try went).
#[derive(Clone, Debug)]
pub struct Asking {
    /// The window's own surface (`Gpu::surface_config`): its failures are
    /// `Ready`'s to retry, as always.
    pub first: Surface,
    /// The formats offered, and those still asked for (`surface_format`'s
    /// `offered`).
    pub formats_offered: Vec<wgpu::TextureFormat>,
    pub formats: Vec<wgpu::TextureFormat>,
    /// The HDR pairs offered (`hdr_offered`), and those still asked for.
    pub hdr_offered: Vec<Surface>,
    pub hdr: Vec<Surface>,
    /// Refusals of each surface since it last presented a frame.
    failures: Vec<(Surface, u8)>,
    not_before: Option<std::time::Instant>,
}

/// A surface other than the first was refused where the first configured
/// (`Asking::struck`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FellBack {
    /// Times it has been refused since it last presented a frame.
    pub failures: u8,
    /// It is asked for again after `RETRY_OTHER` (else given up, until the
    /// range is chosen again or the window's offer is read again).
    pub again: bool,
}

impl Asking {
    /// For a window whose surface is `first` (SDR), offering `formats` and
    /// `caps` (`SurfaceCapabilities::formats`, `format_capabilities`).
    pub fn new(
        first: wgpu::TextureFormat,
        formats: Vec<wgpu::TextureFormat>,
        caps: &[wgpu::SurfaceFormatCapabilities],
    ) -> Asking {
        let hdr = hdr_offered(caps);
        Asking {
            first: Surface::sdr(first),
            formats: formats.clone(),
            formats_offered: formats,
            hdr: hdr.clone(),
            hdr_offered: hdr,
            failures: Vec::new(),
            not_before: None,
        }
    }

    /// The surface to draw in at `now`: the first while a refused one waits
    /// to be asked for again, else `surface_choice`.
    pub fn want(&self, now: std::time::Instant, precision: Precision, want: Hdr) -> Surface {
        if self.not_before.is_some_and(|t| now < t) {
            self.first
        } else {
            surface_choice(self.first.format, &self.formats, &self.hdr, precision, want)
        }
    }

    /// Whether `tried`, which would not configure (`stopped`: had configured
    /// and stopped, a resize or a lost surface), is to be swapped for the
    /// first now: never the first itself (`Ready` retries it, as always),
    /// nor a 10-bit SDR surface that stopped (`Ready` retries it, as before
    /// HDR); an HDR pair that stopped is (the system's HDR switched off).
    pub fn tries_first(&self, tried: Surface, stopped: bool) -> bool {
        tried != self.first && (!stopped || tried.is_hdr())
    }

    /// `tried` was refused and the first then configured (a refusal of the
    /// surface, not of the window): counted, the first drawn in until
    /// `retry_at`; refused twice without a frame presented in between, it is
    /// given up (`after_configure`). Where the first won't configure either,
    /// nothing is counted: the window keeps `tried` and `Ready` retries it.
    pub fn struck(&mut self, tried: Surface, retry_at: std::time::Instant) -> FellBack {
        let had = self
            .failures
            .iter()
            .find(|(s, _)| *s == tried)
            .map_or(0, |(_, n)| *n);
        let again;
        if tried.is_hdr() {
            let next = after_configure(tried, self.first, false, had, &self.hdr);
            again = next.offered.contains(&tried);
            self.hdr = next.offered;
        } else {
            let next = after_configure(tried.format, self.first.format, false, had, &self.formats);
            again = next.offered.contains(&tried.format);
            self.formats = next.offered;
        }
        let failures = had.saturating_add(1);
        self.failures.retain(|(s, _)| *s != tried);
        self.failures.push((tried, failures));
        self.not_before = Some(retry_at);
        FellBack { failures, again }
    }

    /// `drawn` presented a frame: its refusals are forgotten.
    pub fn presented(&mut self, drawn: Surface) {
        self.failures.retain(|(s, _)| *s != drawn);
    }

    /// Ask for everything offered again (the range chosen again on the
    /// Displays page), or for `caps` (the window's offer read again).
    pub fn restore(
        &mut self,
        caps: Option<(Vec<wgpu::TextureFormat>, &[wgpu::SurfaceFormatCapabilities])>,
    ) {
        if let Some((formats, caps)) = caps {
            self.formats_offered = formats;
            self.hdr_offered = hdr_offered(caps);
        }
        self.formats = self.formats_offered.clone();
        self.hdr = self.hdr_offered.clone();
        self.failures.clear();
        self.not_before = None;
    }

    /// What a display asking for `want` shows, drawn in `drawn`.
    pub fn shown(&self, want: Hdr, drawn: Surface) -> HdrShown {
        let offered = hdr_space(want.range)
            .is_some_and(|space| self.hdr_offered.iter().any(|s| s.space == space));
        HdrShown::of(want, drawn, offered)
    }
}

/// What a display asks its window for, in HDR (`OutputJob::Frame`): its
/// range at 16 bits (`Show::range_of`), its SDR white in nits, and what its
/// monitor's system says of HDR (read on the main thread, `app.rs`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hdr {
    pub range: DynamicRange,
    pub white: f32,
    pub monitor: MonitorHdr,
}

impl Default for Hdr {
    fn default() -> Hdr {
        Hdr {
            range: DynamicRange::Sdr,
            white: crate::show::SDR_WHITE,
            monitor: MonitorHdr::Unknown,
        }
    }
}

/// What a window's display shows of the HDR it asked for, for the Displays
/// page (`render::output_hdr`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum HdrShown {
    /// SDR asked for (or nothing drawn yet).
    #[default]
    Sdr,
    /// HDR sent, the monitor's system saying it is in HDR.
    Hdr(DynamicRange),
    /// HDR sent; the system can't say whether the monitor shows it.
    Unconfirmed(DynamicRange),
    /// HDR asked for; the monitor isn't in HDR: SDR sent.
    MonitorSdr,
    /// HDR asked for; the monitor's computer offers none of that kind for
    /// the window: SDR sent.
    NotOffered,
    /// HDR asked for and offered, but the surface refused it: SDR sent.
    Refused,
}

impl HdrShown {
    /// What it is, from what was asked for, the surface drawn in, and
    /// whether the window was offered that range (pure).
    pub fn of(want: Hdr, drawn: Surface, offered: bool) -> HdrShown {
        match hdr_space(want.range) {
            None => HdrShown::Sdr,
            Some(space) if drawn.space == space => match want.monitor {
                MonitorHdr::On => HdrShown::Hdr(want.range),
                // (Off is never drawn in HDR: `surface_choice`.)
                _ => HdrShown::Unconfirmed(want.range),
            },
            Some(_) if want.monitor == MonitorHdr::Off => HdrShown::MonitorSdr,
            Some(_) if offered => HdrShown::Refused,
            Some(_) => HdrShown::NotOffered,
        }
    }

    /// As one number, for a window's atomic (`render.rs`).
    pub fn code(self) -> u8 {
        let hlg = |r| u8::from(r == DynamicRange::HdrHlg);
        match self {
            HdrShown::Sdr => 0,
            HdrShown::Hdr(r) => 1 + hlg(r),
            HdrShown::NotOffered => 3,
            HdrShown::Refused => 4,
            HdrShown::Unconfirmed(r) => 5 + hlg(r),
            HdrShown::MonitorSdr => 7,
        }
    }

    pub fn from_code(c: u8) -> HdrShown {
        match c {
            1 => HdrShown::Hdr(DynamicRange::HdrPq),
            2 => HdrShown::Hdr(DynamicRange::HdrHlg),
            3 => HdrShown::NotOffered,
            4 => HdrShown::Refused,
            5 => HdrShown::Unconfirmed(DynamicRange::HdrPq),
            6 => HdrShown::Unconfirmed(DynamicRange::HdrHlg),
            7 => HdrShown::MonitorSdr,
            _ => HdrShown::Sdr,
        }
    }

    /// Whether SDR is sent though HDR was asked for (the page's warning).
    pub fn fell_back(self) -> bool {
        matches!(
            self,
            HdrShown::MonitorSdr | HdrShown::NotOffered | HdrShown::Refused
        )
    }

    /// The Displays page's note, if there is one to give.
    pub fn note(self) -> Option<&'static str> {
        match self {
            HdrShown::Sdr => None,
            HdrShown::Hdr(DynamicRange::HdrHlg) => Some("Sending HDR (HLG) to this monitor."),
            HdrShown::Hdr(_) => Some("Sending HDR (PQ) to this monitor."),
            HdrShown::Unconfirmed(DynamicRange::HdrHlg) => Some(
                "Asked this computer for HDR (HLG); it can't say whether the monitor shows it.",
            ),
            HdrShown::Unconfirmed(_) => {
                Some("Asked this computer for HDR (PQ); it can't say whether the monitor shows it.")
            }
            HdrShown::MonitorSdr => Some("This monitor isn't in HDR mode; showing SDR."),
            HdrShown::NotOffered => {
                Some("This monitor's computer offers no HDR output of this kind; showing SDR.")
            }
            HdrShown::Refused => Some(
                "This monitor's computer offered HDR of this kind but would not start it; showing SDR.",
            ),
        }
    }
}

/// What the present pass encodes for: the colour space the surface was
/// configured in (never the one asked for), and the SDR white in nits.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Encode {
    Sdr,
    Pq { white: f32 },
    Hlg { white: f32 },
}

impl Encode {
    /// For a surface configured in `space`, with SDR white at `white` nits.
    pub fn of(space: wgpu::SurfaceColorSpace, white: f32) -> Encode {
        let white = crate::show::sdr_white_nits(white);
        match space {
            wgpu::SurfaceColorSpace::Bt2100Pq => Encode::Pq { white },
            wgpu::SurfaceColorSpace::Bt2100Hlg => Encode::Hlg { white },
            _ => Encode::Sdr,
        }
    }

    /// The shader's (mode, scale): 0 SDR, 1 PQ, 2 HLG; the linear BT.2020
    /// value's scale (PQ: of 10000 nits; HLG: of the HLG monitor's 1000).
    fn uniform(self) -> [f32; 2] {
        match self {
            Encode::Sdr => [0.0, 0.0],
            Encode::Pq { white } => [1.0, white / PQ_PEAK as f32],
            Encode::Hlg { white } => [2.0, white / HLG_PEAK as f32],
        }
    }
}

/// PQ's 1.0, in nits.
pub const PQ_PEAK: f64 = 10000.0;
/// The nominal peak of the HLG monitor SDR white is placed for (BT.2100's
/// reference OOTF), in nits, and its system gamma.
pub const HLG_PEAK: f64 = 1000.0;
#[cfg(test)]
pub const HLG_GAMMA: f64 = 1.2;
/// BT.2100's luminance of BT.2020 primaries (the HLG OOTF's Y).
#[cfg(test)]
pub const BT2020_LUMA: [f64; 3] = [0.2627, 0.6780, 0.0593];

/// BT.709 to BT.2020 primaries, linear light (ITU-R BT.2087, rows).
#[cfg(test)]
pub const BT709_TO_2020: [[f64; 3]; 3] = [
    [
        0.627_403_895_934_699,
        0.329_283_038_377_884,
        0.043_313_065_687_417,
    ],
    [
        0.069_097_289_358_232,
        0.919_540_395_075_459,
        0.011_362_315_566_309,
    ],
    [
        0.016_391_438_875_150,
        0.088_013_307_877_226,
        0.895_595_253_247_624,
    ],
];

/// The sRGB curve (IEC 61966-2-1), encoded value to linear light.
#[cfg(test)]
pub fn srgb_linear(v: f64) -> f64 {
    if v <= 0.040_45 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

/// SMPTE ST 2084's inverse EOTF: absolute light in nits to PQ's signal.
#[cfg(test)]
pub fn pq_encode(nits: f64) -> f64 {
    const M1: f64 = 2610.0 / 16384.0;
    const M2: f64 = 2523.0 / 4096.0 * 128.0;
    const C1: f64 = 3424.0 / 4096.0;
    const C2: f64 = 2413.0 / 4096.0 * 32.0;
    const C3: f64 = 2392.0 / 4096.0 * 32.0;
    let y = (nits / PQ_PEAK).max(0.0);
    let p = y.powf(M1);
    ((C1 + C2 * p) / (1.0 + C3 * p)).powf(M2)
}

/// BT.2100 HLG's OETF: scene light (0..1) to HLG's signal.
#[cfg(test)]
pub fn hlg_oetf(e: f64) -> f64 {
    const A: f64 = 0.178_832_77;
    const B: f64 = 1.0 - 4.0 * A;
    const C: f64 = 0.559_910_73;
    let e = if e.is_finite() {
        e.clamp(0.0, 1.0)
    } else {
        0.0
    };
    if e <= 1.0 / 12.0 {
        (3.0 * e).sqrt()
    } else {
        A * (12.0 * e - B).ln() + C
    }
}

/// BT.2100 HLG's inverse OOTF for a `HLG_PEAK` monitor with `HLG_GAMMA`:
/// display light (1.0 = the monitor's peak, BT.2020) to the scene light
/// that monitor shows as it, E_s = E_d · Y_d^((1 − γ)/γ) (Y_d 0: black).
#[cfg(test)]
pub fn hlg_inverse_ootf(display: [f64; 3]) -> [f64; 3] {
    let y: f64 = (0..3).map(|i| BT2020_LUMA[i] * display[i]).sum();
    if y > 0.0 {
        display.map(|c| c * y.powf((1.0 - HLG_GAMMA) / HLG_GAMMA))
    } else {
        [0.0; 3]
    }
}

/// (The CPU reference of the present pass.) A composite's value `rgb` (sRGB
/// encoded; past 1 is light above SDR white, an EXR's: `media::linear`) as
/// the surface's signal for `encode`, before the dither: SDR clipped at
/// white; PQ of the light at SDR white = `white` nits, clipped at PQ's top
/// (10000 nits); HLG display-referred (the light a 1000-nit HLG monitor is
/// to show, clipped at that peak, through the inverse OOTF, then the OETF),
/// so the monitor's own OOTF gives back the same nits as PQ.
#[cfg(test)]
pub fn encoded(rgb: [f32; 3], encode: Encode) -> [f64; 3] {
    let v = rgb.map(|c| {
        if c.is_finite() {
            f64::from(c).max(0.0)
        } else {
            0.0
        }
    });
    let lin = v.map(srgb_linear);
    let wide =
        BT709_TO_2020.map(|row| (row[0] * lin[0] + row[1] * lin[1] + row[2] * lin[2]).max(0.0));
    match encode {
        Encode::Sdr => v.map(|c| c.min(1.0)),
        Encode::Pq { white } => wide.map(|c| pq_encode((c * f64::from(white)).min(PQ_PEAK))),
        Encode::Hlg { white } => {
            let display = wide.map(|c| (c * f64::from(white) / HLG_PEAK).min(1.0));
            hlg_inverse_ootf(display).map(hlg_oetf)
        }
    }
}

/// The dead zone for a surface of `format`: `DEAD` at 8 bits, 0 at 10.
pub fn dither_dead(format: wgpu::TextureFormat) -> f32 {
    if format == TEN_BIT { 0.0 } else { DEAD }
}

/// How many levels above black a surface of `format` has, for the dither:
/// 1023 for 10 bits, 255 for 8; 0 (no dither) for a float surface or one
/// that encodes sRGB itself (rounding after its curve isn't ours to dither).
pub fn dither_levels(format: wgpu::TextureFormat) -> f32 {
    use wgpu::TextureFormat as F;
    match format {
        F::Rgb10a2Unorm => 1023.0,
        F::Rgba8Unorm | F::Bgra8Unorm => 255.0,
        _ => 0.0,
    }
}

/// (Tests: the reference for the present shader.) The 8 × 8 ordered-dither
/// matrix: a number 0..63 for pixel (x, y), each
/// once per tile (the shader's `bayer`, bit for bit).
#[cfg(test)]
pub fn bayer(x: u32, y: u32) -> u32 {
    let (x, y) = (x & 7, y & 7);
    let xy = x ^ y;
    ((xy & 1) << 5)
        | ((y & 1) << 4)
        | ((xy & 2) << 2)
        | ((y & 2) << 1)
        | ((xy & 4) >> 1)
        | ((y & 4) >> 2)
}

/// Where between two levels pixel (x, y) rounds up: within
/// [`dead`, 1 - `dead`].
#[cfg(test)]
pub fn threshold(x: u32, y: u32, dead: f32) -> f32 {
    dead + (1.0 - 2.0 * dead) * (bayer(x, y) as f32 + 0.5) / 64.0
}

/// The level a value `v` (0..1) is sent as at pixel (x, y) on a surface of
/// `levels` with dead zone `dead` (the present shader's sums; `levels` 0:
/// no dither).
#[cfg(test)]
pub fn dithered(v: f32, x: u32, y: u32, levels: f32, dead: f32) -> f32 {
    let v = if v.is_finite() {
        v.clamp(0.0, 1.0)
    } else {
        0.0
    };
    if levels <= 0.0 {
        return v;
    }
    ((v * levels + threshold(x, y, dead)).floor() / levels).min(1.0)
}

/// The last pass of a 16-bit window: its picture onto the surface, encoded
/// for HDR where the surface was configured for it (`encoded`), dithered to
/// the surface's levels.
const PRESENT_SHADER: &str = r#"
struct Present {
    // (levels, dead zone, mode, scale); levels 0: no dither; mode 0 SDR,
    // 1 PQ, 2 HLG (`Encode::uniform`).
    levels: vec4<f32>,
};
@group(0) @binding(0) var<uniform> u: Present;
@group(0) @binding(1) var picture: texture_2d<f32>;

struct VOut {
    @builtin(position) pos: vec4<f32>,
};

@vertex
fn vs(@builtin(vertex_index) i: u32) -> VOut {
    var p = array<vec2<f32>, 3>(vec2<f32>(-1.0, -1.0), vec2<f32>(3.0, -1.0), vec2<f32>(-1.0, 3.0));
    var o: VOut;
    o.pos = vec4<f32>(p[i], 0.0, 1.0);
    return o;
}

// deep.rs `bayer`.
fn bayer(px: vec2<u32>) -> u32 {
    let x = px.x & 7u;
    let y = px.y & 7u;
    let xy = x ^ y;
    return ((xy & 1u) << 5u) | ((y & 1u) << 4u) | ((xy & 2u) << 2u)
        | ((y & 2u) << 1u) | ((xy & 4u) >> 1u) | ((y & 4u) >> 2u);
}

// deep.rs `srgb_linear`.
fn srgb_linear(v: vec3<f32>) -> vec3<f32> {
    let lo = v / 12.92;
    let hi = pow((v + vec3<f32>(0.055)) / 1.055, vec3<f32>(2.4));
    return select(hi, lo, v <= vec3<f32>(0.04045));
}

// deep.rs `BT709_TO_2020`, row by row.
fn to_2020(c: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(
        dot(vec3<f32>(0.6274039, 0.3292830, 0.0433131), c),
        dot(vec3<f32>(0.0690973, 0.9195404, 0.0113623), c),
        dot(vec3<f32>(0.0163914, 0.0880133, 0.8955953), c),
    );
}

// deep.rs `pq_encode`, of light where 1.0 is 10000 nits.
fn pq(y: vec3<f32>) -> vec3<f32> {
    let m1 = 2610.0 / 16384.0;
    let m2 = 2523.0 / 4096.0 * 128.0;
    let c1 = 3424.0 / 4096.0;
    let c2 = 2413.0 / 4096.0 * 32.0;
    let c3 = 2392.0 / 4096.0 * 32.0;
    let pos = y > vec3<f32>(0.0);
    let p = select(vec3<f32>(0.0), pow(max(y, vec3<f32>(1e-30)), vec3<f32>(m1)), pos);
    return pow((vec3<f32>(c1) + c2 * p) / (vec3<f32>(1.0) + c3 * p), vec3<f32>(m2));
}

// deep.rs `hlg_inverse_ootf`: display light (1.0 = a 1000-nit HLG
// monitor's peak) to the scene light that monitor shows as it.
fn hlg_scene(d: vec3<f32>) -> vec3<f32> {
    let y = dot(vec3<f32>(0.2627, 0.6780, 0.0593), d);
    if (y <= 0.0) {
        return vec3<f32>(0.0);
    }
    return d * pow(y, (1.0 - 1.2) / 1.2);
}

// deep.rs `hlg_oetf`.
fn hlg(light: vec3<f32>) -> vec3<f32> {
    let a = 0.17883277;
    let b = 1.0 - 4.0 * a;
    let c = 0.55991073;
    let e = clamp(light, vec3<f32>(0.0), vec3<f32>(1.0));
    let lo = sqrt(3.0 * e);
    let hi = a * log(max(12.0 * e - vec3<f32>(b), vec3<f32>(1e-6))) + vec3<f32>(c);
    return select(hi, lo, e <= vec3<f32>(1.0 / 12.0));
}

@fragment
fn fs(in: VOut) -> @location(0) vec4<f32> {
    let px = vec2<u32>(floor(in.pos.xy));
    let c = textureLoad(picture, vec2<i32>(px), 0);
    var v = clamp(c.rgb, vec3<f32>(0.0), vec3<f32>(1.0));
    let mode = u.levels.z;
    if (mode > 0.5) {
        // Past 1 is light above SDR white (an EXR's): kept, up to the top of
        // the signal (PQ's 10000 nits, the HLG monitor's 1000), never past.
        let e = max(c.rgb, vec3<f32>(0.0));
        let light = min(max(to_2020(srgb_linear(e)), vec3<f32>(0.0)) * u.levels.w, vec3<f32>(1.0));
        if (mode < 1.5) {
            v = pq(light);
        } else {
            v = hlg(hlg_scene(light));
        }
    }
    let levels = u.levels.x;
    if (levels <= 0.0) {
        return vec4<f32>(v, c.a);
    }
    let dead = u.levels.y;
    let t = dead + (1.0 - 2.0 * dead) * (f32(bayer(px)) + 0.5) / 64.0;
    let q = min(floor(v * levels + vec3<f32>(t)) / levels, vec3<f32>(1.0));
    return vec4<f32>(q, c.a);
}
"#;

/// The 16-bit picture of a window, at the surface's size.
struct Picture {
    size: (u32, u32),
    view: wgpu::TextureView,
    group: wgpu::BindGroup,
}

/// What a 16-bit window draws with, made at its first 16-bit frame (a
/// window that never shows one never makes it), for one surface format.
struct DeepKit {
    surface: wgpu::TextureFormat,
    pipeline: wgpu::RenderPipeline,
    fade: BlendPass,
    present: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    uniform: wgpu::Buffer,
    /// What the uniform says the present pass encodes for.
    encode: Encode,
    picture: Option<Picture>,
}

/// The present pass's uniform for a surface of `format`, encoding `encode`.
fn present_uniform(format: wgpu::TextureFormat, encode: Encode) -> [f32; 4] {
    let [mode, scale] = encode.uniform();
    [dither_levels(format), dither_dead(format), mode, scale]
}

impl DeepKit {
    fn new(gpu: &Gpu, surface: wgpu::TextureFormat, encode: Encode) -> DeepKit {
        let device = &gpu.device;
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("present"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("present"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("present"),
            source: wgpu::ShaderSource::Wgsl(PRESENT_SHADER.into()),
        });
        let present = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("present"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: surface,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("present"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        gpu.queue.write_buffer(
            &uniform,
            0,
            bytemuck::cast_slice(&present_uniform(surface, encode)),
        );
        DeepKit {
            surface,
            pipeline: gpu.compositor.pipeline(device, DEEP),
            fade: BlendPass::new(device, DEEP),
            present,
            layout,
            uniform,
            encode,
            picture: None,
        }
    }

    /// Encode for `encode` from the next frame (the uniform written only on
    /// a change).
    fn set_encode(&mut self, gpu: &Gpu, encode: Encode) {
        if self.encode != encode {
            self.encode = encode;
            gpu.queue.write_buffer(
                &self.uniform,
                0,
                bytemuck::cast_slice(&present_uniform(self.surface, encode)),
            );
        }
    }

    /// The picture at `size` (kept; made again at a new size).
    fn picture(&mut self, gpu: &Gpu, size: (u32, u32)) -> &Picture {
        if self.picture.as_ref().is_none_or(|p| p.size != size) {
            let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("16-bit picture"),
                size: wgpu::Extent3d {
                    width: size.0.max(1),
                    height: size.1.max(1),
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: DEEP,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            let view = texture.create_view(&Default::default());
            let group = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("present"),
                layout: &self.layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: self.uniform.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(&view),
                    },
                ],
            });
            self.picture = Some(Picture { size, view, group });
        }
        self.picture.as_ref().expect("made above")
    }
}

/// How an output window composites: at 8 bits straight into the surface
/// (as always), at 16 through its own picture and the present pass.
pub struct WindowKit {
    format: wgpu::TextureFormat,
    pipeline: wgpu::RenderPipeline,
    fade: BlendPass,
    deep: Option<DeepKit>,
    /// What the 16-bit present pass encodes for (`set_encode`; SDR unless
    /// the surface was configured for HDR).
    encode: Encode,
}

impl WindowKit {
    /// For a surface of `format`.
    pub fn new(gpu: &Gpu, format: wgpu::TextureFormat) -> WindowKit {
        WindowKit {
            format,
            pipeline: gpu.compositor.pipeline(&gpu.device, format),
            fade: BlendPass::new(&gpu.device, format),
            deep: None,
            encode: Encode::Sdr,
        }
    }

    /// At 16 bits, encode for `encode` (`Encode::of` the surface's colour
    /// space as configured): SDR as always unless it was configured for HDR.
    pub fn set_encode(&mut self, encode: Encode) {
        self.encode = encode;
    }

    /// Whether its 16-bit picture has been made (tests: an 8-bit window
    /// makes nothing of it).
    #[cfg(test)]
    pub fn made_deep(&self) -> bool {
        self.deep.is_some()
    }

    /// The 16-bit picture drawn last (tests read it back).
    #[cfg(test)]
    pub fn deep_texture(&self) -> Option<wgpu::Texture> {
        Some(self.deep.as_ref()?.picture.as_ref()?.view.texture().clone())
    }

    /// Draw `groups` (bottom first) on `target` (a surface texture of this
    /// kit's format), with its edges faded as `blend` says, at `precision`.
    pub fn draw(
        &mut self,
        gpu: &Gpu,
        slot: Slot,
        target: &wgpu::TextureView,
        groups: &[DrawGroup],
        blend: &EdgeBlend,
        precision: Precision,
    ) -> Vec<wgpu::CommandBuffer> {
        if !precision.is_deep() {
            // Its 16-bit picture is let go (66 MB at 4K).
            self.deep = None;
            // Exactly the 0.33 window's commands.
            let faded = (!blend.is_off()).then(|| {
                self.fade.set(&gpu.queue, blend);
                &self.fade
            });
            return vec![gpu.composite(&self.pipeline, slot, target, groups, faded)];
        }
        if self.deep.as_ref().is_none_or(|k| k.surface != self.format) {
            self.deep = Some(DeepKit::new(gpu, self.format, self.encode));
        }
        let kit = self.deep.as_mut().expect("made above");
        kit.set_encode(gpu, self.encode);
        let size = target.texture().size();
        kit.picture(gpu, (size.width, size.height));
        let kit = self.deep.as_ref().expect("made above");
        let picture = kit.picture.as_ref().expect("made above");
        let faded = (!blend.is_off()).then(|| {
            kit.fade.set(&gpu.queue, blend);
            &kit.fade
        });
        // Light past SDR white (an EXR's) only for PQ or HLG.
        let past_white = self.encode != Encode::Sdr;
        let composite = gpu.composite_past_white(
            &kit.pipeline,
            slot,
            &picture.view,
            groups,
            faded,
            past_white,
        );
        let mut encoder = gpu
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("present"),
            });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("present"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&kit.present);
            pass.set_bind_group(0, &picture.group, &[]);
            pass.draw(0..3, 0..1);
        }
        vec![composite, encoder.finish()]
    }
}

/// The present pass's shader, for the tests that check it through naga's
/// other writers.
#[cfg(test)]
pub(crate) fn present_shader() -> &'static str {
    PRESENT_SHADER
}

#[cfg(test)]
#[path = "deep_tests.rs"]
pub(crate) mod tests;

#[cfg(test)]
#[path = "deep_hdr_tests.rs"]
mod hdr_tests;

#[cfg(test)]
#[path = "deep_still_tests.rs"]
pub(crate) mod still_tests;
