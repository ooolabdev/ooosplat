// Two RGB24 planes, a band of calibrated projected grid points, RGBA8 output.
// The high byte is a coverage marker. A missing pixel invalidates the band.
@group(0) @binding(0) var<storage, read> front: array<u32>;
@group(0) @binding(1) var<storage, read> back: array<u32>;
@group(0) @binding(2) var<storage, read> grid: array<f32>;
@group(0) @binding(3) var<storage, read_write> output_pixels: array<u32>;

fn word(lens: u32, index: u32) -> u32 {
    if lens == 0u { return front[index]; }
    return back[index];
}

fn texel(lens: u32, xy: vec2u, side: u32) -> vec3f {
    let offset = 3u * (xy.y * side + xy.x);
    let index = offset >> 2u;
    let shift = (offset & 3u) * 8u;
    var rgb = word(lens, index) >> shift;
    if shift > 8u {
        rgb |= word(lens, index + 1u) << (32u - shift);
    }
    return vec3f(vec3u(rgb, rgb >> 8u, rgb >> 16u) & vec3u(255u));
}

fn bilinear(lens: u32, uv: vec2f, side: u32) -> vec3f {
    let lo = min(vec2u(uv), vec2u(side - 1u));
    let hi = min(lo + vec2u(1u), vec2u(side - 1u));
    let f = uv - vec2f(lo);
    let top = (1.0 - f.x) * texel(lens, lo, side) + f.x * texel(lens, vec2u(hi.x, lo.y), side);
    let bot = (1.0 - f.x) * texel(lens, vec2u(lo.x, hi.y), side) + f.x * texel(lens, hi, side);
    return (1.0 - f.y) * top + f.y * bot;
}

struct Node {
    left: vec2f,
    right: vec2f,
    seam: f32,
}

fn node(index: u32) -> Node {
    let i = 6u + 5u * index;
    return Node(vec2f(grid[i], grid[i + 1u]), vec2f(grid[i + 2u], grid[i + 3u]), grid[i + 4u]);
}

fn interpolate_uv(a: vec2f, b: vec2f, t: f32) -> vec2f {
    if min(a.x, b.x) < 0.0 { return vec2f(-1.0); }
    return a + (b - a) * t;
}

fn interpolate(a: Node, b: Node, t: f32) -> Node {
    return Node(interpolate_uv(a.left,b.left,t), interpolate_uv(a.right,b.right,t),
                a.seam + (b.seam - a.seam) * t);
}

fn luminance(pixel: vec3f) -> f32 {
    return pixel.r * 0.2126 + pixel.g * 0.7152 + pixel.b * 0.0722;
}

@compute @workgroup_size(8, 8)
fn stitch(@builtin(global_invocation_id) id: vec3u) {
    let side = u32(grid[0]);
    let width = 2u * side;
    if id.x >= width || id.y >= u32(grid[3]) { return; }
    let spacing = u32(grid[1]);
    let stride = u32(grid[2]);
    let i = id.y / spacing * stride + id.x / spacing;
    let f = vec2f(id.xy % vec2u(spacing)) / f32(spacing);
    let a = interpolate(node(i), node(i + stride), f.y);
    let b = interpolate(node(i + 1u), node(i + stride + 1u), f.y);
    let p = interpolate(a, b, f.x);
    if p.left.x < 0.0 && p.right.x < 0.0 { return; }
    let correction = clamp(1.0 - abs(p.seam) / 0.30, 0.0, 1.0);
    var colour: vec3f;
    if p.left.x >= 0.0 {
        colour = bilinear(0u, p.left, side) * (1.0 + correction * (grid[4] - 1.0));
    }
    if p.right.x >= 0.0 {
        let other = bilinear(1u, p.right, side) * (1.0 + correction * (grid[5] - 1.0));
        if p.left.x < 0.0 {
            colour = other;
        } else {
            let contrast = abs(luminance(colour) - luminance(other));
            let half_width = 0.010 + 0.042 / (1.0 + contrast / 16.0);
            let t = clamp(0.5 + 0.5 * p.seam / half_width, 0.0, 1.0);
            let w = t * t * (3.0 - 2.0 * t);
            colour = colour * w + other * (1.0 - w);
        }
    }
    let rgb = vec3u(clamp(colour + vec3f(0.5), vec3f(0.0), vec3f(255.0)));
    output_pixels[id.y * width + id.x] = rgb.r | (rgb.g << 8u) | (rgb.b << 16u) | 0xff000000u;
}
