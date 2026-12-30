cbuffer Settings : register(b0)
{
    float4 target;  // Left, top, right, bottom, from 0 to 1.
    float4 source;  // The same, in the image.
    float4 key;     // Key colour as Cb and Cr, then where it starts and ends.
    float4 look;    // Brightness, contrast, saturation, opacity.
    float4 options; // Spill, is BT.601, is full range, quarter turns.
    float4 kind;    // Has colours of its own rather than those of video.
};

Texture2D<float> luma : register(t0);
Texture2D<float2> chroma : register(t1);
Texture2D<float4> picture : register(t2);
SamplerState smooth_sampler : register(s0);

struct Corner
{
    float4 position : SV_Position;
    float2 at : TEXCOORD;
};

Corner vertex(uint n : SV_VertexID)
{
    float2 corner = float2(n & 1, n >> 1);
    float2 place = lerp(target.xy, target.zw, corner);
    Corner result;
    result.position = float4(place.x * 2 - 1, 1 - place.y * 2, 0, 1);
    float2 at = lerp(source.xy, source.zw, corner);
    int turns = (int)options.w;
    if (turns == 1) at = float2(at.y, 1 - at.x);
    if (turns == 2) at = 1 - at;
    if (turns == 3) at = float2(1 - at.y, at.x);
    result.at = at;
    return result;
}

float4 pixel(Corner corner) : SV_Target
{
    float y = luma.Sample(smooth_sampler, corner.at);
    float2 c = chroma.Sample(smooth_sampler, corner.at) - 128.0 / 255.0;
    if (options.z < 0.5)
    {
        y = (y - 16.0 / 255.0) * (255.0 / 219.0);
        c *= 255.0 / 224.0;
    }

    float alpha = look.w;
    if (kind.x > 0.5)
    {
        float4 own = picture.Sample(smooth_sampler, corner.at);
        float3 plain = own.a > 0 ? saturate(own.rgb / own.a) : 0;
        y = dot(plain, float3(0.2126, 0.7152, 0.0722));
        c = float2((plain.b - y) / 1.8556, (plain.r - y) / 1.5748);
        alpha *= own.a;
    }
    if (key.w > 0)
    {
        float distance_to_key = distance(c, key.xy);
        alpha *= smoothstep(key.z, key.w, distance_to_key);
        // Takes the key's colour out of edges and reflections, but leaves
        // colours alone that are clearly different.
        float2 direction = normalize(key.xy + 1e-6);
        float nearness = saturate(1 - (distance_to_key - key.w) / 0.35);
        c -= direction * max(dot(c, direction), 0) * options.x * nearness;
    }

    y = (y - 0.5) * (1 + look.y) + 0.5 + look.x * 0.5;
    c *= 1 + look.z;
    float3 colour = options.y < 0.5
        ? float3(y + 1.5748 * c.y, y - 0.1873 * c.x - 0.4681 * c.y, y + 1.8556 * c.x)
        : float3(y + 1.402 * c.y, y - 0.3441 * c.x - 0.7141 * c.y, y + 1.772 * c.x);
    return float4(saturate(colour) * alpha, alpha);
}
