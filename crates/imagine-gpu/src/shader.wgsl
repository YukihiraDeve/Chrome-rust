// Rendu instancié de quads SDF, en pixels physiques.

struct Globals {
    resolution: vec2<f32>, // taille de la surface en pixels physiques
    _pad: vec2<f32>,
};

@group(0) @binding(0) var<uniform> globals: Globals;

// Couleurs dans l'espace de mélange de la surface (sRGB pour Unorm, linéaire pour UnormSrgb).
// L'entrée est non prémultipliée et la sortie du fragment est prémultipliée.
struct Instance {
    @location(0) rect: vec4<f32>,          // x, y, w, h (physiques)
    @location(1) fill: vec4<f32>,
    @location(2) border_color: vec4<f32>,
    @location(3) shadow_color: vec4<f32>,
    @location(4) params: vec4<f32>,        // radius, border_width, shadow_blur, shadow_offset_y
    @location(5) flags: vec4<u32>,         // dashed, _, _, _
};

struct VsOut {
    @builtin(position) position: vec4<f32>,
    @location(0) local: vec2<f32>,         // position relative au centre (px)
    @location(1) half_size: vec2<f32>,
    @location(2) fill: vec4<f32>,
    @location(3) border_color: vec4<f32>,
    @location(4) shadow_color: vec4<f32>,
    @location(5) params: vec4<f32>,
    @location(6) @interpolate(flat) dashed: u32,
};

fn corner(i: u32) -> vec2<f32> {
    // 2 triangles
    var c = array<vec2<f32>, 6>(
        vec2<f32>(0.0, 0.0), vec2<f32>(1.0, 0.0), vec2<f32>(0.0, 1.0),
        vec2<f32>(0.0, 1.0), vec2<f32>(1.0, 0.0), vec2<f32>(1.0, 1.0),
    );
    return c[i];
}

@vertex
fn vs_main(@builtin(vertex_index) vi: u32, inst: Instance) -> VsOut {
    let half_size = inst.rect.zw * 0.5;
    let blur = max(inst.params.z, 0.0);
    let off_y = inst.params.w;
    // Marge : ombre (blur + décalage) + 1px d'anti-aliasing.
    let margin = blur + abs(off_y) + 2.0;
    let center = inst.rect.xy + half_size;
    let ext = half_size + vec2<f32>(margin, margin);
    let local = (corner(vi) * 2.0 - vec2<f32>(1.0, 1.0)) * ext;
    let pos = center + local;
    let ndc = vec2<f32>(
        pos.x / globals.resolution.x * 2.0 - 1.0,
        1.0 - pos.y / globals.resolution.y * 2.0,
    );
    var out: VsOut;
    out.position = vec4<f32>(ndc, 0.0, 1.0);
    out.local = local;
    out.half_size = half_size;
    out.fill = inst.fill;
    out.border_color = inst.border_color;
    out.shadow_color = inst.shadow_color;
    out.params = inst.params;
    out.dashed = inst.flags.x;
    return out;
}

fn sd_rounded_box(p: vec2<f32>, half_size: vec2<f32>, radius: f32) -> f32 {
    let r = min(radius, min(half_size.x, half_size.y));
    let q = abs(p) - half_size + vec2<f32>(r, r);
    return length(max(q, vec2<f32>(0.0, 0.0))) + min(max(q.x, q.y), 0.0) - r;
}

// Abscisse curviligne le long du périmètre (haut → droite → bas → gauche), pour les pointillés.
fn perimeter_t(p: vec2<f32>, hs: vec2<f32>) -> f32 {
    let ax = abs(p.x) / max(hs.x, 1.0);
    let ay = abs(p.y) / max(hs.y, 1.0);
    if (ax > ay) {
        if (p.x > 0.0) {
            return 2.0 * hs.x + p.y + hs.y;
        }
        return 4.0 * hs.x + 2.0 * hs.y + (hs.y - p.y);
    }
    if (p.y < 0.0) {
        return p.x + hs.x;
    }
    return 2.0 * hs.x + 2.0 * hs.y + (hs.x - p.x);
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let radius = in.params.x;
    let bw = in.params.y;
    let blur = in.params.z;
    let off_y = in.params.w;

    // Ombre douce
    let d_sh = sd_rounded_box(in.local - vec2<f32>(0.0, off_y), in.half_size, radius);
    let sh_half = max(blur * 0.5, 0.5);
    let sh_a = in.shadow_color.a * (1.0 - smoothstep(-sh_half, sh_half, d_sh));
    var rgb = in.shadow_color.rgb * sh_a;
    var alpha = sh_a;

    // Remplissage (AA 1px physique)
    let d = sd_rounded_box(in.local, in.half_size, radius);
    let cov = clamp(0.5 - d, 0.0, 1.0);
    let fa = in.fill.a * cov;
    rgb = in.fill.rgb * fa + rgb * (1.0 - fa);
    alpha = fa + alpha * (1.0 - fa);

    // Bordure intérieure
    if (bw > 0.0) {
        let ring = clamp(0.5 - d, 0.0, 1.0) * clamp(d + bw + 0.5, 0.0, 1.0);
        var m = 1.0;
        if (in.dashed != 0u) {
            let t = perimeter_t(in.local, in.half_size);
            let period = max(bw * 4.0, 6.0);
            m = select(0.0, 1.0, fract(t / period) < 0.5);
        }
        let ba = in.border_color.a * ring * m;
        rgb = in.border_color.rgb * ba + rgb * (1.0 - ba);
        alpha = ba + alpha * (1.0 - ba);
    }

    return vec4<f32>(rgb, alpha); // prémultiplié
}
