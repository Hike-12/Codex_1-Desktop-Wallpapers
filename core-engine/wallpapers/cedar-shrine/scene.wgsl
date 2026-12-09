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

@fragment
fn fs_main(@builtin(position) pixel: vec4<f32>) -> @location(0) vec4<f32> {
    let fit = globals.resolution / vec2<f32>(textureDimensions(forest));
    let uv = (pixel.xy / globals.resolution - 0.5) * fit / max(fit.x, fit.y) + 0.5;
    let t = globals.time;
    let still = textureSample(forest, linear_sampler, uv).rgb;

    // Vary the wind across the ferns and canopy. Neutral wood and stone stay still.
    let leaves = smoothstep(0.014, 0.10, still.g - max(still.r, still.b));
    let breeze = sin(uv.y * 19.0 + uv.x * 8.0 + t * 1.05)
        + 0.36 * sin(uv.x * 31.0 - t * 1.72);
    let sway = leaves * breeze * vec2(0.00125, 0.00032);
    let woods = textureSample(forest, linear_sampler, uv + sway).rgb * vec3(0.76, 0.88, 0.85);

    // Two depths of mist drift across the clearing and catch the morning light.
    let clearing = 1.0 - smoothstep(0.10, 0.49, length((uv - vec2(0.57, 0.44)) * vec2(1.65, 0.92)));
    let wisps = mist_noise(uv * vec2(4.0, 15.0) - vec2(t * 0.091, 0.0)) * 0.68
        + mist_noise(uv * vec2(9.0, 27.0) + vec2(t * 0.047, t * 0.012)) * 0.32;
    let light = smoothstep(0.025, 0.30, still.g);
    let mist = clearing * smoothstep(0.24, 0.77, wisps) * (0.055 + 0.15 * light);
    return vec4(mix(woods, vec3(0.54, 0.65, 0.60), mist), 1.0);
}
