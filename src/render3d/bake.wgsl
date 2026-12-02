// The lens map's bake (render3d/bake.rs): the still parts drawn from a
// mapped projector's lens at twice the map's size, each sample writing where
// in its feed's picture it is (`place`) and which feed (`how`), packed as
// mapped.rs's header says; then a resolve to the map's size. Follows
// mapped::WGSL_UNPACK (map_byte, unpack_place, unpack_feed).

struct Frame {
    // World to the tile's part of the lens (reversed depth).
    view_proj: mat4x4<f32>,
    // xyz the lens.
    eye: vec4<f32>,
    // x what a fed screen's clip z is moved by: nearer by `SCREEN_SLACK` of
    // its distance, so one on a wall wins; y, z the depth picture's range
    // (metres from the lens: `lensmap::DEPTH_RANGE`).
    extra: vec4<f32>,
};
@group(0) @binding(0) var<uniform> f: Frame;

struct Part {
    model: mat4x4<f32>,
    n0: vec4<f32>,
    n1: vec4<f32>,
    n2: vec4<f32>,
    // (left, top, width, height) of the feed's picture uv 0..1 covers.
    region: vec4<f32>,
    // x which feed it shows (1 to 4; 0 none: only in the way), y 1 when
    // only its front counts (a front screen), z where its place comes from
    // (scene::CanvasFrom: 0 its uv through `region`, 1 the uv wrapped, 2
    // thrown from a seat by `throw_m`).
    flags: vec4<f32>,
    // World to the canvas, with w (stage3d::layout): (u w, v w, depth, w).
    throw_m: mat4x4<f32>,
};
@group(1) @binding(0) var<uniform> p: Part;

struct VIn {
    @location(0) pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
};

struct VOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) world: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
};

@vertex
fn vs_bake(v: VIn) -> VOut {
    let w = p.model * vec4<f32>(v.pos, 1.0);
    let nm = mat3x3<f32>(p.n0.xyz, p.n1.xyz, p.n2.xyz);
    var o: VOut;
    o.clip = f.view_proj * w;
    if p.flags.x > 0.5 {
        o.clip.z = o.clip.z + f.extra.x;
    }
    o.world = w.xyz / w.w;
    o.normal = nm * v.normal;
    o.uv = v.uv;
    return o;
}

struct Baked {
    @location(0) place: vec4<f32>,
    @location(1) how: vec4<f32>,
};

// A 0..1 number as two bytes, high first (mapped::pack_place).
fn byte_pair(v: f32) -> vec2<f32> {
    let q = u32(round(clamp(v, 0.0, 1.0) * 65535.0));
    return vec2<f32>(f32(q >> 8u), f32(q & 255u)) / 255.0;
}

fn pack_place(at: vec2<f32>) -> vec4<f32> {
    return vec4<f32>(byte_pair(at.x), byte_pair(at.y));
}

fn nothing() -> Baked {
    var o: Baked;
    o.place = vec4<f32>(0.0);
    o.how = vec4<f32>(0.0, 0.0, 0.0, 1.0);
    return o;
}

@fragment
fn fs_bake(i: VOut) -> Baked {
    return bake_at(i);
}

fn bake_at(i: VOut) -> Baked {
    let feed = round(p.flags.x);
    // A front screen met from behind takes no light (and is in the way).
    let seen = p.flags.y < 0.5 || dot(i.normal, f.eye.xyz - i.world) > 0.0;
    if feed < 0.5 || !seen {
        return nothing();
    }
    var at = p.region.xy + i.uv * p.region.zw;
    if p.flags.z > 1.5 {
        // Thrown: where the point lands; outside the throw, or behind the
        // seat, black (and still in the way).
        let c = p.throw_m * vec4<f32>(i.world, 1.0);
        at = c.xy / max(c.w, 1e-6);
        let inside = c.z > 0.0 && c.w > 1e-6 && all(at >= vec2<f32>(0.0)) && all(at <= vec2<f32>(1.0));
        if !inside {
            return nothing();
        }
    } else if p.flags.z > 0.5 {
        // A model's uv, wrapped; not a number is 0.
        let w = select(vec2<f32>(0.0), fract(i.uv), abs(i.uv) < vec2<f32>(1e30));
        at = p.region.xy + w * p.region.zw;
    }
    var o: Baked;
    o.place = pack_place(at);
    // A model's own layout, and a thrown part, are marked (blue a half) for
    // the resolve, which averages their samples' places only on one side of
    // a jump: a seam of a model's layout, or where one screen of a laid-out
    // canvas stands in front of another further back. A built-in screen's
    // own part (0) is not, and resolves as 0.28's did.
    let jumps = p.flags.z > 0.5;
    o.how = vec4<f32>(1.0, feed / 255.0, select(1.0, 0.5, jumps), 1.0);
    return o;
}

// ----- With depth (a show with a movable screen, mapping plan 4.2) ----------------

struct BakedDepth {
    @location(0) place: vec4<f32>,
    @location(1) how: vec4<f32>,
    // How far from the lens this sample is (whatever it is: everything
    // here stands still), over the range, 24 bits high byte first
    // (mapped::pack_depth).
    @location(2) depth: vec4<f32>,
};

// A 0..1 number as `depth`'s bytes (mapped::pack_depth).
fn pack_depth01(t: f32) -> vec4<f32> {
    let v = u32(round(clamp(t, 0.0, 1.0) * 16777215.0));
    return vec4<f32>(f32((v >> 16u) & 255u), f32((v >> 8u) & 255u), f32(v & 255u), 255.0) / 255.0;
}

