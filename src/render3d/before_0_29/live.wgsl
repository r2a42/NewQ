// 0.28's live pass shader (mapped_live.rs LIVE_SHADER), kept to show the
// default draws as it did; compiled after WGSL_UNPACK and SLACK.

struct LiveFrame {
    eye: vec4<f32>,
    map_size: vec2<f32>,
    target_size: vec2<f32>,
    depth_range: vec2<f32>,
    has_depth: u32,
    _a: u32,
};
struct LivePiece {
    clip: mat4x4<f32>,
    model: mat4x4<f32>,
    region: vec4<f32>,
    // feed: 0 none (black), n the frame's feed n - 1; front_only; fade.
    feed: u32,
    front_only: u32,
    fade: u32,
    _a: u32,
};
@group(0) @binding(0) var<uniform> f: LiveFrame;
@group(0) @binding(1) var depth_t: texture_2d<f32>;
@group(0) @binding(2) var feed0: texture_2d<f32>;
@group(0) @binding(3) var feed1: texture_2d<f32>;
@group(0) @binding(4) var feed2: texture_2d<f32>;
@group(0) @binding(5) var feed3: texture_2d<f32>;
@group(0) @binding(6) var samp: sampler;
@group(0) @binding(7) var<uniform> piece: LivePiece;

struct LiveOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) world: vec3<f32>,
};

@vertex
fn vs_live(@location(0) p: vec3<f32>, @location(1) uv: vec2<f32>) -> LiveOut {
    var out: LiveOut;
    out.pos = piece.clip * vec4<f32>(p, 1.0);
    out.uv = uv;
    let w = piece.model * vec4<f32>(p, 1.0);
    out.world = w.xyz / w.w;
    return out;
}

@fragment
fn fs_live(v: LiveOut, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    // How near the edge, in pixels: derivatives first, in uniform control.
    let step = max(fwidth(v.uv), vec2<f32>(1e-6, 1e-6));
    let edge = min(v.uv, vec2<f32>(1.0, 1.0) - v.uv) / step;
    var fade = clamp(min(edge.x, edge.y) + 0.5, 0.0, 1.0);
    if (piece.fade == 0u) {
        fade = 1.0;
    }
    // Hidden where something that stands still is nearer.
    if (f.has_depth != 0u) {
        let dims = vec2<i32>(textureDimensions(depth_t));
        let scale = f.map_size / max(f.target_size, vec2<f32>(1.0, 1.0));
        let at = clamp(vec2<i32>(floor(v.pos.xy * scale)), vec2<i32>(0, 0), dims - vec2<i32>(1, 1));
        let t = unpack_depth01(textureLoad(depth_t, at, 0));
        if (t < 1.0) {
            let baked = mix(f.depth_range.x, f.depth_range.y, t);
            let mine = distance(v.world, f.eye.xyz);
            if (mine / (1.0 + SLACK) >= baked) {
                return vec4<f32>(0.0, 0.0, 0.0, 0.0);
            }
        }
    }
    if (piece.front_only != 0u && !front) {
        return vec4<f32>(0.0, 0.0, 0.0, fade);
    }
    let uv = piece.region.xy + clamp(v.uv, vec2<f32>(0.0, 0.0), vec2<f32>(1.0, 1.0)) * piece.region.zw;
    var c = vec4<f32>(0.0, 0.0, 0.0, 1.0);
    switch piece.feed {
        case 1u: { c = textureSampleLevel(feed0, samp, uv, 0.0); }
        case 2u: { c = textureSampleLevel(feed1, samp, uv, 0.0); }
        case 3u: { c = textureSampleLevel(feed2, samp, uv, 0.0); }
        case 4u: { c = textureSampleLevel(feed3, samp, uv, 0.0); }
        default: { c = vec4<f32>(0.0, 0.0, 0.0, 1.0); }
    }
    return vec4<f32>(c.rgb, fade);
}
