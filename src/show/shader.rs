//! The shader cue: a picture made by a WGSL fragment shader, drawn as a layer
//! like a video. Only WGSL (WebGPU's own language) is read; ISF and GLSL
//! shaders are not.
//!
//! The shader is a file (`media.file`, usually a `.wgsl` beside the show),
//! not text in the show: the show is written every frame on a show network,
//! and a file travels in the manifest, is found missing, relinked and copied
//! together by the Media manager like any media. Its text is small, but a
//! show that held it would be edited as a show; a file can be edited in any
//! editor and is read again at each start.
//!
//! What the file must have: a function
//! `fn shade(uv: vec2<f32>) -> vec4<f32>` that gives the colour (straight,
//! not premultiplied, alpha) at `uv` (0 to 1 across, 0 to 1 down, from the top
//! left). NewQ puts before it a uniform `newq` (`newq.time`, the cue's time in
//! seconds at its speed; `newq.speed`; `newq.resolution`, the picture's size
//! in pixels; `newq.params`, eight `vec4<f32>`) and a function for each
//! parameter the file declares in a comment line:
//!
//! ```text
//! // @param glow float 0.5 0 1     (a number: its default, lowest, highest)
//! // @param tint color 1 0.5 0 1   (a colour: red, green, blue, alpha, 0 to 1)
//! ```
//!
//! (`newq.time` counts from the cue's own start, worked out in 64 bits and
//! handed over as a 32-bit float: a step of 1 ms or less for the first 2
//! hours of a cue, 4 ms by 9 hours. It isn't wrapped, so a shader never
//! sees it jump.)
//!
//! Parameters are read in the shader as `param_glow()` (an `f32`) and `param_tint()` (a
//! `vec4<f32>`). The cue sets each one's value (`ShaderCue::params`; one not
//! set has the file's default), and a fade cue moves them (`FadeCue::shader`).

use super::MediaCue;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The most parameters a shader declares (more are left out, said so).
pub const MAX_PARAMS: usize = 8;

/// A parameter's value: a number, or a colour (red, green, blue, alpha, 0 to 1).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ParamValue {
    Number(f32),
    Colour([f32; 4]),
}

impl ParamValue {
    /// As the shader reads it: a number in the first place.
    pub fn as_vec4(self) -> [f32; 4] {
        match self {
            ParamValue::Number(v) => [v, 0.0, 0.0, 0.0],
            ParamValue::Colour(c) => c,
        }
    }
    /// The same kind as `other` (a number for a number, a colour for a colour).
    pub fn same_kind(self, other: ParamValue) -> bool {
        matches!(
            (self, other),
            (ParamValue::Number(_), ParamValue::Number(_))
                | (ParamValue::Colour(_), ParamValue::Colour(_))
        )
    }
}

/// A shader cue's settings.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ShaderCue {
    /// The values of the shader's parameters, by name; one not here has the
    /// file's default. Kept for a parameter the file no longer declares, so a
    /// file edited and changed back finds them again.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub params: BTreeMap<String, ParamValue>,
    /// The shader file (`media.file`), and where, when and how it shows:
    /// display, layer, fit, opacity, fades, hold (`end`, None = until stopped),
    /// geometry, colour and effects, and its speed (`rate`).
    pub media: MediaCue,
}

impl ShaderCue {
    pub fn new(output: Option<super::OutputId>) -> ShaderCue {
        let mut media = MediaCue::new_visual(std::path::PathBuf::new(), output);
        media.fit = super::Fit::Stretch;
        ShaderCue {
            params: BTreeMap::new(),
            media,
        }
    }
}

/// What a parameter is, as the file declares it.
#[derive(Clone, Debug, PartialEq)]
pub enum ParamKind {
    Number { default: f32, min: f32, max: f32 },
    Colour { default: [f32; 4] },
}

/// A parameter the file declares (`// @param name kind default…`).
#[derive(Clone, Debug, PartialEq)]
pub struct ParamDecl {
    pub name: String,
    pub kind: ParamKind,
}

impl ParamDecl {
    pub fn default_value(&self) -> ParamValue {
        match &self.kind {
            ParamKind::Number { default, .. } => ParamValue::Number(*default),
            ParamKind::Colour { default } => ParamValue::Colour(*default),
        }
    }
    /// The value the cue gives it (`values`), if it is of its kind and a
    /// number that is one, else its default.
    pub fn value_in(&self, values: &BTreeMap<String, ParamValue>) -> ParamValue {
        match values.get(&self.name) {
            Some(v)
                if v.same_kind(self.default_value())
                    && v.as_vec4().iter().all(|x| x.is_finite()) =>
            {
                *v
            }
            _ => self.default_value(),
        }
    }
}

