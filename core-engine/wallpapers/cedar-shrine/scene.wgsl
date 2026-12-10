struct Globals {
    resolution: vec2<f32>,
    time: f32,
}

@group(0) @binding(0) var<uniform> globals: Globals;
@group(1) @binding(0) var forest: texture_2d<f32>;
@group(1) @binding(1) var linear_sampler: sampler;

@vertex
fn vs_main(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    let triangle = array(vec2(-1.0, -1.0), vec2(3.0, -1.0), vec2(-1.0, 3.0));
    return vec4(triangle[index], 0.0, 1.0);
}

fn hash(p: vec2<f32>) -> f32 {
    var q = fract(vec3(p.xyx) * vec3(0.1031, 0.1030, 0.0973));
    q += dot(q, q.yzx + 33.33);
    return fract((q.x + q.y) * q.z);
}

fn mist_noise(p: vec2<f32>) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let s = f * f * (3.0 - 2.0 * f);
    return mix(mix(hash(i), hash(i + vec2(1.0, 0.0)), s.x),
               mix(hash(i + vec2(0.0, 1.0)), hash(i + 1.0), s.x), s.y);
}

// Stagger the leaves so each gust has a loose trail. Measure its shape in
// screen heights so the silhouette stays narrow on wide monitors.
fn falling_leaf(screen: vec2<f32>, aspect: f32, t: f32, lane: f32, color: vec3<f32>) -> vec3<f32> {
    let cycle = t / (4.8 + 0.37 * lane) + 0.33 * lane;
    let gust = floor(cycle);
    let age = fract(cycle);
    let seed = hash(vec2(gust, 17.0 + lane));
    let phase = seed * 6.28 + age * 9.0;
    let center = vec2(0.05 + 0.59 * seed + (0.15 * age + 0.018 * sin(phase)) / aspect,
                      0.12 + 0.12 * hash(vec2(gust, 41.0)) + 0.56 * age);
    let d = (screen - center) * vec2(aspect, 1.0);
    if (dot(d, d) > 0.000196) { return color; }
    let axis = vec2(cos(phase), sin(phase));
    let along = dot(d, axis) / (0.009 + 0.0015 * (lane % 3.0));
    let across = dot(d, vec2(-axis.y, axis.x)) / (0.0018 + 0.0022 * abs(sin(phase * 1.6)));
    let edge = abs(across) + along * along;
    let fade = smoothstep(0.02, 0.12, age) * (1.0 - smoothstep(0.70, 0.86, age));
    let shade = select(vec3(0.21, 0.075, 0.019), vec3(0.035, 0.115, 0.049), lane >= 3.0);
    let sunlit = select(vec3(0.61, 0.30, 0.073), vec3(0.19, 0.37, 0.12), lane >= 3.0);
    let leaf = mix(shade, sunlit, 0.5 + 0.5 * sin(phase));
    return mix(color, leaf, fade * (1.0 - smoothstep(0.65, 1.12, edge)));
}

@fragment
fn fs_main(@builtin(position) pixel: vec4<f32>) -> @location(0) vec4<f32> {
    let fit = globals.resolution / vec2<f32>(textureDimensions(forest));
    let screen = pixel.xy / globals.resolution;
    let frame = (screen - 0.5) * fit / max(fit.x, fit.y) + 0.5;
    // Pull the gate and steps into the clearing, tapering the adjustment
    // before it reaches the outer trees and the image border.
    let offset = frame - vec2(0.56, 0.52);
    // Taper each axis separately to keep the vertical trunks straight.
    let depth = vec2(1.0) - smoothstep(vec2(0.10), vec2(0.44), abs(offset));
    let uv = frame + offset * (0.58 * depth);
    let t = globals.time;
    let still = textureSample(forest, linear_sampler, uv).rgb;

    // Vary the wind across the ferns and canopy. Neutral wood and stone stay still.
    let leaves = smoothstep(0.014, 0.10, still.g - max(still.r, still.b));
    let gust = 0.65 + 0.35 * sin(t * 0.83 - uv.x * 6.0);
    let breeze = gust * (sin(t * 1.55 - uv.x * 13.0 + uv.y * 8.0)
        + 0.35 * sin(t * 2.45 - uv.x * 29.0));
    let sway = leaves * breeze * vec2(0.0022, 0.00050);
    let woods = textureSample(forest, linear_sampler, uv + sway).rgb * vec3(0.33, 0.37, 0.44) * (1.0 - 0.22 * leaves);

    // Two depths of mist drift across the clearing and catch the morning light.
    let clearing = 1.0 - smoothstep(0.10, 0.49, length((uv - vec2(0.57, 0.44)) * vec2(1.65, 0.92)));
    let wisps = mist_noise(uv * vec2(4.0, 15.0) - vec2(t * 0.21, 0.0)) * 0.68
        + mist_noise(uv * vec2(9.0, 27.0) - vec2(t * 0.32, t * 0.025)) * 0.32;
    let light = smoothstep(0.025, 0.30, still.g);
    let mist = clearing * (0.04 + smoothstep(0.24, 0.77, wisps) * (0.24 + 0.25 * light));
    let band = (uv.y - 0.65 - 0.032 * sin(uv.x * 8.0 + t * 0.21)) / 0.10;
    let ground_fog = exp(-band * band) * clearing * mist_noise(uv * vec2(8.0, 19.0) - vec2(t * 0.34, 0.0));
    let clearing_color = mix(woods, vec3(0.38, 0.46, 0.37), mist + 0.36 * ground_fog);
    // Cool the deepest bark shadows, then open up the silver daylight
    // above the gate. Intermediate tones carry the forest's pine green.
    let luminance = dot(clearing_color, vec3(0.2126, 0.7152, 0.0722));
    let pine = mix(vec3(0.67, 0.83, 1.24), vec3(0.43, 0.71, 0.65),
                   smoothstep(0.001, 0.018, luminance));
    let daylight = smoothstep(0.12, 0.34, luminance);
    var scene = clearing_color * mix(pine, vec3(1.43, 1.35, 1.23), daylight);
    for (var lane = 0; lane < 5; lane++) {
        scene = falling_leaf(screen, globals.resolution.x / globals.resolution.y, t, f32(lane), scene);
    }
    return vec4(scene, 1.0);
}
