// Liquid glass + menu morph. Adapted from GlassView-Player's glass.hlsl, whose
// technique follows the glass shader of ModernGlass / ModernZ
// (LGPL-2.1, github.com/Demetter/ModernGlass), rewritten in HLSL.
cbuffer Glass : register(b0) {
    float4 client;            // overlay x, y, w, h in window px
    float4 shape;             // resting glass x, y, w, h inside overlay (PSMain)
    float4 frame_radius_unit; // window w, h, corner radius, DPI scale
    float4 look;              // darkness 0..1, frost 0..1, refraction, dispersion
    float4 tint;              // rgb, amount
    float4 extra;             // vibrancy, rim light, lens band (px @1x), edge dim
};
cbuffer Morph : register(b1) {
    float4 pop_box;      // popup x, y, w, h in overlay px
    float4 src_box;      // source button (w = 0: none)
    float4 radii_field;  // popup radius, source radius, neck px, lens px
    float4 content_look; // opacity, blur px, lens blur px, popup scale
    float4 content_size; // popup content w, h, source content w, h
    float4 fade;         // whole-shape alpha
};
Texture2D backdrop : register(t0); // blurred
Texture2D sharp : register(t1);    // unblurred
Texture2D popup_content : register(t2);  // premultiplied, no glass
Texture2D source_content : register(t3); // premultiplied button icon
SamplerState samp : register(s0);

struct VSOut { float4 pos : SV_Position; };
VSOut VSMain(uint id : SV_VertexID) {
    float2 uv = float2((id << 1) & 2, id & 2);
    VSOut o;
    o.pos = float4(uv * float2(2, -2) + float2(-1, 1), 0, 1);
    return o;
}

float box_sdf(float2 p, float4 box, float radius) {
    float2 h = 0.5 * box.zw;
    float r = min(radius, min(h.x, h.y));
    float2 q = abs(p - (box.xy + h)) - h + r;
    return length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - r;
}

float3 sample_video(float2 px, float blur) {
    float2 uv = px / frame_radius_unit.xy;
    return lerp(sharp.SampleLevel(samp, uv, 0).rgb,
                backdrop.SampleLevel(samp, uv, 0).rgb, blur);
}

// The material for one pixel: d = signed distance, n = outward normal.
// Resting and morphing glass share it, so the handoff is pixel equal.
float4 shade(float2 p, float d, float2 n, float extent) {
    const float3 luma = float3(0.2126, 0.7152, 0.0722);
    float mask = saturate(0.5 - d);
    if (mask <= 0.0) return float4(0, 0, 0, 0);
    float u = frame_radius_unit.w;
    // Lens: near the rim, take the picture from further inside.
    float band = max(min(extra.z * u, 0.5 * extent), 1.0);
    float e = saturate(1.0 + min(d, 0.0) / band);
    float2 bend = n * (0.6 * band * e * e * look.z);
    float2 q = client.xy + p - bend;
    float tw, th;
    backdrop.GetDimensions(tw, th);
    float2 texel = frame_radius_unit.xy / float2(tw, th);
    float blur = saturate(look.y) * (1.0 - 0.75 * e);
    float3 g = sample_video(q, blur);
    // Dispersion: red bends a little less than green, blue more.
    float2 spread = bend * (0.45 * look.w);
    float3 base = g;
    g.r = saturate(g.r + sample_video(q + spread, blur).r - base.r);
    g.b = saturate(g.b + sample_video(q - spread, blur).b - base.b);
    g = saturate(lerp(dot(g, luma).xxx, g, extra.x)); // vibrancy
    // Brightness-aware dimming keeps white text readable.
    float dim = saturate(look.x);
    float2 o = 10.0 * texel;
    float under = dot(sample_video(q, 1) + sample_video(q + float2(o.x, 0), 1) +
                      sample_video(q - float2(o.x, 0), 1) + sample_video(q + float2(0, o.y), 1) +
                      sample_video(q - float2(0, o.y), 1), luma) / 5.0;
    g = g * (1.0 - dim * 0.52 * smoothstep(0.3, 1.0, under)) + dim * 0.035 * (1.0 - under);
    g = lerp(g, float3(0.0902, 0.0941, 0.1098), saturate(look.x * 0.22));
    g = lerp(g, tint.rgb, tint.a);
    // Edge darkening, then directional rim light (upper left strongest).
    g *= 1.0 - extra.w * e * e;
    float f = dot(n, float2(-0.6, -0.8));
    float lit = 0.25 + 0.75 * pow(max(f, 0.0), 2) + 0.45 * pow(max(-f, 0.0), 2);
    float rim = exp(-2.0 * (d + 0.8) * (d + 0.8));
    g = saturate(g + lit * (0.75 * rim + 0.08 * e * e * e * e) * extra.y);
    return float4(g * mask, mask); // premultiplied
}