/// The parameters a shader's text declares, in order, at most `MAX_PARAMS`,
/// and what was wrong with any line that couldn't be read.
pub fn declared(text: &str) -> (Vec<ParamDecl>, Vec<String>) {
    let (mut out, mut wrong) = (Vec::new(), Vec::new());
    for (n, line) in text.lines().enumerate() {
        let Some(rest) = line.trim().strip_prefix("//") else {
            continue;
        };
        let Some(rest) = rest.trim().strip_prefix("@param") else {
            continue;
        };
        let words: Vec<&str> = rest.split_whitespace().collect();
        let line_no = n + 1;
        let Some((name, kind, numbers)) = words
            .split_first()
            .and_then(|(name, r)| r.split_first().map(|(k, nums)| (*name, *k, nums)))
        else {
            wrong.push(format!(
                "line {line_no}: a parameter needs a name and a kind"
            ));
            continue;
        };
        if !is_name(name) {
            wrong.push(format!(
                "line {line_no}: “{name}” can't be a parameter's name (letters, digits and _)"
            ));
            continue;
        }
        if out.iter().any(|d: &ParamDecl| d.name == name) {
            wrong.push(format!("line {line_no}: “{name}” is declared twice"));
            continue;
        }
        let nums: Vec<f32> = numbers
            .iter()
            .map_while(|w| w.parse::<f32>().ok().filter(|v| v.is_finite()))
            .collect();
        let kind = match kind {
            "float" | "number" => {
                let default = nums.first().copied().unwrap_or(0.0);
                let (lo, hi) = match (nums.get(1), nums.get(2)) {
                    (Some(a), Some(b)) => (a.min(*b), a.max(*b)),
                    _ => (default.min(0.0), default.max(1.0)),
                };
                ParamKind::Number {
                    default,
                    min: lo,
                    max: hi,
                }
            }
            "color" | "colour" => {
                let mut c = [1.0f32; 4];
                for (i, v) in nums.iter().take(4).enumerate() {
                    c[i] = *v;
                }
                ParamKind::Colour { default: c }
            }
            other => {
                wrong.push(format!(
                    "line {line_no}: “{other}” isn't a kind of parameter (float or color)"
                ));
                continue;
            }
        };
        if out.len() == MAX_PARAMS {
            wrong.push(format!(
                "line {line_no}: “{name}” is left out: a shader has at most {MAX_PARAMS} parameters"
            ));
            continue;
        }
        out.push(ParamDecl {
            name: name.to_string(),
            kind,
        });
    }
    (out, wrong)
}

