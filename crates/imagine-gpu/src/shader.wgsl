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
    @location(5) flags: vec4<u32>,         // dashed, glass_rim, icon, _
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
    @location(7) @interpolate(flat) glass_rim: u32,
    @location(8) @interpolate(flat) icon: u32,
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
    out.glass_rim = inst.flags.y;
    out.icon = inst.flags.z;
    return out;
}

fn sd_rounded_box(p: vec2<f32>, half_size: vec2<f32>, radius: f32) -> f32 {
    let r = min(radius, min(half_size.x, half_size.y));
    let q = abs(p) - half_size + vec2<f32>(r, r);
    return length(max(q, vec2<f32>(0.0, 0.0))) + min(max(q.x, q.y), 0.0) - r;
}

fn sd_segment(p: vec2<f32>, a: vec2<f32>, b: vec2<f32>) -> f32 {
    let pa = p - a;
    let ba = b - a;
    let h = clamp(dot(pa, ba) / max(dot(ba, ba), 1e-6), 0.0, 1.0);
    return length(pa - ba * h);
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

    // Icônes vectorielles SDF analytiques (flags.z != 0)
    if (in.icon != 0u) {
        let p = in.local;
        let r = min(in.half_size.x, in.half_size.y);
        let half_w = max(bw * 0.5, 0.5);
        var d = 1e6;
        if (in.icon == 1u) {
            // Back : chevron gauche à bouts et sommet arrondis
            let tip = vec2<f32>(-0.24 * r, 0.0);
            let top = vec2<f32>(0.20 * r, -0.46 * r);
            let bot = vec2<f32>(0.20 * r, 0.46 * r);
            d = min(sd_segment(p, top, tip), sd_segment(p, tip, bot)) - half_w;
        } else if (in.icon == 2u) {
            // Forward : miroir exact du chevron
            let tip = vec2<f32>(0.24 * r, 0.0);
            let top = vec2<f32>(-0.20 * r, -0.46 * r);
            let bot = vec2<f32>(-0.20 * r, 0.46 * r);
            d = min(sd_segment(p, top, tip), sd_segment(p, tip, bot)) - half_w;
        } else if (in.icon == 3u) {
            // Reload : arc circulaire horaire ~300° + pointe de flèche à angle droit
            let arc_r = 0.54 * r;
            let a_head = -0.62;
            let a_tail = 0.42;
            let p_head = vec2<f32>(cos(a_head), sin(a_head)) * arc_r;
            let p_tail = vec2<f32>(cos(a_tail), sin(a_tail)) * arc_r;
            let ang = atan2(p.y, p.x);
            var d_arc: f32;
            if (ang >= a_tail || ang <= a_head) {
                d_arc = abs(length(p) - arc_r);
            } else {
                d_arc = min(length(p - p_tail), length(p - p_head));
            }
            let d_h1 = sd_segment(p, p_head, p_head + vec2<f32>(0.02, -0.34) * r);
            let d_h2 = sd_segment(p, p_head, p_head + vec2<f32>(-0.34, 0.03) * r);
            d = min(d_arc, min(d_h1, d_h2)) - half_w;
        } else if (in.icon == 4u) {
            // Stop : croix nette à bouts arrondis
            let s = 0.38 * r;
            let d1 = sd_segment(p, vec2<f32>(-s, -s), vec2<f32>(s, s));
            let d2 = sd_segment(p, vec2<f32>(s, -s), vec2<f32>(-s, s));
            d = min(d1, d2) - half_w;
        }
        let cov = clamp(0.5 - d, 0.0, 1.0);
        let a = in.fill.a * cov;
        return vec4<f32>(in.fill.rgb * a, a);
    }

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

    // Rendu Liquid Glass (flags.y != 0) ou bordure intérieure standard
    if (in.glass_rim != 0u) {
        let v = clamp((in.local.y / max(in.half_size.y, 1.0)) * 0.5 + 0.5, 0.0, 1.0);

        // Léger reflet interne spéculaire en haut de la pilule (~4% blanc vers 0 au milieu).
        let top_sheen = 1.0 - smoothstep(0.0, 0.55, v);
        let sheen_a = 0.04 * top_sheen * top_sheen * cov;
        rgb = vec3<f32>(1.0) * sheen_a + rgb * (1.0 - sheen_a);
        alpha = sheen_a + alpha * (1.0 - sheen_a);

        // Liseré de bordure à dégradé vertical (spéculaire en haut, subtil en bas).
        let rim_w = select(1.0, bw, bw > 0.0);
        let ring = cov * clamp(d + rim_w + 0.5, 0.0, 1.0);
        let top_rim = 1.0 - smoothstep(0.0, 0.55, v);
        let bot_rim = smoothstep(0.45, 1.0, v);
        var rim_rgb: vec3<f32>;
        var rim_a: f32;
        if (bw > 0.0 && in.border_color.a > 0.0) {
            rim_rgb = mix(in.border_color.rgb, vec3<f32>(1.0), 0.28 * top_rim);
            rim_rgb = mix(rim_rgb, rim_rgb * 0.72, 0.45 * bot_rim);
            rim_a = clamp(in.border_color.a * mix(1.12, 0.58, v), 0.0, 1.0) * ring;
        } else {
            rim_rgb = mix(vec3<f32>(1.0), vec3<f32>(0.08, 0.08, 0.12), bot_rim);
            rim_a = mix(0.22, 0.08, v) * ring;
        }
        rgb = rim_rgb * rim_a + rgb * (1.0 - rim_a);
        alpha = rim_a + alpha * (1.0 - rim_a);
    } else if (bw > 0.0) {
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