// Resting rounded-rect panel.
float4 PSMain(VSOut i) : SV_Target {
    float2 p = i.pos.xy;
    float r = frame_radius_unit.z;
    float2 n = float2(box_sdf(p + float2(1, 0), shape, r) - box_sdf(p - float2(1, 0), shape, r),
                      box_sdf(p + float2(0, 1), shape, r) - box_sdf(p - float2(0, 1), shape, r));
    n = dot(n, n) > 1e-8 ? normalize(n) : float2(0, -1);
    return shade(p, box_sdf(p, shape, r), n, min(shape.z, shape.w));
}

// Popup and button joined by a smooth minimum: the neck forms and breaks itself.
float morph_sdf(float2 p) {
    float a = box_sdf(p, pop_box, radii_field.x);
    if (src_box.z < 0.5) return a;
    float b = box_sdf(p, src_box, radii_field.y);
    float k = radii_field.z * 1.6;
    if (k < 0.01) return min(a, b);
    float h = max(k - abs(a - b), 0.0) / k;
    return min(a, b) - h * h * k * 0.25;
}

float4 tap(Texture2D tex, float2 uv) {
    float inside = all(uv >= 0.0) && all(uv <= 1.0) ? 1.0 : 0.0;
    return tex.SampleLevel(samp, uv, 0) * inside;
}

float4 PSMorph(VSOut i) : SV_Target {
    float2 p = i.pos.xy;
    float d = morph_sdf(p);
    if (d >= 0.5) return float4(0, 0, 0, 0);
    float2 n = float2(morph_sdf(p + float2(1, 0)) - morph_sdf(p - float2(1, 0)),
                      morph_sdf(p + float2(0, 1)) - morph_sdf(p - float2(0, 1)));
    n = dot(n, n) > 1e-8 ? normalize(n) : float2(0, -1);
    float4 glass = shade(p, d, n, min(pop_box.z, pop_box.w));
    // Content rides the popup: uniform scale, bent at the rim, blurred while faint.
    float band = max(0.45 * min(pop_box.z, pop_box.w), 1.0);
    float rim = saturate(1.0 + min(box_sdf(p, pop_box, radii_field.x), 0.0) / band);
    float2 q = p - n * radii_field.w * rim * rim;
    float2 size = content_size.xy * content_look.w;
    float2 uv = (q - (pop_box.xy + 0.5 * pop_box.zw)) / size + 0.5;
    float radius = content_look.y + content_look.z * rim;
    float4 c = tap(popup_content, uv);
    if (radius > 0.25) {
        for (int k = 0; k < 8; k++) {
            float a = 6.2832 * k / 8;
            c += tap(popup_content, uv + float2(cos(a), sin(a)) * radius / size);
        }
        c /= 9.0;
    }
    c *= content_look.x;
    if (src_box.z >= 0.5) {
        float2 suv = (p - (src_box.xy + 0.5 * src_box.zw)) / content_size.zw + 0.5;
        float4 icon = tap(source_content, suv) * (1.0 - content_look.x);
        c = icon + c * (1.0 - icon.a);
    }
    float mask = saturate(0.5 - d);
    return (c * mask + glass * (1.0 - c.a * mask)) * fade.x;
}