fn is_name(s: &str) -> bool {
    let mut chars = s.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// What NewQ puts before the file's text: the uniform and the parameters'
/// functions.
pub fn prelude(decls: &[ParamDecl]) -> String {
    let mut s = String::from(
        "struct NewQ {\n    time: f32,\n    speed: f32,\n    resolution: vec2<f32>,\n    \
         params: array<vec4<f32>, 8>,\n};\n@group(0) @binding(0) var<uniform> newq: NewQ;\n",
    );
    for (i, d) in decls.iter().enumerate() {
        match d.kind {
            ParamKind::Number { .. } => s.push_str(&format!(
                "fn param_{}() -> f32 {{ return newq.params[{i}].x; }}\n",
                d.name
            )),
            ParamKind::Colour { .. } => s.push_str(&format!(
                "fn param_{}() -> vec4<f32> {{ return newq.params[{i}]; }}\n",
                d.name
            )),
        }
    }
    s
}

/// What NewQ puts after it: a triangle over the whole picture, and the
/// fragment stage that calls `shade`.
pub const EPILOGUE: &str = "
struct NewQVertex {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};
@vertex
fn newq_vertex(@builtin(vertex_index) i: u32) -> NewQVertex {
    var out: NewQVertex;
    let x = f32((i << 1u) & 2u);
    let y = f32(i & 2u);
    out.pos = vec4<f32>(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
    out.uv = vec2<f32>(x, y);
    return out;
}
@fragment
fn newq_fragment(v: NewQVertex) -> @location(0) vec4<f32> {
    return shade(v.uv);
}
";

/// The whole program NewQ compiles from a file's text: the prelude, the
/// text, the epilogue. The prelude has as many lines as `prelude_lines`
/// says, so an error's line can be told in the file's own numbering.
pub fn program(text: &str, decls: &[ParamDecl]) -> String {
    format!("{}{text}\n{EPILOGUE}", prelude(decls))
}

/// How many lines the prelude takes.
pub fn prelude_lines(decls: &[ParamDecl]) -> usize {
    prelude(decls).lines().count()
}

/// The size of the uniform (`NewQ` in the prelude): time, speed,
/// resolution, eight `vec4`.
pub const UNIFORM_BYTES: usize = 16 + 16 * MAX_PARAMS;

/// The uniform's bytes for a picture of `size` at shader time `time` and
/// `speed`, with `values` in the declared order.
pub fn uniform_bytes(
    time: f32,
    speed: f32,
    size: (u32, u32),
    values: &[[f32; 4]],
) -> [u8; UNIFORM_BYTES] {
    let mut out = [0u8; UNIFORM_BYTES];
    let mut put = |at: usize, v: f32| out[at..at + 4].copy_from_slice(&v.to_le_bytes());
    put(0, time);
    put(4, speed);
    put(8, size.0 as f32);
    put(12, size.1 as f32);
    for (i, v) in values.iter().take(MAX_PARAMS).enumerate() {
        for (k, x) in v.iter().enumerate() {
            put(16 + 16 * i + 4 * k, *x);
        }
    }
    out
}

/// A shader to start from (the README has the same; the tests use it): a slow
/// colour wash with a glow and a tint.
#[cfg(test)]
pub const EXAMPLE: &str = "// A NewQ shader (WGSL). NewQ calls shade(uv) for each pixel: uv is 0..1
// across and down from the top left; return red, green, blue, alpha (0..1).
// newq.time is the cue's time in seconds (at its speed), newq.resolution the
// picture's size in pixels. Parameters, set on the cue and moved by fades:
// @param glow float 0.5 0 1
// @param tint color 0.2 0.6 1 1

fn shade(uv: vec2<f32>) -> vec4<f32> {
    let t = newq.time;
    let wave = 0.5 + 0.5 * sin(uv.x * 6.0 + t) * cos(uv.y * 4.0 - t * 0.7);
    let c = param_tint().rgb * (wave * param_glow() + 0.2);
    return vec4<f32>(c, 1.0);
}
";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parameters_are_read_from_the_files_comments() {
        let (d, wrong) = declared(EXAMPLE);
        assert!(wrong.is_empty(), "{wrong:?}");
        assert_eq!(
            d,
            vec![
                ParamDecl {
                    name: "glow".into(),
                    kind: ParamKind::Number {
                        default: 0.5,
                        min: 0.0,
                        max: 1.0
                    }
                },
                ParamDecl {
                    name: "tint".into(),
                    kind: ParamKind::Colour {
                        default: [0.2, 0.6, 1.0, 1.0]
                    }
                },
            ]
        );
        let text = "// @param 2bad float\n// @param ok wobble 1\n// @param a float 1 5 2\n\
                    // @param a float\n";
        let (d, wrong) = declared(text);
        assert_eq!(d.len(), 1);
        assert_eq!(
            d[0].kind,
            ParamKind::Number {
                default: 1.0,
                min: 2.0,
                max: 5.0
            }
        );
        assert_eq!(wrong.len(), 3, "{wrong:?}");
        assert!(wrong[0].starts_with("line 1:") && wrong[2].contains("twice"));
        // At most eight.
        let many: String = (0..10).map(|i| format!("// @param p{i} float\n")).collect();
        let (d, wrong) = declared(&many);
        assert_eq!((d.len(), wrong.len()), (MAX_PARAMS, 2));
    }

    #[test]
    fn a_cues_value_is_used_only_if_it_is_of_the_parameters_kind() {
        let (d, _) = declared(EXAMPLE);
        let mut values = BTreeMap::new();
        assert_eq!(d[0].value_in(&values), ParamValue::Number(0.5));
        values.insert("glow".into(), ParamValue::Number(0.9));
        values.insert("tint".into(), ParamValue::Number(3.0));
        assert_eq!(d[0].value_in(&values), ParamValue::Number(0.9));
        assert_eq!(d[1].value_in(&values), d[1].default_value());
        values.insert("glow".into(), ParamValue::Number(f32::NAN));
        assert_eq!(d[0].value_in(&values), ParamValue::Number(0.5));
    }

    #[test]
    fn the_uniform_is_laid_out_as_the_prelude_declares_it() {
        let b = uniform_bytes(
            2.0,
            0.5,
            (640, 360),
            &[[0.25, 0.0, 0.0, 0.0], [1.0, 0.5, 0.0, 1.0]],
        );
        let f = |at: usize| f32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]);
        assert_eq!((f(0), f(4), f(8), f(12)), (2.0, 0.5, 640.0, 360.0));
        assert_eq!(f(16), 0.25);
        assert_eq!((f(32), f(36), f(44)), (1.0, 0.5, 1.0));
        assert_eq!(b.len(), 144);
        // The whole example compiles as WGSL (checked by naga, as NewQ does
        // before it is given to the graphics card).
        let (d, _) = declared(EXAMPLE);
        let module = wgpu::naga::front::wgsl::parse_str(&program(EXAMPLE, &d)).expect("parses");
        wgpu::naga::valid::Validator::new(
            wgpu::naga::valid::ValidationFlags::all(),
            wgpu::naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .expect("valid");
        assert_eq!(prelude_lines(&d), 9);
    }

    #[test]
    fn a_shader_cue_is_written_with_its_values_and_read_back() {
        let mut c = ShaderCue::new(None);
        c.media.file = "glow.wgsl".into();
        c.params.insert("glow".into(), ParamValue::Number(0.75));
        c.params
            .insert("tint".into(), ParamValue::Colour([1.0, 0.0, 0.5, 1.0]));
        let v = serde_json::to_value(&c).unwrap();
        assert_eq!(v["params"]["glow"], serde_json::json!(0.75));
        assert_eq!(v["params"]["tint"], serde_json::json!([1.0, 0.0, 0.5, 1.0]));
        let back: ShaderCue = serde_json::from_value(v).unwrap();
        assert_eq!(back, c);
        // No values: none written.
        let plain = serde_json::to_value(ShaderCue::new(None)).unwrap();
        assert!(plain.get("params").is_none());
    }
}