fn depth_here(world: vec3<f32>) -> vec4<f32> {
    let range = max(f.extra.z - f.extra.y, 1e-6);
    return pack_depth01((length(world - f.eye.xyz) - f.extra.y) / range);
}

@fragment
fn fs_bake_depth(i: VOut) -> BakedDepth {
    let b = bake_at(i);
    var o: BakedDepth;
    o.place = b.place;
    o.how = b.how;
    o.depth = depth_here(i.world);
    return o;
}

// ----- The resolve: four samples to one pixel ----------------------------------

@group(0) @binding(1) var big_place: texture_2d<f32>;
@group(0) @binding(2) var big_how: texture_2d<f32>;
struct Tile {
    // xy where the tile starts in the map (pixels).
    origin: vec4<i32>,
};
@group(0) @binding(3) var<uniform> tile: Tile;

@vertex
fn vs_whole(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let x = f32((i << 1u) & 2u);
    let y = f32(i & 2u);
    return vec4<f32>(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
}

// The feed most of the four samples show (the first of a tie), the average
// of their places (the pixel's middle when all four agree; never across a
// jump in the picture, `resolve_at`) and the share of the samples that show
// it as the coverage.
@fragment
fn fs_resolve(@builtin(position) pos: vec4<f32>) -> Baked {
    return resolve_at(pos);
}

fn resolve_at(pos: vec4<f32>) -> Baked {
    let local = vec2<i32>(floor(pos.xy)) - tile.origin.xy;
    var counts = array<u32, 5>(0u, 0u, 0u, 0u, 0u);
    var feeds = array<u32, 4>(0u, 0u, 0u, 0u);
    var places = array<vec2<f32>, 4>(vec2<f32>(0.0), vec2<f32>(0.0), vec2<f32>(0.0), vec2<f32>(0.0));
    var seams = false;
    for (var k = 0; k < 4; k++) {
        let s = local * 2 + vec2<i32>(k & 1, k >> 1u);
        let h = textureLoad(big_how, s, 0);
        let fd = min(unpack_feed(h), 4u);
        // (A model's layout or a thrown part, `bake_at`: it may jump
        // between samples.)
        seams = seams || (fd > 0u && h.b < 0.75);
        feeds[k] = fd;
        places[k] = unpack_place(textureLoad(big_place, s, 0));
        counts[fd] = counts[fd] + 1u;
    }
    var best = 0u;
    for (var fd = 1u; fd <= 4u; fd++) {
        if counts[fd] > counts[best] || (best == 0u && counts[fd] > 0u) {
            best = fd;
        }
    }
    if best == 0u {
        return nothing();
    }
    // Their places averaged, but on a model's own layout or a thrown part
    // never across a jump (a UV seam, between its islands, where its layout
    // wraps, or two screens of one laid-out canvas at different depths
    // meeting at an edge): that would land the pixel mid-picture, a thin
    // line of the wrong part.
    // A jump is a place more than `within` from the others (eight times the
    // nearest two apart, at least 0.05 of the picture); the side most
    // samples are on is kept. Any other screen averages all four, as 0.28.
    var near = 1e9;
    for (var j = 0; j < 4; j++) {
        for (var k = j + 1; k < 4; k++) {
            if feeds[j] == best && feeds[k] == best {
                near = min(near, apart(places[j], places[k]));
            }
        }
    }
    let within = select(1e9, max(0.05, 8.0 * near), seams);
    var pick = -1;
    var most = 0u;
    for (var j = 0; j < 4; j++) {
        if feeds[j] != best {
            continue;
        }
        var c = 0u;
        for (var k = 0; k < 4; k++) {
            if feeds[k] == best && apart(places[j], places[k]) <= within {
                c = c + 1u;
            }
        }
        if c > most {
            most = c;
            pick = j;
        }
    }
    var sum = vec2<f32>(0.0);
    var kept = 0.0;
    for (var k = 0; k < 4; k++) {
        if feeds[k] == best && apart(places[pick], places[k]) <= within {
            sum = sum + places[k];
            kept = kept + 1.0;
        }
    }
    let n = f32(counts[best]);
    var o: Baked;
    o.place = pack_place(sum / max(kept, 1.0));
    o.how = vec4<f32>(1.0, f32(best) / 255.0, n / 4.0, 1.0);
    return o;
}

// How far apart two places are (the larger of across and down).
fn apart(a: vec2<f32>, b: vec2<f32>) -> f32 {
    let d = abs(a - b);
    return max(d.x, d.y);
}

@group(0) @binding(4) var big_depth: texture_2d<f32>;

// As `fs_resolve`, and the depth: the nearest of the four samples (unpacked,
// compared, packed again; never averaged). Where a still thing's edge
// crosses the pixel it is taken as there, so a moving screen behind it is
// hidden in that pixel.
@fragment
fn fs_resolve_depth(@builtin(position) pos: vec4<f32>) -> BakedDepth {
    let b = resolve_at(pos);
    let local = vec2<i32>(floor(pos.xy)) - tile.origin.xy;
    var near = 1.0;
    for (var k = 0; k < 4; k++) {
        let s = local * 2 + vec2<i32>(k & 1, k >> 1u);
        near = min(near, unpack_depth01(textureLoad(big_depth, s, 0)));
    }
    var o: BakedDepth;
    o.place = b.place;
    o.how = b.how;
    o.depth = pack_depth01(near);
    return o;
}
